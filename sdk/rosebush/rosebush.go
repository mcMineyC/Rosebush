// Package rosebush is everything that a Rosebush app needs. It uses only Go's standard library.
//
//	app := rosebush.Connect()
//	app.On("input", func(event rosebush.Event) {
//		app.Notify("You used "+event.ID, "", "")
//	})
//	app.Show(rosebush.Column(rosebush.Button("hello", "Say hello").Icon("mdi:hand-wave")))
//	app.Run()
//
// docs/apps.md explains the messages behind this. Handlers run one after another in the goroutine that called Run, so they may
// wait for answers. Everything here can be used from several goroutines at once.
package rosebush

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net"
	"os"
	"slices"
	"strings"
	"sync"
	"time"
)

// Map is a JSON object.
type Map = map[string]any

// Refused is why Rosebush did not do what was asked.
type Refused string

func (reason Refused) Error() string { return string(reason) }

// ErrClosed says that someone closed a dialog without an answer.
var ErrClosed = errors.New("someone closed it")

const patience = time.Minute

// Volumes are in percent.
type Volumes struct {
	Media        int `json:"media"`
	Assistant    int `json:"assistant"`
	Notification int `json:"notification"`
}

// Format is how the person wants to read times, from Rosebush's settings. "format" events say when it changes.
type Format struct {
	Use24Hour          bool `json:"use-24-hour"`
	WeekStartsOnMonday bool `json:"week-starts-on-monday"`
}

// State is a state of Home Assistant. State is nil when the entity is gone.
type State struct {
	EntityID   string  `json:"entity_id"`
	State      *string `json:"state"`
	Attributes Map     `json:"attributes"`
}

// Size is in the units of a node's width.
type Size struct{ Width, Height float64 }

// PageFile is a file from the browser of a phone.
type PageFile struct {
	Name string `json:"name"`
	Path string `json:"path"`
	Size int64  `json:"size"`
}

// Event is something that Rosebush tells. Which fields matter depends on Type; docs/apps.md lists them.
type Event struct {
	Type string `json:"type"`

	// Of "input", "opened" and "closed".
	View string `json:"view"`
	ID   string `json:"id"`
	// The new state of a part or an entity. See Number, Bool, String and List.
	Value  any     `json:"value"`
	Width  float64 `json:"width"`
	Height float64 `json:"height"`

	// Of "entity-command".
	Entity string `json:"entity"`

	// Of "voice-command".
	Intent string `json:"intent"`
	Text   string `json:"text"`
	Heard  string `json:"heard"`
	Slots  Map    `json:"slots"`

	// Of "states", "playback" and "playback-command", whose command is a string or {"seek": seconds}.
	States  []State `json:"states"`
	State   string  `json:"state"`
	Command any     `json:"command"`

	// Of "page-message" and "page-closed".
	Page uint64    `json:"page"`
	Call uint64    `json:"call"`
	Data any       `json:"data"`
	File *PageFile `json:"file"`

	Volumes
	Format

	ref    *uint64
	result json.RawMessage
	failed string
}

// Number is the value, or 0 if it is not a number.
func (event Event) Number() float64 { return number(event.Value) }

// Bool is the value, and whether it is true or false at all.
func (event Event) Bool() (value, ok bool) {
	value, ok = event.Value.(bool)
	return
}

// String is the value, or "" if it is not a text.
func (event Event) String() string {
	text, _ := event.Value.(string)
	return text
}

// List has the arguments of a callback in a Slint file.
func (event Event) List() []any {
	list, _ := event.Value.([]any)
	return list
}

func number(value any) float64 {
	number, _ := value.(float64)
	return number
}

// App is the connection to Rosebush.
type App struct {
	handlers map[string][]func(Event)
	events   *queue

	writing sync.Mutex
	socket  net.Conn

	lock        sync.Mutex
	gone        bool
	last        uint64
	waiting     map[uint64]func(Event)
	pages       map[uint64]func(Event)
	permissions []string
	volumes     Volumes
	format      Format
	states      map[string]State
	views       map[string]Size
}

