package main

import (
	"bytes"
	"crypto/rand"
	"errors"
	"image/png"
	"log"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"rsc.io/qr"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

// How long a phone can still log in after someone looked at the code.
const openFor = 10 * time.Minute

// Login has the code on the screen, and the questions for those without a phone.
type Login struct {
	lock    sync.Mutex
	door    *Door
	code    string
	closing *time.Timer
	// Held while the questions are on the screen.
	asking sync.Mutex
}

// show shows the code, a new one if need be. It works a while longer than someone sees it.
func (login *Login) show(message string) {
	login.lock.Lock()
	defer login.lock.Unlock()
	login.showLocked(message)
}

func (login *Login) showLocked(message string) {
	address := ownAddress()
	if login.door != nil && (address == "" || !strings.HasPrefix(login.door.site, "http://"+address+":")) {
		login.closeLocked()
	}
	if address != "" && login.door == nil {
		if err := login.openLocked(address); err != nil {
			log.Printf("Phones cannot log in: %v", err)
		}
	}
	if login.closing != nil {
		login.closing.Stop()
	}
	login.closing = time.AfterFunc(openFor, login.expired)
	state := Map{"mode": "login", "message": message, "site": ""}
	if login.door != nil {
		state["site"], state["code"] = login.door.site, login.code
	}
	setState(state)
}

func (login *Login) openLocked(address string) error {
	door, err := newDoor(address, login.entered)
	if err != nil {
		return err
	}
	path := filepath.Join(Data, "code-"+rand.Text()+".png")
	picture, err := codePicture(door.link)
	if err == nil {
		err = WriteFile(path, picture)
	}
	if err != nil {
		go door.close()
		return err
	}
	login.door, login.code = door, path
	return nil
}

// codePicture is a PNG file with one pixel for each square. The display makes them bigger.
func codePicture(text string) ([]byte, error) {
	code, err := qr.Encode(text, qr.L)
	if err != nil {
		return nil, err
	}
	code.Scale = 1
	var file bytes.Buffer
	err = png.Encode(&file, code.Image())
	return file.Bytes(), err
}

func (login *Login) expired() {
	login.lock.Lock()
	defer login.lock.Unlock()
	login.closeLocked()
	if show.user() == nil && show.isVisible() {
		login.showLocked("")
	}
}

func (login *Login) closeLocked() {
	if login.door == nil {
		return
	}
	go login.door.close()
	setState(Map{"code": noPicture})
	if err := os.Remove(login.code); err != nil {
		log.Print(err)
	}
	login.door = nil
}

// entered gets what comes from a phone. It returns an error for it, or "".
func (login *Login) entered(door *Door, entered Entered) string {
	err := login.try(door, entered)
	if err == nil {
		return ""
	}
	if failed := (Failed{}); errors.As(err, &failed) {
		return failed.message
	}
	log.Print(err)
	return "Something went wrong. Settings, Logs says more."
}

// try is without a door for what comes from this screen.
func (login *Login) try(door *Door, entered Entered) error {
	client, name, err := logIn(entered)
	if err != nil {
		return err
	}
	login.lock.Lock()
	defer login.lock.Unlock()
	if show.user() != nil {
		go endSession(client)
		return nil
	}
	if door != nil && door != login.door {
		go endSession(client)
		return fail("Scan the code on the screen again.")
	}
	settings.change(func(saved *Saved) {
		if saved.Server != client.server {
			saved.Album, saved.AlbumName = "", ""
		}
		saved.Server, saved.Secret, saved.IsKey, saved.Name = client.server, client.secret, client.isKey, name
	})
	login.closeLocked()
	setState(Map{"mode": "message", "message": "Loading photos…"})
	show.use(client)
	showSettings()
	return nil
}

// ask asks on this screen.
func (login *Login) ask() {
	if !login.asking.TryLock() {
		return
	}
	defer login.asking.Unlock()
	if err := login.askAll(); err != nil && !errors.Is(err, ErrClosed) {
		log.Printf("No question on the screen: %v", err)
	}
}

func (login *Login) askAll() error {
	entered := Entered{Server: settings.get().Server}
	input := func(value *string, question Question) error {
		question.Title, question.Value = "Log in to Immich", *value
		text, err := app.Input(question)
		if err == nil && text == "" {
			err = ErrClosed
		}
		*value = text
		return err
	}
	for show.user() == nil {
		if err := input(&entered.Server, Question{Label: "Server address", Text: "Such as photos.example.com or 192.168.1.5:2283", Button: "Next"}); err != nil {
			return err
		}
		if err := input(&entered.Email, Question{Label: "Email", Text: entered.Server, Button: "Next"}); err != nil {
			return err
		}
		entered.Password = ""
		if err := input(&entered.Password, Question{Label: "Password", Password: true, Text: entered.Email, Button: "Log in"}); err != nil {
			return err
		}
		if problem := login.entered(nil, entered); problem != "" {
			if button, err := app.Dialog("Could not log in", problem, "Try again", "Cancel"); err != nil || button != "Try again" {
				return err
			}
		}
	}
	return nil
}

func endSession(client *Client) {
	if err := client.logOut(); err != nil {
		log.Printf("The session could not be ended: %v", err)
	}
}

// forget logs out on this side.
func forget(message string) {
	show.use(nil)
	settings.change(func(saved *Saved) { saved.Secret, saved.IsKey, saved.Name = "", false, "" })
	setState(Map{"first": noPicture, "second": noPicture})
	if err := os.RemoveAll(pictures); err != nil {
		log.Print(err)
	}
	login.show(message)
	showSettings()
}
