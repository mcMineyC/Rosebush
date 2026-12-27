package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

const config = `{"go2rtc": {"streams": {"front_sub": [], "front_main": [], "yard": []}}, "cameras": {
	"yard": {"ui": {"order": 2}, "live": {"streams": {}}, "ffmpeg": {"inputs": []}},
	"front_door": {"ui": {"order": 1}, "live": {"streams": {"Sub": "front_sub", "Main": "front_main", "Old": "none"}},
		"ffmpeg": {"inputs": [{"path": "rtsp://user:pass@192.168.1.5:554/other", "roles": ["detect"]}, {"path": "rtsp://127.0.0.1:8554/front_sub?x", "roles": ["record"]}]}},
	"attic": {"friendly_name": "Up there", "ui": {"order": 1}}, "off": {"enabled": false}}}`

func startServer(t *testing.T) (*httptest.Server, *Frigate) {
	mux := http.NewServeMux()
	inside := func(function http.HandlerFunc) http.HandlerFunc {
		return func(answer http.ResponseWriter, request *http.Request) {
			if cookie, err := request.Cookie("frigate_token"); err != nil || cookie.Value != "session" {
				answer.WriteHeader(401)
				return
			}
			function(answer, request)
		}
	}
	mux.HandleFunc("POST /api/login", func(answer http.ResponseWriter, request *http.Request) {
		var entered struct{ User, Password string }
		if json.NewDecoder(request.Body).Decode(&entered) != nil || entered.Password != "right" || request.Header.Get("X-CSRF-TOKEN") == "" {
			answer.WriteHeader(401)
			return
		}
		http.SetCookie(answer, &http.Cookie{Name: "frigate_token", Value: "session"})
	})
	mux.HandleFunc("/api/profile", inside(func(answer http.ResponseWriter, _ *http.Request) {
		_, _ = io.WriteString(answer, `{"username": "ada", "allowed_cameras": []}`)
	}))
	mux.HandleFunc("/api/config", inside(func(answer http.ResponseWriter, _ *http.Request) { _, _ = io.WriteString(answer, config) }))
	mux.HandleFunc("/api/review/activity/motion", inside(func(answer http.ResponseWriter, _ *http.Request) {
		_, _ = io.WriteString(answer, `[{"start_time": 1000, "motion": 5}, {"start_time": 1060, "motion": 1}, {"start_time": 1030, "motion": 0}, {"start_time": 1300, "motion": 2}]`)
	}))
	mux.HandleFunc("/api/yard/recordings/1045/snapshot.jpg", inside(func(answer http.ResponseWriter, _ *http.Request) { _, _ = io.WriteString(answer, "picture") }))
	mux.HandleFunc("/live/mse/api/ws", inside(func(answer http.ResponseWriter, request *http.Request) {
		answer.Header().Set("Upgrade", "websocket")
		answer.Header().Set("Connection", "Upgrade")
		answer.WriteHeader(101)
		connection, both, err := http.NewResponseController(answer).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		defer connection.Close()
		hello := make([]byte, 6)
		_, _ = io.ReadFull(both, hello)
		text := make([]byte, hello[1]&127)
		_, _ = io.ReadFull(both, text)
		for at := range text {
			text[at] ^= hello[2+at%4]
		}
		if hello[0] != 0x81 || !strings.HasPrefix(string(text), `{"type":"mse"`) && !strings.Contains(string(text), `"value":"avc1`) {
			t.Errorf("%x %q", hello, text)
		}
		long := strings.Repeat("x", 300)
		_, _ = io.WriteString(connection, "\x81\x0e{\"type\":\"mse\"}"+"\x02\x03abc"+"\x89\x01p"+"\x80\x03def"+"\x82\x7e\x01\x2c"+long)
		pong := make([]byte, 7)
		_, _ = io.ReadFull(both, pong)
		if pong[0] != 0x8a || pong[6]^pong[2] != 'p' {
			t.Errorf("%x is no pong", pong)
		}
		_, _ = io.WriteString(connection, "\x88\x00")
	}))
	server := httptest.NewTLSServer(mux)
	t.Cleanup(server.Close)
	_, err := newFrigate(server.URL, "", nil, func(*Frigate) {}).profile()
	var untrusted Untrusted
	if !errors.As(err, &untrusted) {
		t.Fatal("an unknown certificate passed:", err)
	}
	return server, newFrigate(server.URL, untrusted.fingerprint, nil, func(*Frigate) {})
}

func signedIn(t *testing.T) *Frigate {
	_, frigate := startServer(t)
	if _, err := frigate.profile(); !errors.Is(err, errSignIn) {
		t.Fatal(err)
	}
	if frigate.login("ada", "wrong") == nil {
		t.Fatal("a wrong password passed")
	}
	if err := frigate.login("ada", "right"); err != nil {
		t.Fatal(err)
	}
	return frigate
}

func TestCameras(t *testing.T) {
	frigate := signedIn(t)
	cameras, err := frigate.cameras()
	if err != nil || len(cameras) != 3 || cameras[0].title != "Up there" || cameras[1].title != "Front door" || cameras[2].id != "yard" {
		t.Fatal(cameras, err)
	}
	if frigate.streamOf("front_door") != "front_main" || frigate.streamOf("yard") != "yard" || frigate.streamOf("attic") != "" {
		t.Fatal(frigate.streams)
	}
	moments, err := frigate.motion([]Camera{{id: "yard"}}, 0, 2000)
	if err != nil || len(moments) != 2 || moments[0].start != 1300 || moments[1].start != 1000 || *moments[1].end != 1090 {
		t.Fatal(moments, err)
	}
	if picture, err := frigate.picture(moments[1]); string(picture) != "picture" || err != nil {
		t.Fatal(string(picture), err)
	}
	if picture, err := frigate.picture(moments[0]); picture != nil || err != nil {
		t.Fatal(picture, err)
	}
}

func TestStream(t *testing.T) {
	frigate := signedIn(t)
	if _, err := frigate.cameras(); err != nil {
		t.Fatal(err)
	}
	relay, err := newRelay(func(ctx context.Context, camera string, write func([]byte) error) error {
		return frigate.stream(ctx, camera, write)
	})
	if err != nil {
		t.Fatal(err)
	}
	response, err := http.Get(relay.address("front_door"))
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	contents, err := io.ReadAll(bufio.NewReader(response.Body))
	if err != nil || response.Header.Get("Content-Type") != "video/mp4" || string(contents) != "abcdef"+strings.Repeat("x", 300) {
		t.Fatal(response.Status, string(contents), err)
	}
	start := relay.address("")
	response, err = http.Get(start[:len(start)-5] + "wrong/front_door")
	if err != nil {
		t.Fatal(err)
	}
	response.Body.Close()
	if response.StatusCode != 404 {
		t.Fatal(response.Status)
	}
}

func TestAddress(t *testing.T) {
	for typed, wanted := range map[string]string{
		"192.168.1.10:8971/": "https://192.168.1.10:8971", "frigate:5000": "http://frigate:5000", "https://x/base": "https://x/base", "https://": "", "ftp://x": "", "https://a@b": "", "x:99999": "",
	} {
		if address, err := serverAddress(typed); address != wanted || (err != nil) != (wanted == "") {
			t.Errorf("%q became %q, %v", typed, address, err)
		}
	}
}
