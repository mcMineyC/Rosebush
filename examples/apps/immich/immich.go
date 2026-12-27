package main

import (
	"bytes"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"math/rand/v2"
	"net"
	"net/http"
	"net/url"
	"slices"
	"strings"
	"sync"
	"time"
)

// This file has what the photo frame needs of Immich's API (https://api.immich.app), for version 2 and newer.

const (
	timeout = 20 * time.Second
	// The most that Immich returns at once.
	batch      = 1000
	maxAnswer  = 64 << 20
	maxPicture = 32 << 20
)

// The beginnings of the files that the display can read.
var pictureKinds = map[string]string{"\xff\xd8\xff": ".jpg", "\x89PNG": ".png", "RIFF": ".webp"}

type failure int

const (
	other failure = iota
	// Immich does not accept the token or the key any more.
	loggedOut
	// Immich does not want to do this. It also says so about photos that are gone.
	refused
	// There is no such photo or album, or no picture of it.
	missing
)

// Failed is an error in words for the screen.
type Failed struct {
	kind    failure
	message string
}

func (failed Failed) Error() string { return failed.message }

func fail(format string, values ...any) error { return Failed{other, fmt.Sprintf(format, values...)} }

func is(err error, kind failure) bool {
	var failed Failed
	return errors.As(err, &failed) && failed.kind == kind
}

// Never follows a redirect, which would take the token to another server.
var direct = http.Client{Timeout: timeout, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}

func reason(err error) string {
	var waited net.Error
	if errors.Is(err, context.DeadlineExceeded) || errors.As(err, &waited) && waited.Timeout() {
		return "It took too long"
	}
	var about *url.Error
	if errors.As(err, &about) {
		err = about.Err
	}
	return err.Error()
}

// ping returns the address where the server really is.
func ping(start string) (string, error) {
	const path = "/api/server/ping"
	// This one may be redirected, as it carries no secrets.
	client := http.Client{Timeout: timeout}
	response, err := client.Get(start + path)
	if err != nil {
		return "", err
	}
	defer response.Body.Close()
	var answer struct{ Res string }
	if err := json.NewDecoder(io.LimitReader(response.Body, 1000)).Decode(&answer); err != nil {
		return "", errors.New("it says something else")
	}
	address, ok := strings.CutSuffix(response.Request.URL.String(), path)
	if !ok || answer.Res != "pong" {
		return "", errors.New("it says something else")
	}
	return address, nil
}

// find returns the whole address of the server that someone means, such as "https://photos.example.com".
func find(address string) (string, error) {
	address = strings.TrimSuffix(strings.TrimRight(strings.TrimSpace(address), "/"), "/api")
	if address == "" {
		return "", fail("Enter the address of the server.")
	}
	starts := []string{address}
	if !strings.Contains(address, "://") {
		starts = []string{"https://" + address, "http://" + address}
	}
	problem := ""
	for _, start := range starts {
		if !strings.HasPrefix(start, "http://") && !strings.HasPrefix(start, "https://") {
			return "", fail("The address has to start with http:// or https://.")
		}
		found, err := ping(start)
		if err == nil {
			return found, nil
		}
		problem = reason(err)
	}
	return "", fail("There is no Immich server at %s (%s).", address, problem)
}

// Client is one person's access to a server.
type Client struct {
	server, secret string
	isKey          bool

	lock  sync.Mutex
	known *version
}

type version struct{ Major, Minor int }

func (is version) before(major, minor int) bool {
	return is.Major < major || is.Major == major && is.Minor < minor
}

func (client *Client) open(method, path string, body any) (*http.Response, error) {
	var contents io.Reader
	if body != nil {
		written, err := json.Marshal(body)
		if err != nil {
			return nil, err
		}
		contents = bytes.NewReader(written)
	}
	request, err := http.NewRequest(method, client.server+"/api"+path, contents)
	if err != nil {
		return nil, fail("Immich does not answer: %v", err)
	}
	request.Header.Set("User-Agent", "Rosebush photo frame")
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	if client.secret != "" && client.isKey {
		request.Header.Set("x-api-key", client.secret)
	} else if client.secret != "" {
		request.Header.Set("Authorization", "Bearer "+client.secret)
	}
	response, err := direct.Do(request)
	if err != nil {
		return nil, fail("Immich does not answer: %s", reason(err))
	}
	if response.StatusCode >= 200 && response.StatusCode < 300 {
		return response, nil
	}
	defer response.Body.Close()
	kind := map[int]failure{400: refused, 401: loggedOut, 404: missing}[response.StatusCode]
	return nil, Failed{kind, fmt.Sprintf("Immich says: %s (%d)", complaint(response), response.StatusCode)}
}

