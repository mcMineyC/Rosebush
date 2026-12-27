// Shows the cameras of a Frigate server and its events. See docs/apps.md, and frigate.go for the requests.
package main

import (
	"context"
	"errors"
	"fmt"
	"log"
	"math"
	"net/url"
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
	page         = 30
	// How many events the list can show. A view has room for 600 parts.
	most = 120
	// Between the pictures of all cameras, of one camera, and between looks for new events.
	allEvery, oneEvery, eventsEvery = time.Second, 200 * time.Millisecond, 30 * time.Second
	// After so long, a picture is no longer live.
	stale = 10 * time.Second
	// Frigate's sessions end after a day unless someone uses them, so the app does even when nobody looks.
	renewEvery = time.Hour
)

var tabs = []string{"Cameras", "Events"}

// Motion is not an event for Frigate.
var kinds = []string{"Motion", "Alerts", "Detections"}
var severities = map[string]string{"Alerts": "alert", "Detections": "detection"}

var app *App
var relay *Relay

// Someone did something that the worker should see at once.
var wake = make(chan struct{}, 1)

// Pictures arrive in goroutines of their own. This guards all that follows, and nothing waits for the network while it has it.
var lock sync.Mutex

var server *Frigate
var user string

// Nil before the server has told them.
var cameras []Camera

// What is wrong, in words.
var trouble string
var isSignedOut bool
var tab, kind = "Cameras", "Motion"

// The camera that fills the page.
var opened string
var shown = page

// When the latest picture of each camera arrived.
var frames = map[string]time.Time{}

// The cameras whose video did not play. They show single pictures instead.
var withoutVideo = map[string]bool{}

// Nil before the server has told them.
var events []Moment
var more bool

// The files with the pictures of events, or "" for those without one. The names are used again, because the display remembers
// every name that it has seen.
var thumbs = map[string]string{}

type savedSettings struct {
	Address string            `json:"address,omitempty"`
	Pin     string            `json:"pin"`
	Cookies map[string]string `json:"cookies"`
	User    string            `json:"user"`
}

// save expects its caller to hold the lock.
func save() {
	settings := savedSettings{}
	if server != nil {
		settings = savedSettings{server.address, server.pin, server.session(), user}
	}
	if err := Save(settingsFile, settings); err != nil {
		log.Printf("Could not save the settings: %v", err)
	}
}

func renewed(whose *Frigate) {
	lock.Lock()
	defer lock.Unlock()
	// Not while someone is still signing in.
	if whose == server {
		save()
	}
}

func liveFile(camera string) string { return "live/" + url.PathEscape(camera) + ".jpg" }

// Views. These expect their caller to hold the lock, except show and showSettings.

func title(camera string) string {
	for _, known := range cameras {
		if known.id == camera {
			return known.title
		}
	}
	return camera
}

func message(symbol, headline, detail string, action Node) Node {
	return Column(Spacer(), Icon(symbol).Width(64), Text(headline).Style("headline"), If(detail != "", Text(detail)), action, Spacer()).Align("center").Grow()
}

func waiting() Node {
	return Column(Spacer(), Busy().Style("circle"), Spacer()).Align("center").Grow()
}

func isLive(camera string) bool {
	arrived, ok := frames[camera]
	return ok && time.Since(arrived) < stale
}

func cameraTile(camera Camera, height float64) Node {
	picture := Card(Spacer(), Icon("mdi:cctv").Width(48), Spacer()).Align("center")
	if isLive(camera.id) {
		picture = Image(liveFile(camera.id)).Style("cover")
	}
	return Column(picture.ID("open:"+camera.id).Height(height), Label(camera.title)).Gap(4)
}

func allCameras() Node {
	if len(cameras) == 0 {
		return message("mdi:cctv-off", "No cameras", "Frigate has none that you may see.", nil)
	}
	columns := min(len(cameras), 3)
	width := 872.
	if size, ok := app.Opened("main"); ok {
		width = size.Width
	}
	// One camera would be higher than the page.
	height := min((width-12*float64(columns-1))/float64(columns)*9/16, 340)
	var tiles []Node
	for _, camera := range cameras {
		tiles = append(tiles, cameraTile(camera, height))
	}
	return Grid(columns, tiles...)
}