// Connect says hello to Rosebush. The program ends if that does not work.
func Connect() *App {
	log.SetFlags(0)
	socket, err := net.Dial("unix", os.Getenv("ROSEBUSH_SOCKET"))
	if err != nil {
		log.Fatalf("Could not reach Rosebush, which has to start this program: %v", err)
	}
	app := &App{
		handlers: map[string][]func(Event){}, events: newQueue(), socket: socket,
		waiting: map[uint64]func(Event){}, pages: map[uint64]func(Event){}, states: map[string]State{}, views: map[string]Size{},
	}
	app.write(Map{"type": "hello", "token": os.Getenv("ROSEBUSH_TOKEN")})
	reader := bufio.NewReader(socket)
	line, err := reader.ReadBytes('\n')
	var welcome struct {
		Permissions []string `json:"permissions"`
		Volumes     Volumes  `json:"volumes"`
		Format      Format   `json:"format"`
	}
	if err != nil || json.Unmarshal(line, &welcome) != nil {
		log.Fatal("Rosebush did not accept this app")
	}
	app.permissions, app.volumes, app.format = welcome.Permissions, welcome.Volumes, welcome.Format
	go app.read(reader)
	return app
}

// Events

// On calls the function with every event of this kind, such as "input" or "entity-command". Use it before Run.
func (app *App) On(kind string, function func(Event)) {
	app.handlers[kind] = append(app.handlers[kind], function)
}

// Run handles events until Rosebush goes away.
func (app *App) Run() {
	for {
		event, ok := app.events.next()
		if !ok {
			return
		}
		for _, function := range app.handlers[event.Type] {
			function(event)
		}
	}
}

func parse(line []byte) (Event, error) {
	var event Event
	if err := json.Unmarshal(line, &event); err != nil {
		return event, err
	}
	if event.Type == "done" || event.Type == "failed" {
		var answer struct {
			Ref    *uint64         `json:"ref"`
			Result json.RawMessage `json:"result"`
			Error  string          `json:"error"`
		}
		if err := json.Unmarshal(line, &answer); err != nil {
			return event, err
		}
		event.ref, event.result, event.failed = answer.Ref, answer.Result, answer.Error
	}
	return event, nil
}

func (app *App) read(reader *bufio.Reader) {
	for {
		line, err := reader.ReadBytes('\n')
		if err != nil {
			break
		}
		event, err := parse(line)
		if err != nil {
			log.Printf("Rosebush sent something unknown: %v", err)
			continue
		}
		app.dispatch(event)
	}
	app.lock.Lock()
	waiting := app.waiting
	app.waiting, app.gone = map[uint64]func(Event){}, true
	app.lock.Unlock()
	for _, tell := range waiting {
		tell(Event{Type: "failed", failed: "Rosebush went away"})
	}
	app.events.close()
}

func (app *App) dispatch(event Event) {
	app.lock.Lock()
	if event.ref != nil {
		tell := app.waiting[*event.ref]
		delete(app.waiting, *event.ref)
		app.lock.Unlock()
		if tell != nil {
			tell(event)
		}
		return
	}
	var own func(Event)
	switch event.Type {
	case "failed":
		log.Printf("Rosebush: %s", event.failed)
	case "format":
		app.format = event.Format
	case "volumes":
		app.volumes = event.Volumes
	case "states":
		for _, state := range event.States {
			app.states[state.EntityID] = state
		}
	case "opened":
		app.views[event.View] = Size{event.Width, event.Height}
	case "closed":
		delete(app.views, event.View)
	case "page-message", "page-closed":
		// ReceiveFile waits for these itself.
		own = app.pages[event.Page]
	}
	app.lock.Unlock()
	if own != nil {
		own(event)
	} else {
		app.events.add(event)
	}
}

// What Rosebush has told

// Permissions are those that the person has allowed.
func (app *App) Permissions() []string { return app.permissions }

// Volumes are what they are now.
func (app *App) Volumes() Volumes {
	app.lock.Lock()
	defer app.lock.Unlock()
	return app.volumes
}

// Format is how to write times. See also Clock and Weekdays.
func (app *App) Format() Format {
	app.lock.Lock()
	defer app.lock.Unlock()
	return app.format
}

