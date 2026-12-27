package main

import (
	"cmp"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"hash"
	"io"
	"log"
	"math"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"
	"unicode"

	"golang.org/x/text/unicode/norm"

	"github.com/mcMineyC/Rosebush/internal/ordered"
	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

// This file is the receiving half of the LocalSend protocol, version 2: https://github.com/localsend/protocol
// server.go has its connections, and discovery.go has how others find this device.

const (
	port    = 53317
	api     = "/api/localsend/v2/"
	version = "2.2"
	// Until a transfer without a byte is given up.
	stalled = time.Minute
	// How long a question stays on the screen.
	answerWithin = 2 * time.Minute
	// Bytes that always stay free. A full disk would stop Rosebush too.
	spare = 500 * 1000 * 1000
	// As in LocalSend. A longer text is a file.
	maxMessage = 16 * 1024
	// How often a sender may send a file that arrives damaged.
	attempts = 3
	// More than any disk has, and far from the end of the numbers.
	maxSize = 1 << 60
)

// Screen is what a Receiver calls, from goroutines of its own.
type Screen interface {
	// Someone wants to send files. The answer can come now or later.
	Ask(offer Summary, answer func(bool))
	// The question is over without an answer.
	Withdraw(offer Summary, reason string)
	// Someone sent a text.
	Message(sender, text string)
	// What Transfer returns has changed.
	Progress()
	// A transfer has ended. The reason is empty if nothing went wrong.
	Finish(offer Summary, reason string)
}

// Summary is an offer as it was at one moment.
type Summary struct {
	Sender, IP string
	// The names of all files, and of those that are here.
	Names, Done    []string
	Received, Size int64
}

// Problem is an answer that is not 200.
type Problem struct {
	status  int
	message string
}

func (problem Problem) Error() string { return problem.message }

// clean returns the text without line breaks and invisible characters, and at most so many bytes of it.
func clean(text string, limit int) string {
	text = strings.Map(func(letter rune) rune {
		if unicode.Is(unicode.C, letter) {
			return -1
		}
		return letter
	}, norm.NFC.String(strings.ToValidUTF8(text, "")))
	text = strings.TrimSpace(text)
	return strings.ToValidUTF8(text[:min(limit, len(text))], "")
}

// fileName is a safe name for a file whose sender may have sent any name, or a path.
func fileName(sent string) string {
	sent = strings.ReplaceAll(sent, `\`, "/")
	name := strings.TrimLeft(clean(sent[strings.LastIndex(sent, "/")+1:], 1000), ". ")
	end := filepath.Ext(name)
	return cmp.Or(clean(strings.TrimSuffix(name, end), 200), "file") + clean(end, 20)
}

type fileState int

const (
	waiting fileState = iota
	receiving
	done
	failed
)

type file struct {
	name, sha256, token string
	size, received      int64
	state               fileState
	attempts            int
}

// offer is what someone wants to send, from the question to the last file. The receiver's lock guards what changes.
type offer struct {
	id, sender, ip string
	// Where the sender itself listens.
	encrypted bool
	port      int
	files     []*file
	byID      map[string]*file
	size      int64
	// The text, if this is a message and not a file.
	message *string

	accepted bool
	// Closed when the sender takes the question back.
	withdrawn chan struct{}
	// When the last bytes came.
	seen time.Time
}

func whole(number json.Number) (int64, error) {
	value, err := number.Float64()
	if err != nil || math.IsNaN(value) || value < 0 || value > maxSize {
		return 0, fmt.Errorf("%q is not possible", number)
	}
	if exact, err := number.Int64(); err == nil {
		return exact, nil
	}
	return int64(value), nil
}

func newOffer(body []byte, ip string) (*offer, error) {
	var request struct {
		Info *struct {
			Alias    *string     `json:"alias"`
			Port     json.Number `json:"port"`
			Protocol string      `json:"protocol"`
		} `json:"info"`
		Files ordered.Map[struct {
			Name    *string     `json:"fileName"`
			Size    json.Number `json:"size"`
			Kind    string      `json:"fileType"`
			SHA256  string      `json:"sha256"`
			Preview any         `json:"preview"`
		}] `json:"files"`
	}
	if err := json.Unmarshal(body, &request); err != nil {
		return nil, err
	}
	if request.Info == nil || request.Info.Alias == nil || len(request.Files) == 0 {
		return nil, errors.New("no sender or no files")
	}
	result := &offer{
		id: rand.Text(), sender: cmp.Or(clean(*request.Info.Alias, 60), "Someone"), ip: ip, encrypted: request.Info.Protocol == "https", port: port,
		byID: map[string]*file{}, withdrawn: make(chan struct{}), seen: time.Now(),
	}
	if request.Info.Port != "" {
		given, err := whole(request.Info.Port)
		if err != nil || given > 65535 {
			return nil, errors.New("a port that is not possible")
		}
		result.port = cmp.Or(int(given), port)
	}
	for _, entry := range request.Files {
		about := entry.Value
		if about.Name == nil || result.byID[entry.Key] != nil {
			return nil, errors.New("a file without a name, or twice")
		}
		size, err := whole(about.Size)
		if err != nil {
			return nil, err
		}
		if result.size += size; result.size > maxSize {
			return nil, errors.New("too much")
		}
		next := &file{name: fileName(*about.Name), sha256: strings.ToLower(about.SHA256), token: rand.Text(), size: size}
		result.files = append(result.files, next)
		result.byID[entry.Key] = next
	}
	first := request.Files[0].Value
	if text, ok := first.Preview.(string); ok && len(request.Files) == 1 && strings.HasPrefix(first.Kind, "text") && len(text) <= maxMessage {
		result.message = &text
	}
	return result, nil
}

func (offer *offer) summary() Summary {
	result := Summary{Sender: offer.sender, IP: offer.ip, Size: offer.size}
	for _, file := range offer.files {
		result.Names = append(result.Names, file.name)
		result.Received += file.received
		if file.state == done {
			result.Done = append(result.Done, file.name)
		}
	}
	return result
}

// Receiver takes what others send. There is one offer at a time.
type Receiver struct {
	folder   string
	screen   Screen
	identity identity
	port     int

	lock  sync.Mutex
	name  string
	offer *offer
	// How many are still to be sent. Single ones get lost.
	announcements int
}

func newReceiver(data, folder, name string, screen Screen) (*Receiver, net.Listener, error) {
	if err := os.MkdirAll(folder, 0o755); err != nil {
		return nil, nil, err
	}
	left, err := filepath.Glob(filepath.Join(escape(folder), ".*.part"))
	if err != nil {
		return nil, nil, err
	}
	for _, path := range left {
		if err := os.Remove(path); err != nil {
			return nil, nil, err
		}
	}
	identity, err := loadIdentity(data)
	if err != nil {
		return nil, nil, err
	}
	listener, err := listen()
	if err != nil {
		return nil, nil, err
	}
	return &Receiver{folder: folder, screen: screen, identity: identity, name: name, port: listener.Addr().(*net.TCPAddr).Port}, listener, nil
}

// escape has filepath.Glob take a path as it is.
func escape(path string) string {
	return strings.NewReplacer(`\`, `\\`, "*", `\*`, "?", `\?`, "[", `\[`).Replace(path)
}

// Rename also tells the others.
func (receiver *Receiver) Rename(name string) {
	receiver.lock.Lock()
	defer receiver.lock.Unlock()
	receiver.name, receiver.announcements = name, 3
}

// Transfer is what arrives now, or nil.
func (receiver *Receiver) Transfer() *Summary {
	receiver.lock.Lock()
	defer receiver.lock.Unlock()
	if receiver.offer == nil || !receiver.offer.accepted {
		return nil
	}
	summary := receiver.offer.summary()
	return &summary
}

// Stop is for someone here who has had enough.
func (receiver *Receiver) Stop() {
	receiver.lock.Lock()
	offer := receiver.offer
	stoppable := offer != nil && offer.accepted
	receiver.lock.Unlock()
	if stoppable && receiver.end(offer, "Cancelled") {
		// If this fails, so does the next upload.
		go func() { _ = receiver.post(offer.ip, offer.port, offer.encrypted, "cancel?sessionId="+offer.id, nil) }()
	}
}

// end returns whether it had not ended before.
func (receiver *Receiver) end(offer *offer, reason string) bool {
	receiver.lock.Lock()
	if receiver.offer != offer {
		receiver.lock.Unlock()
		return false
	}
	receiver.offer = nil
	summary := offer.summary()
	receiver.lock.Unlock()
	receiver.screen.Finish(summary, reason)
	return true
}

func (receiver *Receiver) endStalled() {
	receiver.lock.Lock()
	offer := receiver.offer
	over := offer != nil && offer.accepted && time.Since(offer.seen) > stalled
	receiver.lock.Unlock()
	if over {
		receiver.end(offer, "The connection was lost")
	}
}

func free(folder string) (int64, error) {
	var disk syscall.Statfs_t
	if err := syscall.Statfs(folder, &disk); err != nil {
		return 0, err
	}
	return int64(disk.Bavail) * int64(disk.Bsize), nil
}

type session struct {
	ID    string            `json:"sessionId"`
	Files map[string]string `json:"files"`
}

// prepare returns the answer to an offer, or nil if there is nothing to send. The context ends when the sender hangs up.
func (receiver *Receiver) prepare(ctx context.Context, body []byte, ip string) (*session, error) {
	offer, err := newOffer(body, ip)
	if err != nil {
		return nil, Problem{400, fmt.Sprintf("Invalid body: %v", err)}
	}
	receiver.lock.Lock()
	if receiver.offer != nil {
		receiver.lock.Unlock()
		return nil, Problem{409, "Blocked by another session"}
	}
	if offer.message == nil {
		receiver.offer = offer
	}
	summary := offer.summary()
	receiver.lock.Unlock()
	if offer.message != nil {
		receiver.screen.Message(offer.sender, *offer.message)
		return nil, nil
	}
	err = receiver.mayCome(ctx, offer, summary)
	receiver.lock.Lock()
	if err != nil {
		receiver.offer = nil
		receiver.lock.Unlock()
		return nil, err
	}
	offer.accepted, offer.seen = true, time.Now()
	receiver.lock.Unlock()
	receiver.screen.Progress()
	answer := &session{offer.id, map[string]string{}}
	for id, file := range offer.byID {
		answer.Files[id] = file.token
	}
	return answer, nil
}

func (receiver *Receiver) mayCome(ctx context.Context, offer *offer, summary Summary) error {
	space, err := free(receiver.folder)
	if err != nil {
		return err
	}
	if offer.size+spare > space {
		receiver.screen.Withdraw(summary, "There is not enough space")
		return Problem{500, "Not enough space"}
	}
	answers := make(chan bool, 1)
	receiver.screen.Ask(summary, func(answer bool) {
		select {
		case answers <- answer:
		default:
		}
	})
	select {
	case yes := <-answers:
		if yes {
			return nil
		}
	case <-offer.withdrawn:
		receiver.screen.Withdraw(summary, "Cancelled by the sender")
	case <-ctx.Done():
		receiver.screen.Withdraw(summary, "Cancelled by the sender")
	case <-time.After(answerWithin):
		receiver.screen.Withdraw(summary, "Nobody answered")
	}
	return Problem{403, "Rejected"}
}

// upload takes one file.
func (receiver *Receiver) upload(query url.Values, ip string, body io.Reader) error {
	receiver.lock.Lock()
	offer := receiver.offer
	var file *file
	if offer != nil && offer.accepted && offer.id == query.Get("sessionId") && offer.ip == ip {
		file = offer.byID[query.Get("fileId")]
	}
	if file == nil || file.token != query.Get("token") || file.state != waiting {
		receiver.lock.Unlock()
		return Problem{403, "Invalid token or IP address"}
	}
	file.state, file.received = receiving, 0
	file.attempts++
	mayRepeat := file.attempts < attempts
	receiver.lock.Unlock()

	part := filepath.Join(receiver.folder, "."+file.token+".part")
	err := receiver.write(offer, file, part, body)

	receiver.lock.Lock()
	if err == nil && receiver.offer != offer {
		err = Problem{403, "Cancelled"}
	}
	if err == nil {
		file.name = FreeName(receiver.folder, file.name)
		err = os.Rename(part, filepath.Join(receiver.folder, file.name))
	}
	var problem Problem
	switch {
	case err == nil:
		file.state = done
	case errors.As(err, &problem) && problem.status == http.StatusUnprocessableEntity && mayRepeat:
		file.state = waiting
	default:
		file.state = failed
	}
	over, missing := true, 0
	for _, file := range offer.files {
		over = over && file.state >= done
		if file.state == failed {
			missing++
		}
	}
	receiver.lock.Unlock()
	if err != nil {
		os.Remove(part)
	}
	if over {
		reason := ""
		if missing > 0 {
			reason = fmt.Sprintf("%d of %d did not arrive", missing, len(offer.files))
		}
		receiver.end(offer, reason)
	}
	return err
}

func (receiver *Receiver) write(offer *offer, file *file, part string, body io.Reader) error {
	target, err := os.Create(part)
	if err != nil {
		return err
	}
	defer target.Close()
	checksum := sha256.New()
	block := make([]byte, 256*1024)
	for {
		length, err := body.Read(block)
		if length > 0 {
			if err := receiver.count(offer, file, length); err != nil {
				return err
			}
			if err := writeBoth(target, checksum, block[:length]); err != nil {
				return err
			}
			receiver.screen.Progress()
		}
		if err == io.EOF {
			break
		}
		if err != nil {
			return err
		}
	}
	// Only this goroutine changes it.
	if file.received != file.size {
		return Problem{400, "Shorter than announced"}
	}
	if file.sha256 != "" && file.sha256 != hex.EncodeToString(checksum.Sum(nil)) {
		return Problem{http.StatusUnprocessableEntity, "Checksum mismatch"}
	}
	return target.Close()
}

func writeBoth(target io.Writer, checksum hash.Hash, block []byte) error {
	checksum.Write(block)
	_, err := target.Write(block)
	return err
}

func (receiver *Receiver) count(offer *offer, file *file, length int) error {
	receiver.lock.Lock()
	defer receiver.lock.Unlock()
	if receiver.offer != offer {
		return Problem{403, "Cancelled"}
	}
	if file.received+int64(length) > file.size {
		return Problem{400, "Longer than announced"}
	}
	file.received += int64(length)
	offer.seen = time.Now()
	return nil
}

// cancel is for a sender who has had enough.
func (receiver *Receiver) cancel(query url.Values, ip string) {
	receiver.lock.Lock()
	offer := receiver.offer
	if offer == nil || offer.ip != ip {
		receiver.lock.Unlock()
		return
	}
	accepted := offer.accepted
	if !accepted {
		// The sender has no number for it yet.
		select {
		case <-offer.withdrawn:
		default:
			close(offer.withdrawn)
		}
	}
	receiver.lock.Unlock()
	if accepted && offer.id == query.Get("sessionId") {
		receiver.end(offer, "Cancelled by the sender")
	}
}

// Start lets others find this device and send to it.
func (receiver *Receiver) Start(listener net.Listener) {
	go func() { log.Fatal(receiver.serve(listener)) }()
	go receiver.discover()
}