func hasVideo(camera string) bool { return server.streamOf(camera) != "" && !withoutVideo[camera] }

func oneCamera() Node {
	main := waiting()
	if hasVideo(opened) {
		// The sound would stop the music, so it waits until someone wants it.
		main = Video("live", relay.address(opened), "sound", "full-screen").With("live", true).With("muted", true).Grow()
	} else if isLive(opened) {
		main = Image(liveFile(opened)).Grow()
	}
	return Column(Row(IconButton("back", "mdi:arrow-left").Style("text"), Title(title(opened)), Spacer()), main)
}

func timeOf(seconds float64) time.Time { return time.UnixMilli(int64(seconds * 1000)) }

func day(then time.Time) string {
	const date = "2006-01-02"
	now := time.Now()
	switch then.Format(date) {
	case now.Format(date):
		return "Today"
	case now.AddDate(0, 0, -1).Format(date):
		return "Yesterday"
	}
	return then.Format("Monday, 2 January")
}

func lasted(event Moment) string {
	if event.end == nil {
		return "still going on"
	}
	seconds := max(1, math.Round(*event.end-event.start))
	if seconds < 60 {
		return fmt.Sprintf("%.0f s", seconds)
	}
	return fmt.Sprintf("%.0f min", math.Round(seconds/60))
}

func eventRow(event Moment) Node {
	picture := Card(Icon("mdi:motion-sensor")).Align("center")
	if thumb := thumbs[event.id]; thumb != "" {
		picture = Image(thumb).Style("cover")
	}
	then := timeOf(event.start)
	detail := app.Clock(then.Hour(), then.Minute()) + ", " + lasted(event)
	if event.what != "" {
		detail = event.what + ", " + detail
	}
	return Row(picture.Width(128).Height(72), ListItem("", title(event.camera), detail))
}

func eventList() Node {
	if events == nil {
		return waiting()
	}
	if len(events) == 0 {
		detail := ""
		if kind == "Motion" {
			detail = "Nothing moved in the last 24 hours."
		}
		return message("mdi:motion-sensor-off", "No "+strings.ToLower(kind), detail, nil)
	}
	var items []Node
	last := ""
	for _, event := range events {
		if day := day(timeOf(event.start)); day != last {
			last = day
			items = append(items, Title(day))
		}
		items = append(items, eventRow(event))
	}
	return Column(append(items, If(more && shown < most, Button("more", "Show more").Style("text")))...).Gap(8)
}

func content() Node {
	switch {
	case server == nil:
		return message("mdi:cctv", "No server yet", "Connect to your Frigate server to see its cameras.", Button("connect", "Connect"))
	case isSignedOut:
		return message("mdi:account-lock-outline", "Signed out", "Frigate wants you to sign in again.", Button("sign-in", "Sign in"))
	case cameras == nil && trouble != "":
		return message("mdi:lan-disconnect", "No connection", trouble, Button("connect", "Change the server").Style("tonal"))
	case cameras == nil:
		return waiting()
	}
	var main Node
	switch {
	case opened != "":
		main = oneCamera()
	case tab == "Cameras":
		main = Column(Row(Choice("tab", tabs, tab), Spacer()), allCameras())
	default:
		main = Column(Row(Choice("tab", tabs, tab), Spacer(), Choice("kind", kinds, kind)), eventList())
	}
	if trouble != "" {
		return Column(Card(Text(trouble)).Color("error-container"), main.Grow())
	}
	return main
}

func show() {
	lock.Lock()
	defer lock.Unlock()
	app.Show(content())
}

func showSettings() {
	lock.Lock()
	defer lock.Unlock()
	about, buttons := Text("No server"), []Node{Button("connect", "Connect")}
	if server != nil {
		who := "Open to everyone"
		if user != "" {
			who = "Signed in as " + user
		}
		about = Column(Text(server.address), Label(who)).Gap(4)
		buttons = []Node{Button("connect", "Change").Style("tonal"), Button("disconnect", "Disconnect").Style("outlined")}
	}
	app.ShowView("settings", Column(Card(Row(append([]Node{about}, buttons...)...))))
}