func complaint(response *http.Response) string {
	var answer struct{ Message any }
	// Without a message, the status says enough.
	_ = json.NewDecoder(io.LimitReader(response.Body, 10_000)).Decode(&answer)
	switch message := answer.Message.(type) {
	case string:
		return message
	case []any:
		var parts []string
		for _, part := range message {
			parts = append(parts, fmt.Sprint(part))
		}
		return strings.Join(parts, "; ")
	}
	return http.StatusText(response.StatusCode)
}

func (client *Client) ask(method, path string, body, answer any) error {
	response, err := client.open(method, path, body)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	contents, err := io.ReadAll(io.LimitReader(response.Body, maxAnswer))
	if err == nil && answer != nil {
		err = json.Unmarshal(contents, answer)
	}
	if err != nil {
		return fail("Immich's answer makes no sense: %s", reason(err))
	}
	return nil
}

func (client *Client) version() (version, error) {
	client.lock.Lock()
	defer client.lock.Unlock()
	if client.known == nil {
		var found version
		if err := client.ask("GET", "/server/version", nil, &found); err != nil {
			return found, err
		}
		client.known = &found
	}
	return *client.known, nil
}

// logOut ends the session. A key stays valid until someone deletes it in Immich.
func (client *Client) logOut() error {
	if client.isKey {
		return nil
	}
	return client.ask("POST", "/auth/logout", nil, nil)
}

// Album has photos and videos.
type Album struct {
	ID    string `json:"id"`
	Name  string `json:"albumName"`
	Count int    `json:"assetCount"`
}

// albums are all that this person can see.
func (client *Client) albums() ([]Album, error) {
	var found, shared []Album
	if err := client.ask("GET", "/albums", nil, &found); err != nil {
		return nil, err
	}
	version, err := client.version()
	if err != nil {
		return nil, err
	}
	if version.before(3, 0) {
		// Up to then, the first list has only the person's own.
		if err := client.ask("GET", "/albums?shared=true", nil, &shared); err != nil {
			return nil, err
		}
	}
	albums := map[string]Album{}
	for _, album := range slices.Concat(found, shared) {
		album.Name = cmp.Or(album.Name, "Untitled")
		albums[album.ID] = album
	}
	return slices.SortedFunc(maps.Values(albums), func(a, b Album) int {
		return cmp.Or(strings.Compare(strings.ToLower(a.Name), strings.ToLower(b.Name)), strings.Compare(a.ID, b.ID))
	}), nil
}

type asset struct {
	ID      string `json:"id"`
	Type    string `json:"type"`
	Trashed bool   `json:"isTrashed"`
}

// pick returns some photos by chance, from an album or from everything. With videos, those as well.
func (client *Client) pick(album string, videos bool) ([]string, error) {
	kinds := []string{"IMAGE"}
	if videos {
		kinds = append(kinds, "VIDEO")
	}
	version, err := client.version()
	if err != nil {
		return nil, err
	}
	type values = map[string]any
	var found []asset
	switch {
	case album != "" && version.before(3, 0):
		// The search would leave out what others have put into a shared album.
		var whole struct{ Assets []asset }
		err = client.ask("GET", "/albums/"+url.PathEscape(album), nil, &whole)
		found = whole.Assets
	case version.before(3, 2):
		wanted := values{"size": batch, "visibility": "timeline"}
		if album != "" {
			wanted["albumIds"] = []string{album}
		}
		if !videos {
			wanted["type"] = "IMAGE"
		}
		err = client.ask("POST", "/search/random", wanted, &found)
	default:
		places := []string{"timeline"}
		if album != "" {
			places = append(places, "archive")
		}
		chosen := values{"type": values{"in": kinds}, "visibility": values{"in": places}}
		if album != "" {
			chosen["albumIds"] = values{"any": []string{album}}
		}
		err = client.ask("POST", "/search/random", values{"size": batch, "filter": chosen}, &found)
	}
	if err != nil {
		return nil, err
	}
	var photos []string
	for _, photo := range found {
		if slices.Contains(kinds, photo.Type) && !photo.Trashed {
			photos = append(photos, photo.ID)
		}
	}
	rand.Shuffle(len(photos), func(a, b int) { photos[a], photos[b] = photos[b], photos[a] })
	return photos, nil
}

