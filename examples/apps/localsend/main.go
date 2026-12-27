// Receives files and messages from LocalSend. See docs/apps.md, and localsend.go for the protocol.
package main

import (
	"cmp"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log"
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
	name         = "LocalSend"
	// How many files the list shows before someone asks for more.
	page = 50
)

// In the folder that all apps share, so that they can use what arrives. Rosebush finds a file there as LocalSend/file.
var files = filepath.Join(Files, name)

type kind struct {
	name, icon string
	ends       []string
}

var kinds = []kind{
	{"picture", "mdi:image-outline", []string{".png", ".jpg", ".jpeg", ".webp"}},
	{"sound", "mdi:music-note", []string{".mp3", ".wav", ".flac", ".ogg", ".m4a"}},
	{"text", "mdi:file-document-outline", []string{".txt", ".md", ".log", ".csv", ".json"}},
	{"video", "mdi:video-outline", []string{".mp4", ".mov", ".mkv", ".webm"}},
	{"archive", "mdi:folder-zip-outline", []string{".zip", ".gz", ".7z", ".tar"}},
}

var app *App
var receiver *Receiver

// Files arrive in goroutines of their own. This guards all that follows.
var lock sync.Mutex
var settings = struct {
	Name   string `json:"name"`
	Accept bool   `json:"accept"`
}{Name: "Rosebush"}

// The name of the file that is open.
var opened string
var shown = page
var drawn time.Time

func path(name string) string { return filepath.Join(files, name) }

func kindOf(name string) kind {
	end := strings.ToLower(filepath.Ext(name))
	for _, kind := range kinds {
		if slices.Contains(kind.ends, end) {
			return kind
		}
	}
	return kind{icon: "mdi:file-outline"}
}

// received are all files, the latest first.
func received() []fs.FileInfo {
	entries, err := os.ReadDir(files)
	if err != nil {
		log.Print(err)
	}
	var found []fs.FileInfo
	for _, entry := range entries {
		if strings.HasPrefix(entry.Name(), ".") {
			continue
		}
		// It may be gone by now.
		if about, err := entry.Info(); err == nil {
			found = append(found, about)
		}
	}
	slices.SortFunc(found, func(a, b fs.FileInfo) int {
		return cmp.Or(b.ModTime().Compare(a.ModTime()), strings.Compare(b.Name(), a.Name()))
	})
	return found
}

func size(bytes int64) string {
	number := float64(bytes)
	for _, unit := range []string{"bytes", "kB", "MB"} {
		if number < 1000 {
			return fmt.Sprintf("%.0f %s", number, unit)
		}
		number /= 1000
	}
	return fmt.Sprintf("%.1f GB", number)
}

func moment(then time.Time) string {
	if then.Format(time.DateOnly) == time.Now().Format(time.DateOnly) {
		return app.Clock(then.Hour(), then.Minute())
	}
	return then.Format("2 Jan 2006")
}

func count(number int) string {
	if number == 1 {
		return "1 file"
	}
	return fmt.Sprintf("%d files", number)
}

// Views

func transfer(offer *Summary) Node {
	bar := Busy()
	if offer.Size > 0 {
		bar = Progress(100 * float64(offer.Received) / float64(offer.Size))
	}
	return Card(
		Row(Title("Receiving from "+offer.Sender), Spacer(), Button("cancel", "Cancel").Style("outlined")),
		Text(fmt.Sprintf("%d of %s, %s of %s", len(offer.Done), count(len(offer.Names)), size(offer.Received), size(offer.Size))),
		bar,
	).Color("primary-container")
}

func beginning(name string) string {
	file, err := os.Open(path(name))
	if err != nil {
		return err.Error()
	}
	defer file.Close()
	// Enough for 5000 letters.
	contents, err := io.ReadAll(io.LimitReader(file, 20000))
	if err != nil {
		return err.Error()
	}
	return shortened(string(contents), 5000)
}

func shortened(text string, limit int) string {
	letters := []rune(text)
	if len(letters) <= limit {
		return string(letters)
	}
	return string(letters[:limit]) + "…"
}