// Connecting. These wait for answers on the screen, without the lock.

func ask(headline, text string, buttons ...string) string {
	answer, err := app.Dialog(headline, text, buttons...)
	if err != nil {
		log.Printf("No question on the screen: %v", err)
	}
	return answer
}

// approve asks whether to trust the certificate. It returns the server with it, or nil.
func approve(candidate *Frigate, problem Untrusted) *Frigate {
	fingerprint := strings.ToUpper(problem.fingerprint)
	// Four lines that can be compared.
	var lines strings.Builder
	for at := 0; at < len(fingerprint); at += 4 {
		separator := " "
		if at%16 == 0 {
			separator = "\n"
		}
		lines.WriteString(separator + fingerprint[at:at+4])
	}
	headline, detail := "Trust this server?", "Its certificate is its own, which is usual for Frigate. This is the fingerprint (SHA-256):"
	if candidate.pin != "" {
		headline, detail = "The certificate has changed", "Go on only if you know why. Someone could pretend to be the server."
	}
	if ask(headline, detail+lines.String(), "Trust", "Cancel") != "Trust" {
		return nil
	}
	return newFrigate(candidate.address, problem.fingerprint, candidate.session(), renewed)
}

// enter returns whether there is a session now, or someone wants to try again.
func enter(candidate *Frigate, name *string) bool {
	typed, err := app.Input(Question{Title: "Sign in to Frigate", Label: "User name", Value: *name, Button: "Next"})
	if err != nil || typed == "" {
		return false
	}
	*name = typed
	password, err := app.Input(Question{Title: "Sign in to Frigate", Label: "Password", Password: true, Button: "Sign in"})
	if err != nil || password == "" {
		return false
	}
	err = candidate.login(typed, password)
	if err == nil {
		// An answer without a session would ask for the password for ever.
		_, err = candidate.profile()
	}
	return err == nil || ask("Could not sign in", err.Error(), "Try again", "Cancel") == "Try again"
}

// signIn asks whatever is needed to get into the server, and then uses it.
func signIn(candidate *Frigate) {
	lock.Lock()
	name := user
	lock.Unlock()
	for {
		profile, err := candidate.profile()
		var found []Camera
		if err == nil {
			found, err = candidate.cameras()
		}
		var untrusted Untrusted
		switch {
		case err == nil:
			lock.Lock()
			defer lock.Unlock()
			server, cameras, user = candidate, found, profile.Username
			if user == "anonymous" {
				user = ""
			}
			trouble, isSignedOut, opened, events, shown = "", false, "", nil, page
			clear(thumbs)
			clear(frames)
			save()
			return
		case errors.As(err, &untrusted):
			if candidate = approve(candidate, untrusted); candidate == nil {
				return
			}
		case errors.Is(err, errSignIn):
			if !enter(candidate, &name) {
				return
			}
		default:
			ask("Could not connect", err.Error())
			return
		}
	}
}

func current() *Frigate {
	lock.Lock()
	defer lock.Unlock()
	return server
}

func connect() {
	server, value := current(), "https://"
	if server != nil {
		value = server.address
	}
	typed, err := app.Input(Question{Title: "Connect to Frigate", Label: "Address", Value: value, Text: "Such as https://192.168.1.10:8971", Button: "Next"})
	if err != nil {
		return
	}
	address, err := serverAddress(typed)
	if err != nil {
		ask("Could not connect", err.Error())
		return
	}
	// The same server keeps its session and its certificate.
	if server != nil && server.address == address {
		signIn(newFrigate(address, server.pin, server.session(), renewed))
	} else {
		signIn(newFrigate(address, "", nil, renewed))
	}
}

func disconnect() {
	if ask("Disconnect from Frigate?", "You have to sign in again afterwards.", "Disconnect", "Cancel") != "Disconnect" {
		return
	}
	lock.Lock()
	defer lock.Unlock()
	server, user, cameras, trouble, isSignedOut, opened, events = nil, "", nil, "", false, "", nil
	clear(frames)
	save()
}

// The worker

