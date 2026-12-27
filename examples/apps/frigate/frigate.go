package main

import (
	"bufio"
	"bytes"
	"cmp"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"net"
	"net/http"
	"net/url"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/mcMineyC/Rosebush/internal/ordered"
)

// This file speaks with a Frigate server, as far as main.go needs it. It knows nothing about Rosebush.
// https://docs.frigate.video/integrations/api/frigate-http-api/ describes the requests.

const (
	timeout = 15 * time.Second
	// Frigate sums up motion over this many seconds.
	scale = 30
	// What a stream may use.
	codecs = "avc1.640029,avc1.64002A,avc1.640033,hvc1.1.6.L153.B0,mp4a.40.2,mp4a.40.5,flac,opus"
	// A picture or an answer is not bigger, and a part of a stream neither.
	maxAnswer = 1 << 25
)

var restream = regexp.MustCompile(`(?i)^rtsps?://(?:[^@/]*@)?(\[[^\]]+\]|[^:/?#]+)(?::(\d+))?/([^?#]+)`)

// Problem is something that a person should read.
type Problem string

func (problem Problem) Error() string { return string(problem) }

const (
	errSignIn     = Problem("Frigate wants you to sign in.")
	errNotFrigate = Problem("The answer is not from Frigate.")
)

// Untrusted says that the certificate is neither valid nor the one that was approved.
type Untrusted struct{ fingerprint string }

func (Untrusted) Error() string { return "The certificate of the server is not trusted." }

// serverAddress is the address that someone typed, as "https://host:port".
func serverAddress(text string) (string, error) {
	text = strings.TrimSpace(text)
	if !strings.Contains(text, "://") {
		// Frigate's port without encryption.
		if strings.HasSuffix(strings.TrimRight(text, "/"), ":5000") {
			text = "http://" + text
		} else {
			text = "https://" + text
		}
	}
	parts, err := url.Parse(text)
	if err == nil && (parts.Scheme == "http" || parts.Scheme == "https") && parts.Hostname() != "" && parts.User == nil {
		port, err := strconv.ParseUint(cmp.Or(parts.Port(), "443"), 10, 16)
		if err == nil && port > 0 {
			return parts.Scheme + "://" + parts.Host + strings.TrimRight(parts.EscapedPath(), "/"), nil
		}
	}
	return "", Problem("This is not an address. It looks like https://192.168.1.10:8971.")
}

// Camera is one that this person may see.
type Camera struct{ id, title string }

// Moment is something that happened in front of a camera. Times are seconds since 1970.
type Moment struct {
	id, camera, what, thumb string
	start                   float64
	// Nil while it goes on.
	end *float64
}

// Frigate is one server and the session with it.
type Frigate struct {
	address, pin string
	client       *http.Client
	// Called when the server has renewed the session.
	changed func(*Frigate)

	lock    sync.Mutex
	cookies map[string]string
	// The name of the live stream of each camera that has one. Cameras finds them.
	streams map[string]string
}

