// Watches the soil of a plant and waters it. An example of what a Rosebush app can do: see docs/apps.md.
package main

import (
	"fmt"
	"log"
	"math"
	"strings"
	"sync"
	"time"
	"unicode"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

const settingsFile = "settings.json"

var modes = []string{"Off", "Remind me", "By itself"}

// Plant stands in for the hardware. With a real sensor, moisture would come from an ADC, for example the file
// /sys/bus/iio/devices/iio:device0/in_voltage0_raw, and pumping would switch a GPIO pin.
type Plant struct {
	moisture float64
	pumping  bool
}

func (plant *Plant) passTime(seconds float64) {
	change := -0.05
	if plant.pumping {
		change = 4
	}
	plant.moisture = max(0, min(100, plant.moisture+seconds*change))
}

var app *App

// The clock below and the handlers run in different goroutines.
var lock sync.Mutex
var plant = Plant{moisture: 47}
var settings = struct {
	Name   string `json:"name"`
	Target int    `json:"target"`
	Mode   string `json:"mode"`
	Note   string `json:"note"`
}{Name: "Basil", Target: 40, Mode: "Remind me"}

func percent() int { return int(math.Round(plant.moisture)) }

func dry() bool { return plant.moisture < float64(settings.Target) }

// show brings every view, and Home Assistant, up to date. The caller holds the lock.
func show() {
	moisture, color, state, water := percent(), "primary-container", "The soil is fine", "Tap to start"
	if dry() {
		color, state = "tertiary-container", "Too dry"
	}
	if plant.pumping {
		water = "On, tap to stop"
	}
	app.Show(Column(
		Row(
			Card(
				Row(Icon("mdi:sprout").Width(32), Title(settings.Name)),
				Spacer(),
				Text(fmt.Sprintf("%d%%", moisture)).Style("display"),
				Text(state),
				Progress(float64(moisture)),
			).Color(color),
			Column(
				Tile("water", "Water", water).Icon("mdi:watering-can").With("on", plant.pumping).Grow(),
				LevelTile("target", "Keep above", float64(settings.Target)).Icon("mdi:water-percent").Grow(),
			),
		).Grow(),
		Choice("mode", modes, settings.Mode),
		Row(
			TextField("name", "Name", settings.Name),
			Button("note", "Note").Style("tonal").Icon("mdi:microphone"),
			Button("say", "Say it").Icon("mdi:bullhorn"),
		),
		If(settings.Note != "", Label(settings.Note)),
	))
	app.ShowView("controls", Card(
		Row(Icon("mdi:watering-can").Width(32), Title("Watering"), Spacer(), Switch("water", "", plant.pumping)),
		Text(fmt.Sprintf("%s is kept above %d%%.", settings.Name, settings.Target)),
		Spacer(),
		Slider("target", float64(settings.Target)),
	))
	app.SetProperties("State", Map{"moisture": moisture, "target": settings.Target, "pumping": plant.pumping})
	app.SetState("moisture", moisture)
	app.SetState("pump", plant.pumping)
	app.SetState("target", settings.Target)
	app.SetState("mode", settings.Mode)
}

// change changes the settings or the plant, and shows it.
func change(what func()) {
	lock.Lock()
	defer lock.Unlock()
	what()
	if err := Save(settingsFile, settings); err != nil {
		log.Printf("Could not save the settings: %v", err)
	}
	show()
}

func water(on bool) { change(func() { plant.pumping = on }) }

func target(value float64) { change(func() { settings.Target = int(math.Round(value)) }) }

func name() string {
	lock.Lock()
	defer lock.Unlock()
	return settings.Name
}

func check(err error) {
	if err != nil {
		log.Print(err)
	}
}

func sayMoisture() {
	lock.Lock()
	text := fmt.Sprintf("%s is at %d percent.", settings.Name, percent())
	lock.Unlock()
	check(app.Speak(text))
}

func used(event Event) {
	switch event.ID {
	case "water", "State.water":
		on, given := event.Bool()
		change(func() { plant.pumping = given && on || !given && !plant.pumping })
	case "target":
		target(event.Number())
	case "mode":
		change(func() { settings.Mode = event.String() })
	case "name":
		change(func() { settings.Name = event.String() })
		listenForCommands()
	case "note":
		note, err := app.Transcribe()
		check(err)
		if note == "" {
			return
		}
		answer, err := app.Dialog("Keep this note?", note, "Keep", "Drop")
		check(err)
		if answer == "Keep" {
			change(func() { settings.Note = note })
		}
	case "say":
		sayMoisture()
	}
}

func commanded(event Event) {
	switch event.Entity {
	case "pump":
		on, _ := event.Bool()
		water(on)
	case "target":
		target(event.Number())
	case "mode":
		change(func() { settings.Mode = event.String() })
	}
}

// listenForCommands has the name of the plant as part of the sentences, so they change with it.
func listenForCommands() {
	plain := strings.Map(func(letter rune) rune {
		if unicode.IsLetter(letter) || unicode.IsDigit(letter) {
			return letter
		}
		return ' '
	}, name())
	check(app.SetVoiceCommands(`
		[Water]
		(water | start watering) <which>
		which = [my | the] ($name | plant | plants)
		[Stop]
		stop watering [<Water.which>]
		[Moisture]
		how (is | wet is | dry is) <Water.which> [doing]
		[Target]
		keep <Water.which> above (5..95){target} [percent]
		[Note]
		note for <Water.which> *{note}
	`, map[string][]string{"name": {plain}}, true))
}

func told(event Event) {
	switch event.Intent {
	case "Water":
		water(true)
		check(app.Speak("Watering " + name() + "."))
	case "Stop":
		water(false)
	case "Moisture":
		sayMoisture()
	case "Target":
		value, _ := event.Slots["target"].(float64)
		target(value)
	case "Note":
		note, _ := event.Slots["note"].(string)
		change(func() { settings.Note = note })
	}
}

func watch() {
	reminded := false
	type moment struct {
		moisture int
		pumping  bool
	}
	shown := moment{moisture: -1}
	for range time.Tick(500 * time.Millisecond) {
		lock.Lock()
		plant.passTime(0.5)
		dry := dry()
		if plant.pumping && plant.moisture > float64(settings.Target)+15 {
			plant.pumping = false
		} else if dry && settings.Mode == "By itself" {
			plant.pumping = true
		}
		remind := dry && settings.Mode == "Remind me"
		if remind && !reminded {
			app.Notify(settings.Name+" needs water.", "", "dry")
		} else if reminded && !dry {
			app.ClearNotification("dry")
		}
		reminded = remind
		if now := (moment{percent(), plant.pumping}); now != shown {
			shown = now
			show()
		}
		lock.Unlock()
	}
}

func main() {
	app = Connect()
	if err := Load(settingsFile, &settings); err != nil {
		log.Fatalf("Could not read the settings: %v", err)
	}
	app.On("input", used)
	app.On("entity-command", commanded)
	app.On("voice-command", told)
	check(app.SetEntities(
		Entity{Kind: "sensor", ID: "moisture", Name: "Moisture", Unit: "%", Class: "moisture"},
		Entity{Kind: "switch", ID: "pump", Name: "Pump", Icon: "mdi:water-pump"},
		Entity{Kind: "number", ID: "target", Name: "Target", Unit: "%", Min: 5, Max: 95},
		Entity{Kind: "select", ID: "mode", Name: "Mode", Options: modes},
	))
	listenForCommands()
	go watch()
	app.Run()
}