// State is Home Assistant's state of an entity that Watch has asked for.
func (app *App) State(entity string) (State, bool) {
	app.lock.Lock()
	defer app.lock.Unlock()
	state, ok := app.states[entity]
	return state, ok
}

// Opened is the size of a view, and whether someone sees it now.
func (app *App) Opened(view string) (Size, bool) {
	app.lock.Lock()
	defer app.lock.Unlock()
	size, ok := app.views[view]
	return size, ok
}

// Clock writes a time like the rest of the screen, such as "7:05 PM" or "19:05".
func (app *App) Clock(hour, minute int) string {
	if app.Format().Use24Hour {
		return fmt.Sprintf("%d:%02d", hour, minute)
	}
	half := "AM"
	if hour >= 12 {
		half = "PM"
	}
	return fmt.Sprintf("%d:%02d %s", (hour+11)%12+1, minute, half)
}

// Weekdays are the days in the order of a calendar's columns.
func (app *App) Weekdays() []time.Weekday {
	days := []time.Weekday{time.Sunday, time.Monday, time.Tuesday, time.Wednesday, time.Thursday, time.Friday, time.Saturday}
	if app.Format().WeekStartsOnMonday {
		return append(days[1:], time.Sunday)
	}
	return days
}

// Requests

func (app *App) write(message Map) {
	line, err := json.Marshal(message)
	if err != nil {
		log.Printf("Could not write a message: %v", err)
		return
	}
	app.writing.Lock()
	defer app.writing.Unlock()
	// If this fails, the reader notices as well.
	_, _ = app.socket.Write(append(line, '\n'))
}

func message(kind string, data Map) Map {
	result := Map{"type": kind}
	for name, value := range data {
		result[name] = value
	}
	return result
}

// Send sends a request without waiting. If it fails, the log says why.
func (app *App) Send(kind string, data Map) { app.write(message(kind, data)) }

// Ask sends a request and returns its result, which is empty JSON for many. The error is a Refused if it fails.
func (app *App) Ask(kind string, data Map) (json.RawMessage, error) {
	return app.ask(kind, data, patience)
}

func (app *App) expect(tell func(Event)) (uint64, bool) {
	app.lock.Lock()
	defer app.lock.Unlock()
	app.last++
	if !app.gone {
		app.waiting[app.last] = tell
	}
	return app.last, !app.gone
}

// forget returns whether there was still no answer.
func (app *App) forget(ref uint64) bool {
	app.lock.Lock()
	defer app.lock.Unlock()
	_, waits := app.waiting[ref]
	delete(app.waiting, ref)
	return waits
}

func (app *App) ask(kind string, data Map, limit time.Duration) (json.RawMessage, error) {
	answer := make(chan Event, 1)
	ref, ok := app.expect(func(event Event) { answer <- event })
	if !ok {
		return nil, Refused("Rosebush went away")
	}
	request := message(kind, data)
	request["ref"] = ref
	app.write(request)
	var late <-chan time.Time
	if limit > 0 {
		timer := time.NewTimer(limit)
		defer timer.Stop()
		late = timer.C
	}
	select {
	case event := <-answer:
		if event.Type == "failed" {
			return nil, Refused(event.failed)
		}
		return event.result, nil
	case <-late:
		app.forget(ref)
		return nil, Refused("There was no answer in time")
	}
}

// Show replaces the app's own page.
func (app *App) Show(root Node) { app.ShowView("main", root) }

// ShowView replaces "settings" or a widget.
func (app *App) ShowView(view string, root Node) { app.Send("show", Map{"view": view, "root": root}) }

// SetProperties sets properties of the exported global in the app's Slint files.
func (app *App) SetProperties(global string, values Map) {
	app.Send("set-properties", Map{"global": global, "values": values})
}

// Watch asks for the states of these entities, now and at every change. "light.*" means all lights.
func (app *App) Watch(entities ...string) { app.Send("watch-states", Map{"entities": entities}) }

// Call performs an action in Home Assistant: app.Call("light.turn_on", rosebush.Map{"entity_id": "light.desk"}).
func (app *App) Call(action string, data Map) error {
	domain, service, _ := strings.Cut(action, ".")
	_, err := app.Ask("call-service", Map{"domain": domain, "service": service, "data": data})
	return err
}

