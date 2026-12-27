package main

import (
	"bytes"
	"encoding/hex"
	"encoding/json"
	"image/png"
	"net/http"
	"net/http/httptest"
	"slices"
	"testing"
)

func TestDecrypt(t *testing.T) {
	// Made by encrypt in phone.html, with the bytes 0 to 15 as key and as start.
	message, err := hex.DecodeString(encrypted)
	if err != nil {
		t.Fatal(err)
	}
	key := message[:16]
	contents, ok := decrypt(key, message)
	if !ok || string(contents) != `{"server":"photos.example.com","email":"a@example.com","password":"ü🙂"}` {
		t.Fatal(string(contents), ok)
	}
	message[20] ^= 1
	if _, ok := decrypt(key, message); ok {
		t.Fatal("a changed message passed")
	}
}

func TestCode(t *testing.T) {
	file, err := codePicture("http://192.168.100.100:65535/#0123456789012345678901")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := png.Decode(bytes.NewReader(file)); err != nil {
		t.Fatal(err)
	}
}

func TestPlaylist(t *testing.T) {
	library := []string{"a", "b", "c"}
	playlist := newPlaylist(func() ([]string, error) { return slices.Clone(library), nil })
	next := func(step int) string {
		photo, err := playlist.peek(step)
		if err != nil {
			t.Fatal(err)
		}
		if photo != "" {
			playlist.move(step)
		}
		return photo
	}
	if next(-1) != "" || next(1) != "a" || next(1) != "b" || next(-1) != "a" || next(1) != "b" || next(1) != "c" {
		t.Fatal("not in order")
	}
	if next(1) != "a" {
		t.Fatal("it has to begin again")
	}
	playlist.drop(-1)
	if next(-1) != "b" || next(1) != "a" {
		t.Fatal("c should be gone")
	}
}

func TestClient(t *testing.T) {
	current := version{2, 0}
	var asked string
	mux := http.NewServeMux()
	answer := func(value any) http.HandlerFunc {
		return func(writer http.ResponseWriter, request *http.Request) { _ = json.NewEncoder(writer).Encode(value) }
	}
	mux.HandleFunc("/api/server/ping", answer(map[string]string{"res": "pong"}))
	mux.HandleFunc("/api/server/version", func(writer http.ResponseWriter, request *http.Request) {
		answer(map[string]int{"major": current.Major, "minor": current.Minor})(writer, request)
	})
	mux.HandleFunc("POST /api/auth/login", func(writer http.ResponseWriter, request *http.Request) {
		var entered struct{ Email, Password string }
		if json.NewDecoder(request.Body).Decode(&entered) != nil || entered.Password != "right" {
			writer.WriteHeader(401)
			return
		}
		answer(map[string]string{"accessToken": "token", "name": "Ada"})(writer, request)
	})
	assets := []map[string]any{{"id": "1", "type": "IMAGE"}, {"id": "2", "type": "VIDEO"}, {"id": "3", "type": "IMAGE", "isTrashed": true}}
	mux.HandleFunc("GET /api/albums/x", func(writer http.ResponseWriter, request *http.Request) {
		asked = "album"
		answer(map[string]any{"assets": assets})(writer, request)
	})
	mux.HandleFunc("POST /api/search/random", func(writer http.ResponseWriter, request *http.Request) {
		var wanted map[string]any
		_ = json.NewDecoder(request.Body).Decode(&wanted)
		asked = "plain"
		if wanted["filter"] != nil {
			asked = "filter"
		}
		if request.Header.Get("Authorization") != "Bearer token" {
			t.Error("no token")
		}
		answer(assets)(writer, request)
	})
	mux.HandleFunc("/api/assets/1/thumbnail", func(writer http.ResponseWriter, _ *http.Request) { _, _ = writer.Write([]byte("\x89PNG…")) })
	mux.HandleFunc("/api/assets/2/thumbnail", func(writer http.ResponseWriter, _ *http.Request) {
		writer.WriteHeader(400)
		_, _ = writer.Write([]byte(`{"message": ["gone"]}`))
	})
	mux.HandleFunc("/api/assets/3/thumbnail", http.RedirectHandler("https://elsewhere.invalid", 302).ServeHTTP)
	server := httptest.NewServer(mux)
	defer server.Close()

	if _, _, err := logIn(Entered{Server: server.URL, Email: "a", Password: "wrong"}); err == nil || err.Error() != "The email address or the password is wrong." {
		t.Fatal(err)
	}
	// Without http://, as someone would type it.
	client, name, err := logIn(Entered{Server: server.URL[len("http://"):] + "/api/", Email: "a", Password: "right"})
	if err != nil || name != "Ada" || client.server != server.URL {
		t.Fatal(client, name, err)
	}
	for _, try := range []struct {
		version version
		way     string
	}{{version{2, 0}, "album"}, {version{3, 1}, "plain"}, {version{4, 0}, "filter"}} {
		current, client.known = try.version, nil
		photos, err := client.pick("x", false)
		if err != nil || !slices.Equal(photos, []string{"1"}) || asked != try.way {
			t.Error(try, photos, asked, err)
		}
	}
	if _, ending, err := client.picture("1"); ending != ".png" || err != nil {
		t.Error(ending, err)
	}
	if _, _, err := client.picture("2"); !is(err, missing) || err.Error() != "Immich says: gone (400)" {
		t.Error(err)
	}
	if _, _, err := client.picture("3"); err == nil {
		t.Error("it followed the redirect")
	}
}

const encrypted = "000102030405060708090a0b0c0d0e0f8322c71683b97d2bd816250744708b09aaf3a56e826e2f2e269f5517802d28fc3fb2b705ef7c431e1585b66dc4d00de462a81e688ed6f63987061831ff46b79b24395ecead1baebf2ca1866a5a754143e38fb33113250d5766c1e926b036167a091bb3e32b80b3a5636461"