// picture returns the preview of a photo, or a frame of a video, and the ending for its file.
func (client *Client) picture(photo string) ([]byte, string, error) {
	response, err := client.open("GET", "/assets/"+url.PathEscape(photo)+"/thumbnail?size=preview", nil)
	if err != nil {
		if is(err, refused) {
			err = Failed{missing, err.Error()}
		}
		return nil, "", err
	}
	defer response.Body.Close()
	contents, err := io.ReadAll(io.LimitReader(response.Body, maxPicture))
	if err != nil {
		return nil, "", fail("Immich does not answer: %s", reason(err))
	}
	for start, ending := range pictureKinds {
		if bytes.HasPrefix(contents, []byte(start)) {
			return contents, ending, nil
		}
	}
	return nil, "", Failed{missing, "The display cannot read this picture"}
}

// Entered is what someone types to log in. With a key, the email address and the password are not needed.
type Entered struct{ Server, Email, Password, Key string }

// logIn returns the client and the person's name.
func logIn(entered Entered) (*Client, string, error) {
	server, err := find(entered.Server)
	if err != nil {
		return nil, "", err
	}
	var person struct {
		Name, Email string
		UserEmail   string `json:"userEmail"`
		Token       string `json:"accessToken"`
	}
	client := &Client{server: server, secret: strings.TrimSpace(entered.Key), isKey: true}
	wrong := "Immich does not know this key."
	if entered.Key != "" {
		err = client.ask("GET", "/users/me", nil, &person)
		if err != nil && !is(err, loggedOut) {
			// A key can be limited to photos. Then only they can tell whether it is right.
			err = client.ask("POST", "/search/random", map[string]int{"size": 1}, nil)
		}
	} else {
		wrong = "The email address or the password is wrong."
		client = &Client{server: server}
		err = client.ask("POST", "/auth/login", map[string]string{"email": strings.TrimSpace(entered.Email), "password": entered.Password}, &person)
		if err == nil && person.Token == "" {
			err = fail("Immich's answer makes no sense: there is no token")
		}
		client = &Client{server: server, secret: person.Token}
	}
	if is(err, loggedOut) {
		err = fail("%s", wrong)
	}
	if err != nil {
		return nil, "", err
	}
	return client, cmp.Or(person.Name, person.Email, person.UserEmail, "API key"), nil
}

// How far back someone can go.
const keepPhotos = 100

// Playlist has photos in random order. None comes again before nearly all others had their turn.
type Playlist struct {
	pick   func() ([]string, error)
	photos []string
	at     int
	seen   map[string]bool
}

func newPlaylist(pick func() ([]string, error)) *Playlist {
	return &Playlist{pick: pick, at: -1, seen: map[string]bool{}}
}

// peek returns the photo after this one, or before it with -1. It is empty if there is none.
func (playlist *Playlist) peek(step int) (string, error) {
	if playlist.at+step >= len(playlist.photos) {
		if err := playlist.fill(); err != nil {
			return "", err
		}
	}
	if place := playlist.at + step; place >= 0 && place < len(playlist.photos) {
		return playlist.photos[place], nil
	}
	return "", nil
}

// move goes to the photo that peek returned.
func (playlist *Playlist) move(step int) { playlist.at += step }

// drop forgets the photo that peek returned, because it cannot be shown.
func (playlist *Playlist) drop(step int) {
	place := playlist.at + step
	playlist.photos = slices.Delete(playlist.photos, place, place+1)
	if step < 0 {
		playlist.at--
	}
}

func (playlist *Playlist) fill() error {
	found, err := playlist.pick()
	if err != nil {
		return err
	}
	var fresh []string
	for _, photo := range found {
		if !playlist.seen[photo] {
			fresh = append(fresh, photo)
		}
	}
	// Finding the very last ones of a big library by chance would take for ever.
	if len(fresh) <= len(found)/50 {
		clear(playlist.seen)
		fresh = found
		if last := len(playlist.photos) - 1; len(fresh) > 1 && last >= 0 && fresh[0] == playlist.photos[last] {
			fresh = append(fresh[1:], fresh[0])
		}
	}
	for _, photo := range fresh {
		playlist.seen[photo] = true
	}
	gone := max(0, playlist.at-keepPhotos)
	playlist.photos = slices.Concat(playlist.photos[gone:], fresh)
	playlist.at -= gone
	return nil
}