// each calls the function for all of them, four at a time, and returns their errors.
func each[T any](items []T, function func(int, T) error) []error {
	errs := make([]error, len(items))
	free := make(chan struct{}, 4)
	var all sync.WaitGroup
	for place, item := range items {
		free <- struct{}{}
		all.Go(func() {
			errs[place] = function(place, item)
			<-free
		})
	}
	all.Wait()
	return errs
}

func fetchFrames(source *Frigate, wanted []string, height int) error {
	errs := each(wanted, func(_ int, camera string) error {
		picture, err := source.latest(camera, height)
		if err == nil {
			err = WriteFile(filepath.Join(Data, liveFile(camera)), picture)
		}
		if err != nil {
			return err
		}
		lock.Lock()
		defer lock.Unlock()
		if source == server {
			frames[camera] = time.Now()
		}
		return nil
	})
	var untrusted Untrusted
	for _, err := range errs {
		if errors.Is(err, errSignIn) || errors.As(err, &untrusted) {
			return err
		}
	}
	// One camera that is off is no problem of the server.
	if len(errs) == 0 || slices.Contains(errs, nil) {
		return nil
	}
	return errs[len(errs)-1]
}

func fetchThumbs(source *Frigate, wanted []Moment) error {
	lock.Lock()
	kept := map[string]string{}
	var missing []Moment
	for _, event := range wanted {
		if name, ok := thumbs[event.id]; ok {
			kept[event.id] = name
		} else {
			missing = append(missing, event)
		}
	}
	thumbs = kept
	var free []string
	for number := range most {
		name := fmt.Sprintf("thumbs/%d", number)
		used := false
		for _, other := range thumbs {
			used = used || other == name
		}
		if !used {
			free = append(free, name)
		}
	}
	lock.Unlock()
	// A few at a time, so that they appear one after another and someone can leave.
	for some := range slices.Chunk(missing, 4) {
		if len(wake) > 0 {
			return nil
		}
		pictures := make([][]byte, len(some))
		errs := each(some, func(place int, event Moment) (err error) {
			pictures[place], err = source.picture(event)
			return
		})
		if err := errors.Join(errs...); err != nil {
			return errs[slices.IndexFunc(errs, func(err error) bool { return err != nil })]
		}
		for place, event := range some {
			name := ""
			if pictures[place] != nil && len(free) > 0 {
				name, free = free[0], free[1:]
				if err := WriteFile(filepath.Join(Data, name), pictures[place]); err != nil {
					return err
				}
			} else if event.end == nil || time.Since(timeOf(*event.end)) <= 5*time.Minute {
				// The recording of something recent may still come.
				continue
			}
			lock.Lock()
			if source == server {
				thumbs[event.id] = name
			}
			lock.Unlock()
		}
		show()
	}
	return nil
}

func fetchEvents(source *Frigate, known []Camera, of string, count int) error {
	var found []Moment
	var err error
	if of == "Motion" {
		now := float64(time.Now().UnixMilli()) / 1000
		found, err = source.motion(known, now-86400, now)
	} else {
		found, err = source.reviews(severities[of], count+1)
	}
	if err != nil {
		return err
	}
	lock.Lock()
	if source != server || of != kind || count != shown {
		lock.Unlock()
		return nil
	}
	events, more = found[:min(count, len(found))], len(found) > count
	wanted := events
	lock.Unlock()
	show()
	return fetchThumbs(source, wanted)
}

func fetchCameras(source *Frigate) error {
	found, err := source.cameras()
	if err != nil {
		return err
	}
	lock.Lock()
	defer lock.Unlock()
	if source == server {
		cameras = found
	}
	return nil
}

// look brings what is on the screen up to date. It returns the time until it should again.
func look(source *Frigate) (time.Duration, error) {
	lock.Lock()
	unknown := cameras == nil
	lock.Unlock()
	if unknown {
		if err := fetchCameras(source); err != nil {
			return 0, err
		}
		show()
	}
	lock.Lock()
	if source != server {
		lock.Unlock()
		return 0, nil
	}
	camera, video, known, tab, kind, shown := opened, opened != "" && hasVideo(opened), cameras, tab, kind, shown
	lock.Unlock()
	switch {
	case video:
		return renewEvery, nil
	case camera != "":
		return oneEvery, fetchFrames(source, []string{camera}, 540)
	case tab == "Cameras":
		var ids []string
		for _, camera := range known {
			ids = append(ids, camera.id)
		}
		return allEvery, fetchFrames(source, ids, 270)
	}
	return eventsEvery, fetchEvents(source, known, kind, shown)
}