func newFrigate(address, pin string, cookies map[string]string, changed func(*Frigate)) *Frigate {
	frigate := &Frigate{address: address, pin: pin, changed: changed, cookies: map[string]string{}}
	maps.Copy(frigate.cookies, cookies)
	host := ""
	if parts, err := url.Parse(address); err == nil {
		host = parts.Hostname()
	}
	transport := &http.Transport{
		DialContext:         (&net.Dialer{Timeout: timeout}).DialContext,
		TLSHandshakeTimeout: timeout,
		MaxIdleConnsPerHost: 4,
		IdleConnTimeout:     time.Minute,
		// It accepts valid certificates, and the one that a person approved. VerifyConnection checks before anything is sent.
		TLSClientConfig: &tls.Config{InsecureSkipVerify: true, VerifyConnection: func(state tls.ConnectionState) error {
			return verify(state, host, pin)
		}},
	}
	frigate.client = &http.Client{Transport: transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	return frigate
}

func verify(state tls.ConnectionState, host, pin string) error {
	if len(state.PeerCertificates) == 0 {
		return errors.New("there is no certificate")
	}
	certificate := state.PeerCertificates[0]
	sum := sha256.Sum256(certificate.Raw)
	fingerprint := hex.EncodeToString(sum[:])
	if pin != "" && fingerprint == pin {
		return nil
	}
	others := x509.NewCertPool()
	for _, other := range state.PeerCertificates[1:] {
		others.AddCert(other)
	}
	if _, err := certificate.Verify(x509.VerifyOptions{DNSName: host, Intermediates: others}); err != nil {
		return Untrusted{fingerprint}
	}
	return nil
}

// Requests

func (frigate *Frigate) session() map[string]string {
	frigate.lock.Lock()
	defer frigate.lock.Unlock()
	return maps.Clone(frigate.cookies)
}

func (frigate *Frigate) request(ctx context.Context, method, path string, query url.Values, body io.Reader) (*http.Request, error) {
	target := frigate.address + "/" + path
	if len(query) > 0 {
		target += "?" + query.Encode()
	}
	request, err := http.NewRequestWithContext(ctx, method, target, body)
	if err != nil {
		return nil, err
	}
	cookies := frigate.session()
	var parts []string
	for _, name := range slices.Sorted(maps.Keys(cookies)) {
		parts = append(parts, name+"="+cookies[name])
	}
	if len(parts) > 0 {
		request.Header.Set("Cookie", strings.Join(parts, "; "))
	}
	return request, nil
}

func reason(err error) error {
	var untrusted Untrusted
	if errors.As(err, &untrusted) {
		return untrusted
	}
	var waited net.Error
	if errors.Is(err, context.DeadlineExceeded) || errors.As(err, &waited) && waited.Timeout() {
		return Problem("The server did not answer in time.")
	}
	// Without the address, which is long and known.
	var about *url.Error
	if errors.As(err, &about) {
		err = about.Err
	}
	return Problem(fmt.Sprintf("Could not reach the server: %v", err))
}

// exchange returns the status and the body.
func (frigate *Frigate) exchange(path string, query url.Values, body any) (int, []byte, error) {
	ctx, cancel := context.WithTimeout(context.Background(), timeout)
	defer cancel()
	method, contents := http.MethodGet, io.Reader(nil)
	if body != nil {
		written, err := json.Marshal(body)
		if err != nil {
			return 0, nil, err
		}
		method, contents = http.MethodPost, bytes.NewReader(written)
	}
	request, err := frigate.request(ctx, method, path, query, contents)
	if err != nil {
		return 0, nil, Problem(err.Error())
	}
	request.Header.Set("X-CSRF-TOKEN", "1")
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	response, err := frigate.client.Do(request)
	if err != nil {
		return 0, nil, reason(err)
	}
	defer response.Body.Close()
	answer, err := io.ReadAll(io.LimitReader(response.Body, maxAnswer))
	if err != nil {
		return 0, nil, reason(err)
	}
	frigate.keepCookies(response.Cookies())
	return response.StatusCode, answer, nil
}

func (frigate *Frigate) keepCookies(cookies []*http.Cookie) {
	frigate.lock.Lock()
	before := maps.Clone(frigate.cookies)
	for _, cookie := range cookies {
		if cookie.Value != "" && cookie.MaxAge >= 0 {
			frigate.cookies[cookie.Name] = cookie.Value
		} else {
			delete(frigate.cookies, cookie.Name)
		}
	}
	changed := !maps.Equal(before, frigate.cookies)
	frigate.lock.Unlock()
	if changed {
		frigate.changed(frigate)
	}
}

// signedOut also counts a redirect, which means that a proxy wants a new sign-in.
func signedOut(status int) bool { return status == 401 || status >= 300 && status < 400 }

func (frigate *Frigate) get(path string, query url.Values) ([]byte, error) {
	status, contents, err := frigate.exchange(path, query, nil)
	switch {
	case err != nil:
		return nil, err
	case signedOut(status):
		return nil, errSignIn
	case status != 200:
		return nil, Problem(fmt.Sprintf("The server answered with status %d.", status))
	}
	return contents, nil
}

func (frigate *Frigate) json(path string, query url.Values, value any) error {
	contents, err := frigate.get(path, query)
	if err != nil {
		return err
	}
	if json.Unmarshal(contents, value) != nil {
		return errNotFrigate
	}
	return nil
}

// What Frigate can do

func (frigate *Frigate) login(user, password string) error {
	status, _, err := frigate.exchange("api/login", nil, map[string]string{"user": user, "password": password})
	switch {
	case err != nil:
		return err
	case status == 400 || status == 401 || status == 403:
		return Problem("The name or the password is wrong.")
	case status == 429:
		return Problem("Too many tries. Wait a minute.")
	case status != 200:
		return Problem(fmt.Sprintf("The server answered with status %d.", status))
	}
	return nil
}

// Profile is who is signed in.
type Profile struct {
	Username string   `json:"username"`
	Allowed  []string `json:"allowed_cameras"`
}

// profile also renews the session when its end is near.
func (frigate *Frigate) profile() (Profile, error) {
	var profile Profile
	err := frigate.json("api/profile", nil, &profile)
	if err == nil && profile.Username == "" {
		err = errNotFrigate
	}
	return profile, err
}

type cameraConfig struct {
	Enabled *bool  `json:"enabled"`
	Name    string `json:"friendly_name"`
	UI      struct {
		Order float64 `json:"order"`
	} `json:"ui"`
	FFmpeg struct {
		Inputs []struct {
			Path  string   `json:"path"`
			Roles []string `json:"roles"`
		} `json:"inputs"`
	} `json:"ffmpeg"`
	Live struct {
		Streams ordered.Map[string] `json:"streams"`
	} `json:"live"`
}

// cameras are those that this person may see, in Frigate's order.
func (frigate *Frigate) cameras() ([]Camera, error) {
	profile, err := frigate.profile()
	if err != nil {
		return nil, err
	}
	var config struct {
		Go2RTC struct {
			Streams map[string]json.RawMessage `json:"streams"`
		} `json:"go2rtc"`
		Cameras map[string]cameraConfig `json:"cameras"`
	}
	if err := frigate.json("api/config", nil, &config); err != nil {
		return nil, err
	}
	known := func(name string) bool { _, ok := config.Go2RTC.Streams[name]; return ok }
	cameras, streams := []Camera{}, map[string]string{}
	for id, about := range config.Cameras {
		if about.Enabled != nil && !*about.Enabled || len(profile.Allowed) > 0 && !slices.Contains(profile.Allowed, id) {
			continue
		}
		title := about.Name
		if title == "" {
			title = label(id)
		}
		cameras = append(cameras, Camera{id, title})
		if name := streamName(id, about, known); name != "" {
			streams[id] = name
		}
	}
	slices.SortFunc(cameras, func(a, b Camera) int {
		return cmp.Or(cmp.Compare(config.Cameras[a.id].UI.Order, config.Cameras[b.id].UI.Order), strings.Compare(a.id, b.id))
	})
	frigate.lock.Lock()
	defer frigate.lock.Unlock()
	frigate.streams = streams
	return cameras, nil
}

func (frigate *Frigate) streamOf(camera string) string {
	frigate.lock.Lock()
	defer frigate.lock.Unlock()
	return frigate.streams[camera]
}

// latest is what the camera sees now, as a JPEG.
func (frigate *Frigate) latest(camera string, height int) ([]byte, error) {
	return frigate.get("api/"+url.PathEscape(camera)+"/latest.jpg", url.Values{"height": {strconv.Itoa(height)}})
}

// stream passes on what the camera sees from now on, as the parts of an MP4 file without an end.
func (frigate *Frigate) stream(ctx context.Context, camera string, write func([]byte) error) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	silence := time.AfterFunc(timeout, cancel)
	defer silence.Stop()
	request, err := frigate.request(ctx, http.MethodGet, "live/mse/api/ws", url.Values{"src": {frigate.streamOf(camera)}}, nil)
	if err != nil {
		return Problem(err.Error())
	}
	key := make([]byte, 16)
	_, _ = rand.Read(key)
	for name, value := range map[string]string{
		"Upgrade": "websocket", "Connection": "Upgrade", "Sec-WebSocket-Version": "13", "Sec-WebSocket-Key": base64.StdEncoding.EncodeToString(key),
	} {
		request.Header.Set(name, value)
	}
	response, err := frigate.client.Do(request)
	if err != nil {
		return reason(err)
	}
	defer response.Body.Close()
	if response.StatusCode == 401 {
		return errSignIn
	}
	connection, ok := response.Body.(io.ReadWriter)
	if response.StatusCode != 101 || !ok {
		return Problem("The server has no live stream.")
	}
	hello, err := json.Marshal(map[string]string{"type": "mse", "value": codecs})
	if err != nil {
		return err
	}
	return webSocket(connection, hello, func(message []byte) error {
		silence.Reset(timeout)
		return write(message)
	})
}