// Track is what plays. Source is a file in Data, the app's own folder or Files, or an address.
type Track struct {
	Source, Title, Artist, Album, Cover string
	// Over and over, until something stops it.
	Repeat bool
	// In seconds, for NowPlaying.
	Position, Length float64
}

// Play returns when the sound starts.
func (app *App) Play(track Track) error {
	_, err := app.Ask("play", Map{"source": track.Source, "title": track.Title, "artist": track.Artist, "album": track.Album, "cover": track.Cover, "repeat": track.Repeat})
	return err
}

func (app *App) Pause()  { app.Send("control-playback", Map{"command": "pause"}) }
func (app *App) Resume() { app.Send("control-playback", Map{"command": "play"}) }
func (app *App) Stop()   { app.Send("control-playback", Map{"command": "stop"}) }

// NowPlaying is for sound that the app makes itself. With nil, it no longer plays.
func (app *App) NowPlaying(track *Track) {
	if track == nil {
		app.Send("now-playing", Map{"track": nil})
		return
	}
	app.Send("now-playing", Map{"track": Map{
		"title": track.Title, "artist": track.Artist, "album": track.Album, "cover": track.Cover,
		"playing": true, "position": track.Position, "length": track.Length,
	}})
}

// SetVolumes changes any of "media", "assistant" and "notification", in percent.
func (app *App) SetVolumes(volumes Map) error {
	_, err := app.Ask("set-volumes", volumes)
	return err
}

// Speak says this with the voice of the assistant.
func (app *App) Speak(text string) error {
	_, err := app.Ask("speak", Map{"text": text})
	return err
}

// Transcribe listens to one sentence and returns it. It is empty if nobody said anything.
func (app *App) Transcribe() (string, error) {
	result, err := app.Ask("transcribe", nil)
	if err != nil {
		return "", err
	}
	var heard struct{ Text string }
	err = json.Unmarshal(result, &heard)
	return heard.Text, err
}

// SetVoiceCommands takes these sentences from the assistant, in the syntax of Rhasspy, in place of all earlier ones:
//
//	app.SetVoiceCommands("[Water]\nwater the $plant{plant}", map[string][]string{"plant": {"basil", "mint"}}, true)
//
// They arrive as "voice-command" events. strip is true to ignore words such as "please" and "the", false for none, or a
// []string with the words to ignore. The error names the line if there is a mistake.
func (app *App) SetVoiceCommands(sentences string, slots map[string][]string, strip any) error {
	if slots == nil {
		slots = map[string][]string{}
	}
	if strip == nil {
		strip = false
	}
	_, err := app.Ask("set-voice-commands", Map{"sentences": sentences, "slots": slots, "strip": strip})
	return err
}

// Notify shows a notification. Without a title, it has the name of the app. One with the same tag replaces the earlier one.
func (app *App) Notify(message, title, tag string) {
	app.Send("notify", Map{"title": title, "message": message, "tag": tag})
}

// ClearNotification takes back the one with this tag.
func (app *App) ClearNotification(tag string) { app.Send("clear-notification", Map{"tag": tag}) }

// Dialogs

type dialogAnswer struct {
	Button string `json:"button"`
	Text   string `json:"text"`
}

func (app *App) dialog(data Map) (dialogAnswer, error) {
	var answer dialogAnswer
	// It waits as long as it takes.
	result, err := app.ask("dialog", data, 0)
	if err == nil {
		err = json.Unmarshal(result, &answer)
	}
	return answer, err
}

func (app *App) dialogText(data Map) (string, error) {
	answer, err := app.dialog(data)
	if err == nil && answer.Button == "" {
		err = ErrClosed
	}
	return answer.Text, err
}

func list(texts []string) []string { return append([]string{}, texts...) }

// Dialog returns the button, or "" if someone closed the dialog. Without buttons, it has "OK".
func (app *App) Dialog(title, text string, buttons ...string) (string, error) {
	answer, err := app.dialog(Map{"title": title, "text": text, "buttons": list(buttons)})
	return answer.Button, err
}

// Alert is like Dialog, but fills the screen and comes before everything else, for what cannot wait.
func (app *App) Alert(title, text string, buttons ...string) (string, error) {
	answer, err := app.dialog(Map{"title": title, "text": text, "buttons": list(buttons), "alert": true})
	return answer.Button, err
}