func work() {
	var renewedAt time.Time
	for {
		select {
		case <-wake:
		default:
		}
		began, pause := time.Now(), renewEvery
		lock.Lock()
		source, idle := server, server == nil || isSignedOut
		lock.Unlock()
		if !idle {
			var err error
			if began.Sub(renewedAt) >= renewEvery {
				if err = fetchCameras(source); err == nil {
					renewedAt = began
				}
			}
			_, seen := app.Opened("main")
			if err == nil && seen {
				pause, err = look(source)
			}
			if err != nil {
				pause = 5 * time.Minute
				if seen {
					pause = 10 * time.Second
				}
			}
			report(source, err)
			show()
		}
		timer := time.NewTimer(max(50*time.Millisecond, pause-time.Since(began)))
		select {
		case <-wake:
			// Leave it for fetchThumbs and the start of the loop.
		case <-timer.C:
		}
		timer.Stop()
	}
}

func report(source *Frigate, err error) {
	lock.Lock()
	defer lock.Unlock()
	if source != server {
		return
	}
	if err == nil && trouble != "" {
		// The server is back, and so may be its streams.
		clear(withoutVideo)
	}
	trouble, isSignedOut = "", errors.Is(err, errSignIn)
	var untrusted Untrusted
	switch {
	case err == nil || isSignedOut:
	case errors.As(err, &untrusted):
		trouble = "The certificate of the server has changed. Connect again in Settings to check it."
	default:
		trouble = err.Error()
	}
}

// Using it

func wakeUp() {
	select {
	case wake <- struct{}{}:
	default:
	}
}

func used(event Event) {
	switch server := current(); {
	case event.ID == "connect":
		connect()
	case event.ID == "sign-in" && server != nil:
		signIn(newFrigate(server.address, server.pin, nil, renewed))
	case event.ID == "disconnect" && server != nil:
		disconnect()
	}
	change(event)
	show()
	showSettings()
	wakeUp()
}

func change(event Event) {
	lock.Lock()
	defer lock.Unlock()
	camera, open := strings.CutPrefix(event.ID, "open:")
	value := event.String()
	switch {
	case open:
		opened = camera
		delete(withoutVideo, camera)
	case event.ID == "live":
		if video, _ := event.Value.(Map); video["state"] == "failed" && opened != "" {
			withoutVideo[opened] = true
		}
	case event.ID == "back":
		opened = ""
	case event.ID == "tab" && slices.Contains(tabs, value):
		tab = value
	case event.ID == "kind" && slices.Contains(kinds, value) && value != kind:
		kind, events, shown = value, nil, page
	case event.ID == "more":
		shown = min(shown+page, most)
	}
}

func main() {
	for _, name := range []string{"live", "thumbs"} {
		folder := filepath.Join(Data, name)
		if err := errors.Join(os.RemoveAll(folder), os.MkdirAll(folder, 0o700)); err != nil {
			log.Fatal(err)
		}
	}
	app = Connect()
	var settings savedSettings
	if err := Load(settingsFile, &settings); err != nil {
		log.Printf("Could not read the settings: %v", err)
	}
	if settings.Address != "" {
		user = settings.User
		server = newFrigate(settings.Address, settings.Pin, settings.Cookies, renewed)
	}
	var err error
	relay, err = newRelay(func(ctx context.Context, camera string, write func([]byte) error) error {
		if server := current(); server != nil {
			return server.stream(ctx, camera, write)
		}
		return Problem("There is no server.")
	})
	if err != nil {
		log.Fatal(err)
	}
	app.On("opened", func(event Event) {
		if event.View == "main" {
			show()
			wakeUp()
		}
	})
	app.On("format", func(Event) { show() })
	app.On("input", used)
	show()
	showSettings()
	go work()
	app.Run()
}