// webSocket says hello and then passes on the binary messages, until the server ends.
func webSocket(connection io.ReadWriter, hello []byte, write func([]byte) error) error {
	send := func(kind byte, contents []byte) error {
		// What a client sends has to be masked, and is short here.
		if len(contents) > 125 {
			return errors.New("too long for this")
		}
		frame := []byte{0x80 | kind, 0x80 | byte(len(contents)), 0, 0, 0, 0}
		mask := frame[2:6]
		_, _ = rand.Read(mask)
		for at, value := range contents {
			frame = append(frame, value^mask[at%4])
		}
		_, err := connection.Write(frame)
		return err
	}
	if err := send(1, hello); err != nil {
		return Problem(fmt.Sprintf("The stream broke off: %v", err))
	}
	reader := bufio.NewReader(connection)
	var message []byte
	binaryMessage := false
	for {
		var head [2]byte
		if _, err := io.ReadFull(reader, head[:]); err != nil {
			return nil
		}
		last, kind, length := head[0]&0x80 != 0, head[0]&15, uint64(head[1]&127)
		if length > 125 {
			var longer [8]byte
			part := longer[:]
			if length == 126 {
				part = longer[6:]
			}
			if _, err := io.ReadFull(reader, part); err != nil {
				return nil
			}
			length = binary.BigEndian.Uint64(longer[:])
		}
		if length > maxAnswer || uint64(len(message))+length > maxAnswer {
			return Problem("The stream is not a video.")
		}
		contents := make([]byte, length)
		if _, err := io.ReadFull(reader, contents); err != nil || kind == 8 {
			return nil
		}
		if kind == 9 {
			if err := send(10, contents); err != nil {
				return nil
			}
			continue
		}
		if kind > 2 {
			continue
		}
		if kind > 0 {
			message, binaryMessage = nil, kind == 2
		}
		message = append(message, contents...)
		if !last {
			continue
		}
		if binaryMessage {
			if err := write(message); err != nil {
				return err
			}
		} else if bytes.Contains(bytes.ReplaceAll(message, []byte(" "), nil), []byte(`"type":"error"`)) {
			return Problem("The server cannot play this stream.")
		}
		message = nil
	}
}

