// An app for an_app_lives_its_whole_life in tests.rs.
package main

import (
	"os"
	"path/filepath"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

var app = Connect()

func refused(kind string, data Map) Node {
	if _, err := app.Ask(kind, data); err != nil {
		return Text(err.Error())
	}
	return Text("")
}

func used(event Event) {
	switch event.ID {
	case "ask":
		button, err := app.Dialog("Sure?", "", "No", "Yes")
		if err != nil {
			button = err.Error()
		}
		app.Show(Text(button))
	case "crash":
		os.Exit(3)
	case "limits":
		app.Show(Column(
			refused("call-service", Map{"domain": "light", "service": "turn_on"}),
			refused("nonsense", nil),
			refused("show", Map{"root": Image("../../../daemon.json")}),
			refused("set-state", Map{"entity": "mode", "state": "Loud"}),
			Text(os.Getenv("HOME")),
			refused("show", Map{"root": Image(filepath.Join(Files, "shared.png"))}),
			refused("set-voice-commands", Map{"sentences": "[Dim]\ndim it"}),
		))
	}
}

func main() {
	app.On("input", used)
	app.On("entity-command", func(event Event) { app.SetState(event.Entity, event.Value) })
	if err := app.SetEntities(Entity{Kind: "select", ID: "mode", Name: "Mode", Options: []string{"Quiet", "Bright"}, State: "Quiet"}); err != nil {
		panic(err)
	}
	app.SetProperties("State", Map{"level": 0.5})
	app.Show(Column(Button("ask", "Ask"), Image("icon.png"), Video("film", "icon.png", "play", "sound"), Video("live", "https://example.org/a.m3u8")))
	app.Run()
}
