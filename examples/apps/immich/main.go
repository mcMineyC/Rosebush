// Shows the photos of an Immich server. See docs/apps.md, immich.go for the server and phone.go for logging in with a phone.
package main

import (
	"fmt"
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
	settingsFile = "settings.json"
	// Albums that the list shows before someone asks for more.
	page        = 50
	leaveOut    = "Leave out"
	showPicture = "Show a still picture"
)

// In seconds.
var delays = []int{3, 5, 10, 15, 20, 30, 45, 60, 120, 300, 600, 900, 1800, 3600}
var transitions = []string{"Fade", "Slide", "Zoom", "Wipe", "None"}

// Takes the place of pictures that are deleted. Nobody sees it, but the display looks for all files again when it draws the view
// anew.
var noPicture string

var app *App
var show = newShow()
var login = &Login{}

// Saved is what stays after a restart.
type Saved struct {
	Server     string `json:"server"`
	Secret     string `json:"secret"`
	IsKey      bool   `json:"is-key"`
	Name       string `json:"name"`
	Album      string `json:"album"`
	AlbumName  string `json:"album-name"`
	Delay      int    `json:"delay"`
	Transition string `json:"transition"`
	Videos     bool   `json:"videos"`
}

func (saved Saved) delay() time.Duration { return time.Duration(saved.Delay) * time.Second }

type settingsStore struct {
	lock  sync.Mutex
	saved Saved
}

var settings = settingsStore{saved: Saved{Delay: 30, Transition: "Fade"}}

func (store *settingsStore) get() Saved {
	store.lock.Lock()
	defer store.lock.Unlock()
	return store.saved
}

func (store *settingsStore) change(function func(*Saved)) {
	store.lock.Lock()
	defer store.lock.Unlock()
	function(&store.saved)
	if err := Save(settingsFile, store.saved); err != nil {
		log.Printf("Could not save the settings: %v", err)
	}
}

func setState(values Map) { app.SetProperties("State", values) }

// Settings

// This guards the two below.
var albumsLock sync.Mutex

// All albums while someone chooses one, or else nil.
var albums []Album
var shown = page

func words(seconds int) string {
	number, unit := seconds, "second"
	if seconds >= 3600 {
		number, unit = seconds/3600, "hour"
	} else if seconds >= 60 {
		number, unit = seconds/60, "minute"
	}
	if number == 1 {
		return unit
	}
	return fmt.Sprintf("%d %ss", number, unit)
}

func chosen(item Node, is bool) Node {
	if is {
		return item.Color("secondary-container")
	}
	return item
}

func albumList(current string) Node {
	items := []Node{
		Row(IconButton("back", "mdi:arrow-left").Style("text"), Title("Show photos from"), Spacer()),
		chosen(ListItem("album:", "All photos", "").Icon("mdi:image-multiple-outline"), current == ""),
	}
	for _, album := range albums[:min(shown, len(albums))] {
		count := "1 photo or video"
		if album.Count != 1 {
			count = fmt.Sprintf("%d photos and videos", album.Count)
		}
		items = append(items, chosen(ListItem("album:"+album.ID, album.Name, count).Icon("mdi:image-album"), album.ID == current))
	}
	return Column(append(items, If(len(albums) > shown, Button("more", "Show more").Style("text")))...).Gap(8)
}

func nearestDelay(delay int) int {
	best := 0
	for place, other := range delays {
		if math.Abs(float64(other-delay)) < math.Abs(float64(delays[best]-delay)) {
			best = place
		}
	}
	return best
}

func showSettings() {
	albumsLock.Lock()
	defer albumsLock.Unlock()
	saved := settings.get()
	switch {
	case show.user() == nil:
		app.ShowView("settings", Column(Card(
			Title("Not logged in"), Text("Open the app to log in with a phone, or do it here."),
			Row(Button("log-in", "Log in on this device").Style("tonal"), Spacer()),
		)))
	case albums != nil:
		app.ShowView("settings", albumList(saved.Album))
	default:
		from, videos := "All photos", leaveOut
		if saved.Album != "" {
			from = saved.AlbumName
		}
		if saved.Videos {
			videos = showPicture
		}
		app.ShowView("settings", Column(
			Card(Row(Column(Title(saved.Name), Label(saved.Server)).Gap(4), Button("log-out", "Log out").Style("outlined"))),
			ListItem("choose", "Show photos from", from).Icon("mdi:image-album"),
			Card(Text("A new photo every "+words(saved.Delay)), Slider("delay", float64(nearestDelay(saved.Delay))).Range(0, float64(len(delays)-1))),
			Card(Text("Transition"), Choice("transition", transitions, saved.Transition)),
			Card(Text("Videos"), Choice("videos", []string{leaveOut, showPicture}, videos)),
		))
	}
}

