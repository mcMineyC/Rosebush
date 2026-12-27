// An app for phones_reach_the_pages_of_an_app in tests.rs.
package main

import (
	"errors"
	"os"
	"path/filepath"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

var app = Connect()

func read(path string) string {
	contents, err := os.ReadFile(path)
	if err != nil {
		panic(err)
	}
	return string(contents)
}

func check(path string) error {
	if read(path) == "bad" {
		return errors.New("That is a bad one")
	}
	return nil
}

func used(event Event) {
	switch event.ID {
	case "receive":
		path, err := app.ReceiveFile(FileRequest{Title: "A note", Extensions: []string{"txt"}, Check: check})
		if errors.Is(err, ErrClosed) {
			app.Show(Text("nothing"))
			return
		}
		if err != nil {
			panic(err)
		}
		name, err := filepath.Rel(Data, path)
		if err != nil {
			panic(err)
		}
		app.Show(Text(name + ": " + read(path)))
	case "open":
		page, err := app.OpenPage("web/index.html", 10)
		if err != nil {
			panic(err)
		}
		app.Show(QRCode(page.Address))
	case "leave":
		os.Exit(0)
	}
}

func sent(event Event) {
	if event.File != nil {
		app.AnswerPage(event, read(event.File.Path))
	} else if data, ok := event.Data.(Map); ok {
		app.AnswerPage(event, Map{"doubled": data["number"].(float64) * 2})
	} else {
		app.RefusePage(event, "Not that")
	}
}

func main() {
	app.On("input", used)
	app.On("page-message", sent)
	app.Show(Text("ready"))
	app.Run()
}
