// An app for an_app_takes_its_voice_commands_from_the_assistant in tests.rs.
package main

import (
	"fmt"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

func main() {
	app := Connect()
	app.On("voice-command", func(event Event) {
		app.Show(Text(fmt.Sprintf("%s: %s, %v at %v", event.Intent, event.Text, event.Slots["lamp"], event.Slots["level"])))
	})
	slots := map[string][]string{"lamp": {"desk", "shelf"}}
	if err := app.SetVoiceCommands("[Dim]\ndim [my] $lamp{lamp} to (0..100){level} [percent]", slots, true); err != nil {
		panic(err)
	}
	if err := app.SetVoiceCommands("[Dim]\ndim (it", nil, nil); err != nil {
		app.Show(Text(err.Error()))
	}
	app.Run()
}
