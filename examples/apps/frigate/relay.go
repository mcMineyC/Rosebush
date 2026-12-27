package main

import (
	"context"
	"crypto/rand"
	"errors"
	"log"
	"net"
	"net/http"
	"net/url"
	"strings"
)

// Relay hands the live streams of Frigate to the display. That plays videos from addresses, but it knows neither Frigate's
// session nor its certificate, and Frigate sends its streams through a web socket.
type Relay struct{ start string }

func newRelay(stream func(ctx context.Context, camera string, write func([]byte) error) error) (*Relay, error) {
	listener, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		return nil, err
	}
	// Other programs on this computer could ask as well, but they do not know this.
	secret := "/" + rand.Text() + "/"
	handle := func(answer http.ResponseWriter, request *http.Request) {
		path, ok := strings.CutPrefix(request.URL.EscapedPath(), secret)
		camera, err := url.PathUnescape(path)
		if !ok || err != nil || request.Method != http.MethodGet {
			http.NotFound(answer, request)
			return
		}
		begun := false
		sending := http.NewResponseController(answer)
		err = stream(request.Context(), camera, func(part []byte) error {
			if !begun {
				begun = true
				answer.Header().Set("Content-Type", "video/mp4")
			}
			if _, err := answer.Write(part); err != nil {
				return err
			}
			return sending.Flush()
		})
		var problem Problem
		if errors.As(err, &problem) && request.Context().Err() == nil {
			log.Printf("A stream ended: %v", problem)
		}
		// If it had begun, the end of the connection tells enough.
		if !begun {
			http.Error(answer, "There is no stream.", http.StatusBadGateway)
		}
	}
	go func() { log.Fatal(http.Serve(listener, http.HandlerFunc(handle))) }()
	return &Relay{"http://" + listener.Addr().String() + secret}, nil
}

func (relay *Relay) address(camera string) string { return relay.start + url.PathEscape(camera) }
