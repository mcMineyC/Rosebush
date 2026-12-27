package main

import (
	"errors"
	"log"
	"math"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

const (
	// Pictures that stay on the disk, for those who go back.
	keepPictures = 20
	tryAgain     = 30 * time.Second
	// Photos in a row that cannot be shown, before it says so.
	maxBroken = 20
)

var pictures = filepath.Join(Data, "pictures")

// Show brings one photo after the other to the screen while someone can see it.
type Show struct {
	lock sync.Mutex
	// Closed and replaced when something below changes.
	changed  chan struct{}
	client   *Client
	visible  bool
	playlist *Playlist
	steps    []int
	// The photos in the two layers of ui/frame.slint.
	layers    [2]string
	front     int
	due       time.Time
	problem   string
	fromAlbum bool
}

func newShow() *Show { return &Show{changed: make(chan struct{})} }

// change calls the function with the lock, and wakes whoever waits.
func (show *Show) change(function func()) {
	show.lock.Lock()
	defer show.lock.Unlock()
	function()
	close(show.changed)
	show.changed = make(chan struct{})
}

// wait returns when the condition is true or the time is over. Its caller holds the lock, which is free meanwhile.
func (show *Show) wait(limit time.Duration, condition func() bool) {
	over := time.NewTimer(limit)
	defer over.Stop()
	for !condition() {
		changed := show.changed
		show.lock.Unlock()
		late := false
		select {
		case <-changed:
		case <-over.C:
			late = true
		}
		show.lock.Lock()
		if late {
			return
		}
	}
}

// For the other goroutines

// use starts anew, with this client or with none.
func (show *Show) use(client *Client) {
	saved := settings.get()
	show.change(func() {
		show.client, show.playlist, show.fromAlbum = client, nil, saved.Album != ""
		if client != nil {
			show.playlist = newPlaylist(func() ([]string, error) { return client.pick(saved.Album, saved.Videos) })
		}
		show.steps, show.layers, show.due, show.problem = nil, [2]string{}, time.Time{}, ""
	})
}

func (show *Show) user() *Client {
	show.lock.Lock()
	defer show.lock.Unlock()
	return show.client
}

func (show *Show) isVisible() bool {
	show.lock.Lock()
	defer show.lock.Unlock()
	return show.visible
}

func (show *Show) look(visible bool) { show.change(func() { show.visible = visible }) }

func (show *Show) step(by int) {
	show.change(func() {
		// Someone who taps faster than photos arrive does not mean all of it.
		if len(show.steps) < 3 {
			show.steps = append(show.steps, by)
		}
	})
}

func (show *Show) delayChanged() {
	show.change(func() { show.due = time.Now().Add(settings.get().delay()) })
}

// In its own goroutine

func (show *Show) run() {
	for {
		show.lock.Lock()
		show.wait(math.MaxInt64, func() bool { return show.visible && show.playlist != nil })
		client, playlist := show.client, show.playlist
		show.lock.Unlock()
		err := show.turn(client, playlist)
		if err == nil {
			continue
		}
		if is(err, loggedOut) {
			log.Print(err)
			show.lock.Lock()
			current := show.playlist == playlist
			show.lock.Unlock()
			if current {
				forget("Immich has ended the session. Log in again.")
			}
			continue
		}
		message := err.Error()
		if failed := (Failed{}); !errors.As(err, &failed) {
			log.Print(err)
			message = "Something went wrong. Settings, Logs says more."
		}
		show.lock.Lock()
		if show.playlist == playlist {
			if message != show.problem {
				log.Print(message)
			}
			show.problem, show.steps = message, nil
			// The last photo is better than an error.
			if show.layers[show.front] == "" {
				setState(Map{"mode": "message", "message": message})
			}
			show.wait(tryAgain, func() bool { return show.playlist != playlist || len(show.steps) > 0 })
		}
		show.lock.Unlock()
	}
}

// turn shows the next photo when it is time.
func (show *Show) turn(client *Client, playlist *Playlist) error {
	show.lock.Lock()
	started := show.layers[show.front] != ""
	if started {
		// The hidden layer is free once the last transition is over.
		show.wait(1200*time.Millisecond, func() bool { return show.playlist != playlist || len(show.steps) > 0 })
		if show.playlist != playlist {
			show.lock.Unlock()
			return nil
		}
		if len(show.steps) == 0 {
			show.lock.Unlock()
			if _, _, err := show.prepare(client, playlist, 1); err != nil {
				return err
			}
			show.lock.Lock()
		}
	}
	for started && show.playlist == playlist && show.visible && len(show.steps) == 0 && time.Until(show.due) > 0 {
		due := show.due
		show.wait(time.Until(due), func() bool {
			return show.playlist != playlist || !show.visible || len(show.steps) > 0 || show.due != due
		})
	}
	if show.playlist != playlist || !show.visible {
		show.lock.Unlock()
		return nil
	}
	step := 1
	if len(show.steps) > 0 {
		step, show.steps = show.steps[0], show.steps[1:]
	}
	show.lock.Unlock()

	photo, waits, err := show.prepare(client, playlist, step)
	if err != nil {
		return err
	}
	if waits {
		// Time to read the picture, so that the transition does not stumble.
		time.Sleep(400 * time.Millisecond)
	}
	saved := settings.get()
	show.lock.Lock()
	defer show.lock.Unlock()
	if show.playlist != playlist {
		return nil
	}
	if photo != "" && photo != show.layers[show.front] {
		show.front = 1 - show.front
		setState(Map{"mode": "photos", "second-shown": show.front == 1, "direction": step, "transition": saved.Transition})
	}
	if photo != "" {
		playlist.move(step)
	}
	show.problem, show.due = "", time.Now().Add(saved.delay())
	return nil
}

// prepare puts the photo into the hidden layer. It returns the photo, and whether that was necessary.
func (show *Show) prepare(client *Client, playlist *Playlist, step int) (string, bool, error) {
	for range maxBroken {
		photo, err := playlist.peek(step)
		if err != nil {
			return "", false, err
		}
		show.lock.Lock()
		there, fromAlbum := slices.Contains(show.layers[:], photo), show.fromAlbum
		show.lock.Unlock()
		switch {
		case photo == "" && step < 0:
			return "", false, nil
		case photo == "" && fromAlbum:
			return "", false, fail("There are no photos in this album.")
		case photo == "":
			return "", false, fail("There are no photos yet.")
		case there:
			return photo, false, nil
		}
		path, err := fetch(client, photo)
		if is(err, missing) {
			log.Printf("Left out %s: %v", photo, err)
			playlist.drop(step)
			continue
		}
		if err != nil {
			return "", false, err
		}
		show.lock.Lock()
		defer show.lock.Unlock()
		if show.playlist == playlist {
			show.layers[1-show.front] = photo
			setState(Map{[]string{"second", "first"}[show.front]: path})
		}
		return photo, true, nil
	}
	return "", false, fail("Immich has no pictures that this display can read.")
}

// fetch returns the path of the picture. Every photo has a name of its own, as the display remembers pictures by name.
func fetch(client *Client, photo string) (string, error) {
	// It becomes the name of a file.
	if photo != filepath.Base(photo) || strings.HasPrefix(photo, ".") {
		return "", Failed{missing, "This is not the name of a photo"}
	}
	if err := os.MkdirAll(pictures, 0o700); err != nil {
		return "", err
	}
	entries, err := os.ReadDir(pictures)
	if err != nil {
		return "", err
	}
	var files []os.FileInfo
	for _, entry := range entries {
		about, err := entry.Info()
		if err != nil {
			return "", err
		}
		files = append(files, about)
	}
	slices.SortFunc(files, func(a, b os.FileInfo) int { return b.ModTime().Compare(a.ModTime()) })
	for place, file := range files {
		path := filepath.Join(pictures, file.Name())
		if place >= keepPictures {
			if err := os.Remove(path); err != nil {
				return "", err
			}
		} else if strings.TrimSuffix(file.Name(), filepath.Ext(file.Name())) == photo {
			now := time.Now()
			return path, os.Chtimes(path, now, now)
		}
	}
	contents, ending, err := client.picture(photo)
	if err != nil {
		return "", err
	}
	path := filepath.Join(pictures, photo+ending)
	return path, WriteFile(path, contents)
}