func openFile(about fs.FileInfo) Node {
	kind := kindOf(about.Name())
	var content Node
	switch kind.name {
	case "picture":
		content = Image(name + "/" + about.Name()).Grow()
	case "text":
		content = Card(Text(beginning(about.Name())))
	default:
		content = Column(Spacer(), Icon(kind.icon).Width(64), Text(size(about.Size())), Spacer()).Align("center").Grow()
	}
	return Column(
		Row(
			IconButton("back", "mdi:arrow-left").Style("text"),
			Title(about.Name()),
			Spacer(),
			If(kind.name == "sound", IconButton("play", "mdi:play").Style("filled")),
			IconButton("delete", "mdi:delete-outline"),
		),
		content,
	)
}

func fileList(all []fs.FileInfo) Node {
	var items []Node
	for _, about := range all[:min(shown, len(all))] {
		detail := size(about.Size()) + ", " + moment(about.ModTime())
		items = append(items, ListItem("open:"+about.Name(), about.Name(), detail).Icon(kindOf(about.Name()).icon))
	}
	return Column(append(items, If(len(all) > shown, Button("more", "Show more").Style("text")))...).Gap(8)
}

// show brings all views up to date. Its caller holds the lock.
func show() {
	drawn = time.Now()
	all := received()
	place := slices.IndexFunc(all, func(about fs.FileInfo) bool { return about.Name() == opened })
	if place < 0 {
		opened = ""
	}
	var main Node
	switch {
	case opened != "":
		main = openFile(all[place])
	case len(all) > 0:
		main = fileList(all)
	default:
		main = Column(
			Spacer(), Icon("mdi:inbox-arrow-down").Width(64), Text("Ready to receive").Style("headline"),
			Text(fmt.Sprintf(`Open LocalSend on a device in the same network, and choose "%s".`, settings.Name)), Spacer(),
		).Align("center")
	}
	if offer := receiver.Transfer(); offer != nil {
		main = Column(transfer(offer), If(len(all) > 0, main.Grow()))
	}
	app.Show(main)
	var total int64
	for _, about := range all {
		total += about.Size()
	}
	space, err := free(files)
	if err != nil {
		log.Print(err)
	}
	app.ShowView("settings", Column(
		Card(Text("Name for other devices"), TextField("name", "Name", settings.Name)),
		Card(Switch("accept", "Accept files without asking", settings.Accept).Detail("Then anyone in this network can put files on this device.")),
		Card(Row(
			Column(Text(count(len(all))+", "+size(total)), Label(size(space)+" free. They stay when you uninstall the app.")).Gap(4),
			Button("delete-all", "Delete all").Style("outlined").Disabled(len(all) == 0),
		)),
		Label(fmt.Sprintf("Port %d, encrypted", receiver.port)),
	))
}

func refresh() {
	lock.Lock()
	defer lock.Unlock()
	show()
}

// What LocalSend calls

// dialog returns the button, or "" if someone closed it or another dialog took its place.
func dialog(title, message string, buttons ...string) string {
	button, err := app.Dialog(title, message, buttons...)
	if err != nil {
		log.Printf("No question on the screen: %v", err)
	}
	return button
}

type screen struct{}

func (screen) Ask(offer Summary, answer func(bool)) {
	lock.Lock()
	accept := settings.Accept
	lock.Unlock()
	if accept {
		answer(true)
		return
	}
	listed := strings.Join(offer.Names[:min(3, len(offer.Names))], ", ")
	if more := len(offer.Names) - 3; more > 0 {
		listed += fmt.Sprintf(" and %d more", more)
	}
	go func() {
		title := fmt.Sprintf("%s from %s?", count(len(offer.Names)), offer.Sender)
		answer(dialog(title, fmt.Sprintf("%s\n%s, from %s", listed, size(offer.Size), offer.IP), "Accept", "Decline") == "Accept")
	}()
}