func number(value float64) string { return strconv.FormatFloat(value, 'f', -1, 64) }

// reviews are alerts or detections, the latest first.
func (frigate *Frigate) reviews(severity string, limit int) ([]Moment, error) {
	var found []struct {
		ID     string   `json:"id"`
		Camera string   `json:"camera"`
		Start  float64  `json:"start_time"`
		End    *float64 `json:"end_time"`
		Thumb  string   `json:"thumb_path"`
		Data   struct {
			Objects []string `json:"objects"`
			Audio   []string `json:"audio"`
		} `json:"data"`
	}
	// Frigate only looks at the last day unless a start time is given.
	query := url.Values{"after": {"0"}, "cameras": {"all"}, "severity": {severity}, "limit": {strconv.Itoa(limit)}}
	if err := frigate.json("api/review", query, &found); err != nil {
		return nil, err
	}
	moments := []Moment{}
	for _, review := range found {
		what := words(slices.Concat(review.Data.Objects, review.Data.Audio))
		moments = append(moments, Moment{id: review.ID, camera: review.Camera, what: what, thumb: review.Thumb, start: review.Start, end: review.End})
	}
	return moments, nil
}

type sample struct {
	Start  float64 `json:"start_time"`
	Motion float64 `json:"motion"`
}

// motion is when something moved, the latest first.
func (frigate *Frigate) motion(cameras []Camera, after, before float64) ([]Moment, error) {
	found := []Moment{}
	// One by one, because Frigate mixes the cameras that move at the same time when asked for all.
	for _, camera := range cameras {
		var samples []sample
		query := url.Values{"after": {number(after)}, "before": {number(before)}, "cameras": {camera.id}, "scale": {strconv.Itoa(scale)}}
		if err := frigate.json("api/review/activity/motion", query, &samples); err != nil {
			return nil, err
		}
		found = append(found, motionRuns(camera.id, samples)...)
	}
	slices.SortStableFunc(found, func(a, b Moment) int { return cmp.Compare(b.start, a.start) })
	return found, nil
}