func setAlbums(found []Album) {
	albumsLock.Lock()
	defer albumsLock.Unlock()
	albums, shown = found, page
}

// Using it

func opened(event Event) {
	if event.View == "main" {
		show.look(true)
		if show.user() == nil {
			login.show("")
		}
	}
}

func closed(event Event) {
	switch event.View {
	case "main":
		show.look(false)
	case "settings":
		setAlbums(nil)
		showSettings()
	}
}

func used(event Event) {
	switch event.ID {
	case "State.step":
		if values := event.List(); len(values) > 0 {
			by := -1
			if value, _ := values[0].(float64); value > 0 {
				by = 1
			}
			show.step(by)
		}
		return
	case "State.log-in-here", "log-in":
		go login.ask()
		return
	}
	client := show.user()
	if client == nil {
		return
	}
	if album, ok := strings.CutPrefix(event.ID, "album:"); ok {
		choose(client, album)
	}
	switch event.ID {
	case "log-out":
		button, err := app.Dialog("Log out of Immich?", settings.get().Server, "Log out", "Cancel")
		if err == nil && button == "Log out" && show.user() == client {
			go endSession(client)
			settings.change(func(saved *Saved) { saved.Album, saved.AlbumName = "", "" })
			forget("")
		}
		return
	case "choose":
		app.ShowView("settings", Column(Busy()))
		found, err := client.albums()
		if err != nil {
			showSettings()
			if _, err := app.Dialog("No albums", err.Error()); err != nil {
				log.Print(err)
			}
			return
		}
		setAlbums(append([]Album{}, found...))
	case "back":
		setAlbums(nil)
	case "more":
		albumsLock.Lock()
		shown += page
		albumsLock.Unlock()
	case "delay":
		place := min(max(int(math.Round(event.Number())), 0), len(delays)-1)
		settings.change(func(saved *Saved) { saved.Delay = delays[place] })
		show.delayChanged()
	case "transition":
		settings.change(func(saved *Saved) { saved.Transition = event.String() })
	case "videos":
		if videos := event.String() == showPicture; videos != settings.get().Videos {
			settings.change(func(saved *Saved) { saved.Videos = videos })
			show.use(client)
		}
	}
	showSettings()
}

func choose(client *Client, album string) {
	albumsLock.Lock()
	place := slices.IndexFunc(albums, func(known Album) bool { return known.ID == album })
	name := ""
	if place >= 0 {
		name = albums[place].Name
	}
	albumsLock.Unlock()
	setAlbums(nil)
	if album != settings.get().Album {
		settings.change(func(saved *Saved) { saved.Album, saved.AlbumName = album, name })
		show.use(client)
	}
}

func main() {
	path, err := filepath.Abs("icon.png")
	if err != nil {
		log.Fatal(err)
	}
	noPicture = path
	app = Connect()
	if err := Load(settingsFile, &settings.saved); err != nil {
		log.Printf("Could not read the settings: %v", err)
	}
	// From a program that was stopped while it showed a code.
	entries, err := os.ReadDir(Data)
	if err != nil {
		log.Fatal(err)
	}
	for _, entry := range entries {
		if strings.HasPrefix(entry.Name(), "code-") {
			if err := os.Remove(filepath.Join(Data, entry.Name())); err != nil {
				log.Print(err)
			}
		}
	}
	setState(Map{"code": noPicture, "first": noPicture, "second": noPicture})
	if saved := settings.get(); saved.Secret != "" {
		setState(Map{"mode": "message", "message": "Loading photos…"})
		show.use(&Client{server: saved.Server, secret: saved.Secret, isKey: saved.IsKey})
	}
	app.On("opened", opened)
	app.On("closed", closed)
	app.On("input", used)
	go show.run()
	showSettings()
	app.Run()
}
