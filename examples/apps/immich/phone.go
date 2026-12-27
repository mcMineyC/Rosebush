package main

import (
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"encoding/json"
	"io"
	"log"
	"net"
	"net/http"
	"time"
)

// This file lets someone log in with a phone. The screen shows a QR code with the address of a small page that this serves.
//
// Browsers offer no encryption to a page without a certificate, so the page brings its own: the QR code has a key behind
// the "#", which browsers never send. What the phone sends is encrypted with that key, so nobody who listens in the network
// can read the password, and only someone who saw the screen can log in.

const maxBody = 20_000

// ownAddress is the one in the local network, or "" without one. This sends nothing.
func ownAddress() string {
	probe, err := net.Dial("udp4", "192.0.2.1:9")
	if err != nil {
		return ""
	}
	defer probe.Close()
	return probe.LocalAddr().(*net.UDPAddr).IP.String()
}

func mac(key []byte, parts ...[]byte) []byte {
	result := hmac.New(sha256.New, key)
	for _, part := range parts {
		result.Write(part)
	}
	return result.Sum(nil)
}

// decrypt opens a message: 16 bytes by chance, the contents, and 32 bytes that prove who wrote them. It returns false if the
// message is not from our page. The other half is encrypt in phone.html.
func decrypt(key, message []byte) ([]byte, bool) {
	if len(message) < 48 {
		return nil, false
	}
	signed, proof := message[:len(message)-32], message[len(message)-32:]
	if !hmac.Equal(proof, mac(mac(key, []byte("proof")), signed)) {
		return nil, false
	}
	start, contents := signed[:16], append([]byte{}, signed[16:]...)
	secret := mac(key, []byte("contents"))
	for at := 0; at < len(contents); at += 32 {
		stream := mac(secret, start, binary.BigEndian.AppendUint32(nil, uint32(at/32)))
		for place := at; place < min(at+32, len(contents)); place++ {
			contents[place] ^= stream[place-at]
		}
	}
	return contents, true
}

// Door is open from the start until close.
type Door struct {
	site, link string
	server     *http.Server
}

// newDoor calls logIn with what the person entered. That returns an error for them, or "".
func newDoor(address string, logIn func(*Door, Entered) string) (*Door, error) {
	listener, err := net.Listen("tcp4", net.JoinHostPort(address, "0"))
	if err != nil {
		return nil, err
	}
	key := make([]byte, 16)
	_, _ = rand.Read(key)
	door := &Door{site: "http://" + listener.Addr().String() + "/"}
	door.link = door.site + "#" + base64.RawURLEncoding.EncodeToString(key)
	pages := http.NewServeMux()
	pages.HandleFunc("GET /{$}", func(answer http.ResponseWriter, request *http.Request) {
		answer.Header().Set("Cache-Control", "no-store")
		answer.Header().Set("X-Frame-Options", "DENY")
		http.ServeFile(answer, request, "phone.html")
	})
	pages.HandleFunc("POST /{$}", func(answer http.ResponseWriter, request *http.Request) {
		if request.ContentLength < 0 || request.ContentLength > maxBody {
			http.Error(answer, "Too long", http.StatusBadRequest)
			return
		}
		contents, err := io.ReadAll(request.Body)
		if err != nil {
			return
		}
		problem := "Scan the code on the screen again."
		if message, err := base64.StdEncoding.DecodeString(string(contents)); err == nil {
			var entered Entered
			if text, ok := decrypt(key, message); ok && json.Unmarshal(text, &entered) == nil {
				problem = logIn(door, entered)
			}
		}
		answer.Header().Set("Content-Type", "application/json")
		answer.Header().Set("Cache-Control", "no-store")
		_ = json.NewEncoder(answer).Encode(map[string]string{"error": problem})
	})
	door.server = &http.Server{Handler: pages, ReadTimeout: 30 * time.Second, ErrorLog: log.New(io.Discard, "", 0)}
	go func() {
		if err := door.server.Serve(listener); err != http.ErrServerClosed {
			log.Printf("Phones cannot log in any more: %v", err)
		}
	}()
	return door, nil
}

// close lets answers that are on their way still arrive.
func (door *Door) close() {
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	if door.server.Shutdown(ctx) != nil {
		door.server.Close()
	}
}
