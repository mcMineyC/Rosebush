// An alarm clock. It rings even when the display is off, and tells Home Assistant when. See docs/apps.md.
package main

import (
	"errors"
	"fmt"
	"io/fs"
	"log"
	"math"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"sync"
	"time"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

const (
	longestSnooze = 30
	// Then it gives up. An alarm that is later than this, because the device was off, does not ring either.
	ringFor   = 10 * time.Minute
	savedFile = "alarms.json"
	soundFile = "alarm.wav"
	// A copy of the file that someone chose, because the disk that it came from may be gone in the morning.
	ownSound = "own-sound"
	// Rosebush plays no bigger ones.
	maxSound = 64 * 1024 * 1024
	// How much of a new sound to play.
	tryFor = 6 * time.Second
)

var app *App

// The clock, the question on the screen and the handlers run in different goroutines. This guards all that follows. Functions
// expect their caller to hold it, unless they say otherwise.
var lock sync.Mutex

var saved = struct {
	Alarms []*Alarm `json:"alarms"`
	Last   int      `json:"last"`
	Volume int      `json:"volume"`
	Snooze int      `json:"snooze"`
	// The media volume from before the alarm, while it rings.
	Quiet *int `json:"quiet"`
	// The name of the chosen file, or empty.
	Sound string `json:"sound"`
}{Alarms: []*Alarm{}, Volume: 60, Snooze: 9}

// The alarm whose card is open, or 0.
var opened int

// The properties that the list has.
var shown = Map{}

// Ring is an alarm that rings now.
type Ring struct {
	alarm        *Alarm
	started      time.Time
	playingSince time.Time
	nextTry      time.Time
	complained   bool
}

var ringing *Ring

func save() {
	if err := Save(savedFile, saved); err != nil {
		log.Printf("Could not save the alarms: %v", err)
	}
}

func find(number int) *Alarm {
	for _, alarm := range saved.Alarms {
		if alarm.ID == number {
			return alarm
		}
	}
	return nil
}

func shownTime(alarm *Alarm) string { return app.Clock(alarm.Hour, alarm.Minute) }

func shownMinutes(minutes int) string {
	if minutes == 1 {
		return "1 minute"
	}
	return fmt.Sprintf("%d minutes", minutes)
}

func shownMoment(moment time.Time) string { return app.Clock(moment.Hour(), moment.Minute()) }

func either(text, other string) string {
	if text != "" {
		return text
	}
	return other
}

// Views

// alarmCard is what Alarm in ui/alarms.slint wants to know.
func alarmCard(alarm *Alarm) Map {
	on, days := alarm.On || alarm.Snooze != nil, "Not scheduled"
	switch {
	case alarm.Snooze != nil && ringing != nil && ringing.alarm == alarm:
		days = "Ringing"
	case alarm.Snooze != nil:
		days = "Snoozed until " + shownMoment(alarm.due())
	case len(alarm.Days) > 0:
		days = namesOf(alarm.Days, app.Weekdays())
	case on:
		days = dayName(alarm.due(), time.Now())
	}
	hour, period, _ := strings.Cut(shownTime(alarm), " ")
	week := []Map{}
	for _, day := range app.Weekdays() {
		number := dayNumber(day)
		week = append(week, Map{"id": number, "letter": dayNames[number][:1], "name": dayNames[number], "on": slices.Contains(alarm.Days, number)})
	}
	return Map{"id": alarm.ID, "time": hour, "period": period, "label": alarm.Name, "days": days, "on": on, "week": week}
}

// showAlarms sends only what has changed: new properties draw the whole list anew.
func showAlarms() {
	alarms := slices.SortedFunc(slices.Values(saved.Alarms), func(a, b *Alarm) int {
		return slices.Compare([]int{a.Hour, a.Minute, a.ID}, []int{b.Hour, b.Minute, b.ID})
	})
	cards := []Map{}
	for _, alarm := range alarms {
		cards = append(cards, alarmCard(alarm))
	}
	changed := Map{}
	for name, value := range (Map{"alarms": cards, "opened": opened, "ready": true}) {
		if !reflect.DeepEqual(shown[name], value) {
			changed[name], shown[name] = value, value
		}
	}
	if len(changed) > 0 {
		app.SetProperties("State", changed)
	}
}

func settingsView() Node {
	return Column(
		Card(
			Text("Volume"),
			Row(Icon("mdi:volume-high"), Slider("volume", float64(saved.Volume)).Range(10, 100)).Gap(16),
		),
		Card(
			Text("Snooze for "+shownMinutes(saved.Snooze)),
			Row(Icon("mdi:alarm-snooze"), Slider("snooze", float64(saved.Snooze)).Range(1, longestSnooze)).Gap(16),
		),
		Card(
			Text("Sound"),
			Row(Icon("mdi:music-note"), Text(either(saved.Sound, "Built-in, louder and louder")).Grow()).Gap(16),
			Row(
				Spacer(),
				If(saved.Sound != "", Button("built-in-sound", "Use the built-in one").Style("text")),
				Button("choose-sound", "Choose a file").Style("tonal"),
			).Gap(8),
		),
	)
}

// show brings every view, and Home Assistant, up to date.
func show() {
	var first *Alarm
	var due time.Time
	for _, alarm := range saved.Alarms {
		if moment := alarm.due(); !moment.IsZero() && (first == nil || moment.Before(due)) {
			first, due = alarm, moment
		}
	}
	showAlarms()
	app.ShowView("settings", settingsView())
	widget, state := Card(Row(Icon("mdi:alarm-off"), Title("Alarm")), Spacer(), Text("Not set").Style("headline")).Color("surface-container-high"), any(nil)
	if first != nil {
		widget = Card(
			Row(Icon("mdi:alarm"), Title(dayName(due, time.Now()))),
			Spacer(),
			Text(shownMoment(due)).Style("headline"),
			Label(either(first.Name, either(namesOf(first.Days, app.Weekdays()), "Once"))),
		).Color("primary-container")
		state = due.Format(time.RFC3339)
	}
	app.ShowView("next", widget)
	app.SetState("next_alarm", state)
	app.SetState("ringing", ringing != nil)
}

// Ringing

func setVolume(percent int) {
	if err := app.SetVolumes(Map{"media": percent}); err != nil {
		log.Printf("The volume stays: %v", err)
	}
}

// rang moves the alarm on, so that it does not ring twice at the same time.
func (alarm *Alarm) rang(now time.Time) {
	alarm.Snooze, alarm.Since, alarm.On = nil, seconds(now), alarm.On && len(alarm.Days) > 0
}

func start(alarm *Alarm) {
	now := time.Now()
	alarm.rang(now)
	// If the program dies now, the snooze makes it ring again at once.
	again := seconds(now)
	alarm.Snooze = &again
	if saved.Quiet == nil {
		quiet := app.Volumes().Media
		saved.Quiet = &quiet
	}
	ringing = &Ring{alarm: alarm, started: now}
	save()
	setVolume(saved.Volume)
	show()
	go question(ringing, shownTime(alarm), either(alarm.Name, "It is time."), fmt.Sprintf("Snooze %d min", saved.Snooze))
}

// question runs without the lock.
func question(ring *Ring, title, text, snooze string) {
	answer, err := app.Alert(title, text, "Stop", snooze)
	if err != nil {
		log.Printf("Nobody can answer on the screen: %v", err)
		return
	}
	lock.Lock()
	defer lock.Unlock()
	// It closes by itself if the display goes away, and then someone may still be asleep.
	end(ring, answer != "Stop")
}

// end returns whether it still rang. Whoever comes first ends it: the screen, Home Assistant or the clock.
func end(ring *Ring, snooze bool) bool {
	if ring == nil || ringing != ring {
		return false
	}
	ringing = nil
	ring.alarm.Snooze = nil
	if snooze {
		until := seconds(time.Now().Add(time.Duration(saved.Snooze) * time.Minute))
		ring.alarm.Snooze = &until
	}
	quiet := saved.Quiet
	saved.Quiet = nil
	save()
	if !ring.playingSince.IsZero() {
		app.Stop()
	}
	if quiet != nil {
		setVolume(*quiet)
	}
	show()
	return true
}

// tell takes the place of the question, which would otherwise stay on the screen. It does not wait.
func tell(message string) {
	go func() { _, _ = app.Dialog("Alarm", message) }()
}

func tellSnoozed() { tell("Snoozed for " + shownMinutes(saved.Snooze) + ".") }

func keepRinging(ring *Ring) {
	now := time.Now()
	if now.Sub(ring.started) > ringFor {
		if end(ring, false) {
			tell("Nobody stopped the alarm at " + shownTime(ring.alarm) + ".")
		}
		return
	}
	if !ring.playingSince.IsZero() || now.Before(ring.nextTry) {
		return
	}
	// An alarm with the wrong sound is better than one without any.
	sounds := []string{soundFile}
	if saved.Sound != "" {
		sounds = []string{ownSound, soundFile}
	}
	var problem error
	for _, file := range sounds {
		if problem = app.Play(Track{Source: file, Title: either(ring.alarm.Name, "Alarm"), Repeat: true}); problem == nil {
			ring.playingSince = time.Now()
			return
		}
	}
	ring.nextTry = now.Add(5 * time.Second)
	if !ring.complained {
		ring.complained = true
		app.Notify(fmt.Sprintf("The alarm has no sound: %v", problem), "", "sound")
	}
}

func checkAlarms() {
	now := time.Now()
	for _, alarm := range saved.Alarms {
		due := alarm.due()
		if due.IsZero() || due.After(now) {
			continue
		}
		if now.Sub(due) <= ringFor {
			start(alarm)
			return
		}
		alarm.rang(now)
		save()
		show()
		app.Notify("The alarm at "+shownTime(alarm)+" did not ring, because the device was off or busy.", "", "")
	}
	if saved.Quiet != nil {
		// The program died while it rang, and came back too late to go on.
		setVolume(*saved.Quiet)
		saved.Quiet = nil
		save()
	}
}

// watch runs without the lock.
func watch() {
	minute := int64(-1)
	for {
		lock.Lock()
		now := time.Now().Unix() / 60
		fresh := now != minute
		if fresh {
			minute = now
			followZone()
		}
		if ringing != nil {
			keepRinging(ringing)
		} else {
			checkAlarms()
		}
		// "Tomorrow" becomes "Today" at midnight.
		if fresh {
			show()
		}
		lock.Unlock()
		time.Sleep(500 * time.Millisecond)
	}
}

func played(event Event) {
	lock.Lock()
	defer lock.Unlock()
	ring := ringing
	if ring == nil || ring.playingSince.IsZero() || event.State == "playing" {
		return
	}
	if event.State == "stopped" && time.Since(ring.playingSince) <= time.Second {
		// A speaker that does not work. The clock tries again.
		ring.playingSince = time.Time{}
		ring.nextTry = time.Now().Add(5 * time.Second)
		return
	}
	// Someone used the player, or other music took the speaker.
	if end(ring, true) {
		tellSnoozed()
	}
}

// Using it. These run without the lock.

func used(event Event) {
	part := strings.TrimPrefix(event.ID, "State.")
	arguments := event.List()
	argument := func(place int) int {
		if place >= len(arguments) {
			return 0
		}
		number, _ := arguments[place].(float64)
		return int(number)
	}
	number := argument(0)
	// The other handlers go on while someone chooses.
	switch part {
	case "add":
		go add()
		return
	case "change-time":
		go changeTime(number)
		return
	case "change-label":
		go changeLabel(number)
		return
	case "choose-sound":
		go chooseSound()
		return
	}
	lock.Lock()
	defer lock.Unlock()
	alarm := find(number)
	switch {
	case part == "volume":
		saved.Volume = int(math.Round(event.Number()))
	case part == "snooze":
		saved.Snooze = max(1, min(longestSnooze, int(math.Round(event.Number()))))
	case part == "built-in-sound":
		saved.Sound = ""
	case alarm == nil:
	case part == "open" && opened == alarm.ID:
		opened = 0
	case part == "open":
		opened = alarm.ID
	case part == "switch" && len(arguments) > 1:
		alarm.On, _ = arguments[1].(bool)
		alarm.Snooze, alarm.Since = nil, seconds(time.Now())
	case part == "toggle-day":
		day := argument(1)
		if place := slices.Index(alarm.Days, day); place >= 0 {
			alarm.Days = slices.Delete(alarm.Days, place, place+1)
		} else {
			alarm.Days = append(alarm.Days, day)
			slices.Sort(alarm.Days)
		}
		alarm.Since = seconds(time.Now())
	case part == "delete":
		saved.Alarms = slices.DeleteFunc(saved.Alarms, func(other *Alarm) bool { return other == alarm })
	}
	save()
	show()
}

func newAlarm(hour, minute int) *Alarm {
	saved.Last++
	alarm := &Alarm{ID: saved.Last, Hour: hour, Minute: minute, Days: []int{}, On: true, Since: seconds(time.Now())}
	saved.Alarms = append(saved.Alarms, alarm)
	return alarm
}

func add() {
	hour, minute, err := app.PickTime("Select time", 7, 0)
	if err != nil {
		return
	}
	lock.Lock()
	defer lock.Unlock()
	opened = newAlarm(hour, minute).ID
	save()
	show()
}

// look returns a copy of the alarm.
func look(number int) (Alarm, bool) {
	lock.Lock()
	defer lock.Unlock()
	if alarm := find(number); alarm != nil {
		return *alarm, true
	}
	return Alarm{}, false
}

// change does something with the alarm, unless it has been deleted meanwhile.
func change(number int, what func(*Alarm)) {
	lock.Lock()
	defer lock.Unlock()
	if alarm := find(number); alarm != nil {
		what(alarm)
		save()
		show()
	}
}

func changeTime(number int) {
	alarm, ok := look(number)
	if !ok {
		return
	}
	if hour, minute, err := app.PickTime("Select time", alarm.Hour, alarm.Minute); err == nil {
		change(number, func(alarm *Alarm) {
			alarm.Hour, alarm.Minute, alarm.On, alarm.Snooze, alarm.Since = hour, minute, true, nil, seconds(time.Now())
		})
	}
}

func changeLabel(number int) {
	alarm, ok := look(number)
	if !ok {
		return
	}
	if name, err := app.Input(Question{Title: "Label", Label: "Label", Value: alarm.Name}); err == nil {
		change(number, func(alarm *Alarm) { alarm.Name = strings.TrimSpace(name) })
	}
}

// chooseSound copies the file and plays the start of it, so that nobody finds out in the morning that it does not work.
func chooseSound() {
	chosen, err := app.PickFile("Sound of the alarm", "mp3", "m4a", "wav", "flac", "ogg")
	if err != nil {
		return
	}
	copied := filepath.Join(Data, ownSound)
	about, err := os.Stat(chosen)
	if err == nil && about.Size() > maxSound {
		tell("This file is too big. It can have 64 MB.")
		return
	}
	if err == nil {
		err = Copy(chosen, copied+".new")
	}
	if err != nil {
		// Without the path.
		var reason *fs.PathError
		if errors.As(err, &reason) {
			err = reason.Err
		}
		tell(fmt.Sprintf("Could not copy this file: %v", err))
		return
	}
	if !trySound(copied, filepath.Base(chosen)) {
		return
	}
	time.Sleep(tryFor)
	lock.Lock()
	defer lock.Unlock()
	// An alarm that has started meanwhile has taken its place.
	if ringing == nil {
		app.Stop()
	}
}

func trySound(copied, name string) bool {
	lock.Lock()
	defer lock.Unlock()
	if ringing != nil {
		os.Remove(copied + ".new")
		return false
	}
	err := app.Play(Track{Source: ownSound + ".new", Title: name})
	if err == nil {
		err = os.Rename(copied+".new", copied)
	}
	if err != nil {
		os.Remove(copied + ".new")
		tell(err.Error())
		return false
	}
	saved.Sound = name
	save()
	show()
	return true
}

func commanded(event Event) {
	lock.Lock()
	defer lock.Unlock()
	snooze := event.Entity == "snooze"
	if !end(ringing, snooze) {
		return
	}
	if snooze {
		tellSnoozed()
	} else {
		tell("The alarm is off.")
	}
}

// By voice. These run without the lock too.

func answer(message string) {
	if err := app.Speak(message); err != nil {
		log.Printf("Could not say this: %v", err)
		app.Notify(message, "", "voice")
	}
}

// said carries out Rosebush's own commands. The manifest says "alarms", so they come here.
func said(event Event) {
	switch event.Intent {
	case "SetAlarm":
		hour, _ := event.Slots["hour"].(float64)
		minute, _ := event.Slots["minute"].(float64)
		answer(setAlarm(int(hour), int(minute)))
	case "SnoozeAlarm", "StopAlarm":
		if message := quieten(event.Intent == "SnoozeAlarm"); message != "" {
			answer(message)
		}
	}
}

func setAlarm(hour, minute int) string {
	lock.Lock()
	defer lock.Unlock()
	var alarm *Alarm
	same := slices.IndexFunc(saved.Alarms, func(alarm *Alarm) bool {
		return alarm.Hour == hour && alarm.Minute == minute && len(alarm.Days) == 0
	})
	if same >= 0 {
		// Saying it twice should not ring twice.
		alarm = saved.Alarms[same]
		alarm.On, alarm.Snooze, alarm.Since = true, nil, seconds(time.Now())
	} else {
		alarm = newAlarm(hour, minute)
	}
	save()
	show()
	return fmt.Sprintf("Alarm set for %s, %s.", shownTime(alarm), strings.ToLower(dayName(alarm.due(), time.Now())))
}

// quieten ends what rings, or else what is snoozed, and returns what to say about it.
func quieten(snooze bool) string {
	lock.Lock()
	defer lock.Unlock()
	if end(ringing, snooze) {
		// Whatever asked on the screen is answered.
		app.CloseDialog()
		if snooze {
			return "Snoozed for " + shownMinutes(saved.Snooze) + "."
		}
		return ""
	}
	stopped := false
	for _, alarm := range saved.Alarms {
		if !snooze && alarm.Snooze != nil {
			alarm.Snooze, alarm.Since, stopped = nil, seconds(time.Now()), true
		}
	}
	if !stopped {
		return "No alarm is ringing."
	}
	save()
	show()
	return "The alarm is off."
}

func main() {
	app = Connect()
	if err := Load(savedFile, &saved); err != nil {
		log.Fatalf("Could not read the alarms: %v", err)
	}
	for _, alarm := range saved.Alarms {
		// 0 is no time either.
		if alarm.Snooze != nil && *alarm.Snooze == 0 {
			alarm.Snooze = nil
		}
	}
	if path := filepath.Join(Data, soundFile); !exists(path) {
		if err := WriteFile(path, makeSound()); err != nil {
			log.Fatalf("Could not write the sound: %v", err)
		}
	}
	app.On("playback", played)
	app.On("format", func(Event) {
		lock.Lock()
		defer lock.Unlock()
		show()
	})
	app.On("input", used)
	app.On("entity-command", commanded)
	app.On("voice-command", said)
	// Home Assistant calls the first one "…_next_alarm", which is what the Today page looks for.
	if err := app.SetEntities(
		Entity{Kind: "text-sensor", ID: "next_alarm", Name: "Next alarm", Icon: "mdi:alarm"},
		Entity{Kind: "binary-sensor", ID: "ringing", Name: "Ringing", Icon: "mdi:bell-ring"},
		Entity{Kind: "button", ID: "stop", Name: "Stop", Icon: "mdi:alarm-off"},
		Entity{Kind: "button", ID: "snooze", Name: "Snooze", Icon: "mdi:alarm-snooze"},
	); err != nil {
		log.Print(err)
	}
	go watch()
	app.Run()
}

func exists(path string) bool {
	_, err := os.Stat(path)
	return err == nil
}