// ShowCode shows a text or an address as a QR code. It returns the button, or "" if someone or CloseDialog closed it.
func (app *App) ShowCode(title, content, text string, buttons ...string) (string, error) {
	if len(buttons) == 0 {
		buttons = []string{"Close"}
	}
	answer, err := app.dialog(Map{"title": title, "text": text, "buttons": buttons, "qr": content})
	return answer.Button, err
}

// Question is what Input asks. The button is "OK" unless there is another one.
type Question struct {
	Title, Text, Label, Value, Button string
	Password                          bool
}

// Input asks for a text with the keyboard. The error is ErrClosed if someone closed it.
func (app *App) Input(question Question) (string, error) {
	if question.Button == "" {
		question.Button = "OK"
	}
	return app.dialogText(Map{
		"title": question.Title, "text": question.Text, "buttons": []string{question.Button},
		"field": Map{"label": question.Label, "value": question.Value, "password": question.Password},
	})
}

// PickTime asks for a time, on the face of a clock. The error is ErrClosed if someone closed it.
func (app *App) PickTime(title string, hour, minute int) (int, int, error) {
	text, err := app.dialogText(Map{"title": title, "time": Map{"hour": hour, "minute": minute}})
	if err == nil {
		_, err = fmt.Sscanf(text, "%d:%d", &hour, &minute)
	}
	return hour, minute, err
}

// PickFile asks for a file on this computer: app.PickFile("Music", "mp3", "flac"). It returns the whole path, or ErrClosed if
// someone closed it. The file may be gone later, so copy what you need.
func (app *App) PickFile(title string, extensions ...string) (string, error) {
	return app.dialogText(Map{"title": title, "file": Map{"extensions": list(extensions)}})
}

// CloseDialog closes the app's dialog, as if someone had done it.
func (app *App) CloseDialog() { app.Send("close-dialog", nil) }

// Entities

// Entity is offered to Home Assistant. Kind is sensor, binary-sensor, text-sensor, switch, number, select or button.
type Entity struct {
	Kind     string   `json:"type"`
	ID       string   `json:"id"`
	Name     string   `json:"name"`
	Icon     string   `json:"icon,omitempty"`
	Unit     string   `json:"unit,omitempty"`
	Class    string   `json:"class,omitempty"`
	Decimals int      `json:"decimals,omitempty"`
	Min      float64  `json:"min,omitempty"`
	Max      float64  `json:"max,omitempty"`
	Step     float64  `json:"step,omitempty"`
	Options  []string `json:"options,omitempty"`
	State    any      `json:"state,omitempty"`
}

// SetEntities offers these to Home Assistant, in place of all earlier ones.
func (app *App) SetEntities(entities ...Entity) error {
	_, err := app.Ask("set-entities", Map{"entities": slices.Concat([]Entity{}, entities)})
	return err
}

// SetState tells Home Assistant the state of an entity. nil means unknown.
func (app *App) SetState(entity string, state any) {
	app.Send("set-state", Map{"entity": entity, "state": state})
}

// queue holds events without a limit, because Rosebush disconnects apps that do not read.
type queue struct {
	lock   sync.Mutex
	filled *sync.Cond
	events []Event
	closed bool
}

func newQueue() *queue {
	queue := &queue{}
	queue.filled = sync.NewCond(&queue.lock)
	return queue
}

func (queue *queue) add(event Event) {
	queue.lock.Lock()
	defer queue.lock.Unlock()
	queue.events = append(queue.events, event)
	queue.filled.Signal()
}

func (queue *queue) close() {
	queue.lock.Lock()
	defer queue.lock.Unlock()
	queue.closed = true
	queue.filled.Broadcast()
}

func (queue *queue) next() (Event, bool) {
	queue.lock.Lock()
	defer queue.lock.Unlock()
	for len(queue.events) == 0 && !queue.closed {
		queue.filled.Wait()
	}
	if len(queue.events) == 0 {
		return Event{}, false
	}
	event := queue.events[0]
	queue.events = queue.events[1:]
	return event, true
}
