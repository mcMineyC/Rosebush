// Uses what the example app does not, and shows what came of it. For apps_check.
package main

import (
	"fmt"
	"os"
	"strings"
	"syscall"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

var app = Connect()
var seen []string

func show() {
	var buttons, lines []Node
	for _, name := range []string{"home", "sound", "track", "limits", "crash", "leave"} {
		buttons = append(buttons, Button(name, name))
	}
	for _, line := range seen {
		lines = append(lines, Label(line))
	}
	app.Show(Column(append([]Node{Row(buttons...).Gap(8)}, lines...)...).Gap(4))
}

func report(words ...any) {
	seen = append(seen, strings.TrimSpace(fmt.Sprintln(words...)))
	show()
}

func try(err error) {
	if err != nil {
		report(err)
	}
}

func pressed(event Event) {
	seen = nil
	switch event.ID {
	case "home":
		app.Watch("light.be*")
		try(app.Call("light.turn_on", Map{"entity_id": "light.bed", "brightness_pct": 40}))
		report("called")
	case "sound":
		try(app.SetVolumes(Map{"media": 35}))
		try(app.Play(Track{Source: "chime.flac", Title: "Chime", Artist: "Probe", Cover: "icon.png"}))
		report("playing")
	case "track":
		app.NowPlaying(&Track{Title: "Outside", Artist: "Someone", Length: 100, Position: 10})
		report("track")
	case "limits":
		for _, request := range []struct {
			kind string
			data Map
		}{
			{"transcribe", nil}, {"set-entities", Map{"entities": []any{}}}, {"play", Map{"source": "../../../etc/passwd"}}, {"nonsense", nil},
			{"show", Map{"view": "other", "root": Map{}}}, {"call-service", Map{"domain": "../x", "service": "y"}},
		} {
			if _, err := app.Ask(request.kind, request.data); err != nil {
				report(request.kind, "-", err)
			} else {
				report(request.kind, "worked")
			}
		}
	case "crash":
		_ = syscall.Kill(os.Getpid(), syscall.SIGKILL)
	case "leave":
		os.Exit(0)
	}
}

func main() {
	app.On("states", func(event Event) {
		for _, state := range event.States {
			if state.State != nil {
				report(state.EntityID, *state.State)
			}
		}
	})
	app.On("playback", func(event Event) { report("sound", event.State) })
	app.On("playback-command", func(event Event) { report("command", event.Command) })
	app.On("volumes", func(event Event) { report("media volume", event.Media) })
	app.On("input", pressed)
	fmt.Println("the probe runs")
	show()
	app.Run()
}