func (screen) Withdraw(offer Summary, reason string) {
	// Takes the place of the question.
	go dialog(count(len(offer.Names))+" from "+offer.Sender, reason+".")
}

func (screen) Message(sender, message string) {
	lock.Lock()
	file := FreeName(files, strings.ReplaceAll("Message from "+sender+".txt", "/", "-"))
	if err := os.WriteFile(path(file), []byte(message), 0o644); err != nil {
		log.Printf("Could not keep a message: %v", err)
	} else {
		opened = file
	}
	show()
	lock.Unlock()
	go dialog("Message from "+sender, shortened(message, 400))
}

func (screen) Progress() {
	lock.Lock()
	defer lock.Unlock()
	if time.Since(drawn) > 500*time.Millisecond {
		show()
	}
}

func (screen) Finish(offer Summary, reason string) {
	lock.Lock()
	if len(offer.Names) == 1 && len(offer.Done) == 1 {
		opened = offer.Done[0]
	}
	show()
	lock.Unlock()
	what := count(len(offer.Done))
	if len(offer.Done) == 1 {
		what = offer.Done[0]
	}
	switch {
	case reason != "" && len(offer.Done) > 0:
		what = fmt.Sprintf("%s. %s arrived.", reason, what)
	case reason != "":
		what = reason + "."
	}
	app.Notify(what, "From "+offer.Sender, "received")
}

// Using it

func used(event Event) {
	lock.Lock()
	open := opened
	lock.Unlock()
	switch event.ID {
	case "cancel":
		receiver.Stop()
	case "play":
		if open != "" {
			if err := app.Play(Track{Source: name + "/" + open, Title: open}); err != nil {
				log.Printf("Could not play it: %v", err)
			}
		}
	case "delete":
		if open != "" && dialog("Delete this file?", open, "Delete", "Keep") == "Delete" {
			remove(open)
		}
	case "delete-all":
		// Not those that arrive while someone thinks.
		all := received()
		if dialog("Delete "+count(len(all))+"?", "They cannot be brought back.", "Delete", "Keep") == "Delete" {
			for _, about := range all {
				remove(about.Name())
			}
		}
	}
	lock.Lock()
	defer lock.Unlock()
	change(event)
	show()
}

func change(event Event) {
	if name, ok := strings.CutPrefix(event.ID, "open:"); ok {
		opened = name
		return
	}
	switch event.ID {
	case "back":
		opened = ""
		return
	case "more":
		shown += page
		return
	case "name":
		settings.Name = cmp.Or(strings.TrimSpace(event.String()), "Rosebush")
		receiver.Rename(settings.Name)
	case "accept":
		if value, ok := event.Bool(); ok {
			settings.Accept = value
		}
	default:
		return
	}
	if err := Save(settingsFile, settings); err != nil {
		log.Printf("Could not save the settings: %v", err)
	}
}

func remove(name string) {
	if err := os.Remove(path(name)); err != nil && !errors.Is(err, fs.ErrNotExist) {
		log.Print(err)
	}
}

// bringOver is for version 1.0, which kept the files in the app's own folder.
func bringOver() error {
	old := filepath.Join(Data, "received")
	entries, err := os.ReadDir(old)
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err == nil {
		err = os.MkdirAll(files, 0o755)
	}
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if !strings.HasPrefix(entry.Name(), ".") {
			if err := Move(filepath.Join(old, entry.Name()), path(FreeName(files, entry.Name()))); err != nil {
				return err
			}
		}
	}
	return os.RemoveAll(old)
}

func main() {
	app = Connect()
	if err := Load(settingsFile, &settings); err != nil {
		log.Printf("Could not read the settings: %v", err)
	}
	if err := bringOver(); err != nil {
		log.Fatal(err)
	}
	made, listener, err := newReceiver(Data, files, settings.Name, screen{})
	if err != nil {
		log.Fatal(err)
	}
	receiver = made
	app.On("format", func(Event) { refresh() })
	app.On("input", used)
	refresh()
	receiver.Start(listener)
	app.Run()
}