// picture is a small one of an event, or nil if there is none.
func (frigate *Frigate) picture(event Moment) ([]byte, error) {
	type place struct {
		path  string
		query url.Values
	}
	var places []place
	if event.thumb != "" {
		// Frigate names the place in its container. Its web server has the same files without this start.
		path := strings.TrimPrefix(strings.TrimPrefix(event.thumb, "/media/frigate/"), "/")
		places = []place{{(&url.URL{Path: path}).EscapedPath(), nil}}
	} else if event.end != nil {
		// Motion has no picture, but its recording does. That may cover only a part of the time.
		for _, part := range []float64{0.5, 0.1, 0.9} {
			moment := number(event.start + (*event.end-event.start)*part)
			places = append(places, place{"api/" + url.PathEscape(event.camera) + "/recordings/" + moment + "/snapshot.jpg", url.Values{"height": {"180"}}})
		}
	}
	for _, place := range places {
		status, contents, err := frigate.exchange(place.path, place.query, nil)
		if err != nil {
			return nil, err
		}
		if signedOut(status) {
			return nil, errSignIn
		}
		if status == 200 && len(contents) > 0 {
			return contents, nil
		}
	}
	return nil, nil
}

// streamName is the stream with the smaller picture, which is enough for the display. It is empty if go2rtc has none of this camera.
func streamName(id string, camera cameraConfig, known func(string) bool) string {
	usedFor := func(role string) string {
		for _, source := range camera.FFmpeg.Inputs {
			if !slices.Contains(source.Roles, role) {
				continue
			}
			// Frigate often reads a camera from go2rtc, whose name for it is in the address.
			found := restream.FindStringSubmatch(source.Path)
			if found == nil || found[2] != "8554" && !slices.Contains([]string{"127.0.0.1", "localhost", "[::1]", "0.0.0.0"}, found[1]) {
				continue
			}
			if name := strings.TrimRight(found[3], "/"); known(name) {
				return name
			}
		}
		return ""
	}
	if name := usedFor("detect"); name != "" {
		return name
	}
	for _, stream := range slices.Backward(camera.Live.Streams) {
		// The settings can name streams that do not exist.
		if known(stream.Value) {
			return stream.Value
		}
	}
	if name := usedFor("record"); name != "" {
		return name
	}
	if known(id) {
		return id
	}
	return ""
}

// label is "front_door" as "Front door".
func label(name string) string {
	name = strings.ReplaceAll(name, "_", " ")
	_, length := utf8.DecodeRuneInString(name)
	return strings.ToUpper(name[:length]) + name[length:]
}

func words(names []string) string {
	var result []string
	for _, name := range names {
		if name := label(strings.TrimSuffix(name, "-verified")); !slices.Contains(result, name) {
			result = append(result, name)
		}
	}
	return strings.Join(result, ", ")
}

// motionRuns joins neighbouring samples with motion into events.
func motionRuns(camera string, samples []sample) []Moment {
	slices.SortFunc(samples, func(a, b sample) int { return cmp.Compare(a.Start, b.Start) })
	var runs []Moment
	for _, sample := range samples {
		if sample.Motion <= 0 {
			continue
		}
		end := sample.Start + scale
		if len(runs) > 0 && sample.Start <= *runs[len(runs)-1].end+scale {
			runs[len(runs)-1].end = &end
		} else {
			runs = append(runs, Moment{id: camera + "-" + number(sample.Start), camera: camera, start: sample.Start, end: &end, what: "Motion"})
		}
	}
	return runs
}
