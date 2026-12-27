// Plays the videos of examples/video_check.rs and shows what it hears about them.
package main

import (
	"encoding/json"
	"log"
	"os"
	"path/filepath"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

var app = Connect()
var port string
var which, bare = "film", false
var more, heard = Map{}, Map{}

func show() {
	source := map[string]string{"film": "film.mp4", "live": "http://127.0.0.1:" + port + "/live", "broken": "broken.mp4"}[which]
	bar := map[string][]string{"film": Controls, "live": {"play", "time", "sound"}, "broken": {"play"}}[which]
	if bare {
		bar = nil
	}
	video := Video(which, source, bar...).With("live", which == "live").Grow()
	for name, value := range more {
		video = video.With(name, value)
	}
	about, err := json.Marshal(heard)
	if err != nil {
		log.Fatal(err)
	}
	var buttons []Node
	for _, name := range []string{"film", "live", "broken", "pause", "jump", "bare"} {
		buttons = append(buttons, Button(name, name))
	}
	app.Show(Column(Row(buttons...), Text(string(about)), video))
	app.ShowView("clip", Video("clip", "film.mp4").With("muted", true).With("repeat", true).Style("cover").Grow())
}

func used(event Event) {
	value, _ := event.Value.(Map)
	switch {
	case (event.ID == "film" || event.ID == "live" || event.ID == "broken") && value == nil && event.ID != which:
		which, bare, more, heard = event.ID, false, Map{}, Map{}
	case event.ID == "pause":
		more["playing"] = false
	case event.ID == "jump":
		more["position"] = 20
	case event.ID == "bare":
		bare = true
	case event.View == "main" && value != nil:
		heard = value
	case event.View == "main":
		heard = Map{"tapped": true}
	}
	show()
}

func main() {
	contents, err := os.ReadFile(filepath.Join(Data, "port"))
	if err != nil {
		log.Fatal(err)
	}
	port = string(contents)
	app.On("input", used)
	show()
	app.Run()
}
