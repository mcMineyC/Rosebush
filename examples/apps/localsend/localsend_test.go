package main

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type watcher struct {
	answer func(bool) bool
	events chan string
}

func (watcher watcher) Ask(offer Summary, answer func(bool)) {
	watcher.events <- "ask " + strings.Join(offer.Names, ", ")
	if watcher.answer != nil {
		answer(watcher.answer(true))
	}
}
func (watcher watcher) Withdraw(_ Summary, reason string) { watcher.events <- "withdraw " + reason }
func (watcher watcher) Message(sender, text string)       { watcher.events <- sender + ": " + text }
func (watcher) Progress()                                 {}
func (watcher watcher) Finish(offer Summary, reason string) {
	watcher.events <- "finish " + strings.Join(offer.Done, ", ") + "|" + reason
}

func (watcher watcher) expect(t *testing.T, wanted string) {
	t.Helper()
	select {
	case event := <-watcher.events:
		if event != wanted {
			t.Fatalf("%q instead of %q", event, wanted)
		}
	case <-time.After(10 * time.Second):
		t.Fatalf("no %q", wanted)
	}
}

type sender struct {
	t      *testing.T
	client http.Client
	start  string
}

func (sender sender) post(ctx context.Context, path string, body io.Reader) (int, []byte) {
	request, err := http.NewRequestWithContext(ctx, "POST", sender.start+path, body)
	if err != nil {
		sender.t.Fatal(err)
	}
	response, err := sender.client.Do(request)
	if err != nil {
		return 0, nil
	}
	defer response.Body.Close()
	contents, err := io.ReadAll(response.Body)
	if err != nil {
		sender.t.Fatal(err)
	}
	return response.StatusCode, contents
}

func start(t *testing.T, answer func(bool) bool) (*Receiver, watcher, sender, string) {
	data, folder := t.TempDir(), filepath.Join(t.TempDir(), "with [brackets]")
	watcher := watcher{answer, make(chan string, 20)}
	receiver, listener, err := newReceiver(data, folder, "Test", watcher)
	if err != nil {
		t.Fatal(err)
	}
	go receiver.serve(listener)
	t.Cleanup(func() { listener.Close() })
	client := http.Client{Transport: &http.Transport{TLSClientConfig: &tls.Config{InsecureSkipVerify: true}}}
	port := listener.Addr().String()[strings.LastIndex(listener.Addr().String(), ":"):]
	return receiver, watcher, sender{t, client, "https://127.0.0.1" + port + api}, folder
}

const offered = `{"info": {"alias": "Phone\n", "port": 53317, "protocol": "https"}, "files": {
	"b": {"fileName": "../../.secret.txt", "size": 5, "fileType": "text/plain", "sha256": "SUM"},
	"a": {"fileName": "photo.png", "size": 3}}}`

func sum(text string) string {
	sum := sha256.Sum256([]byte(text))
	return hex.EncodeToString(sum[:])
}

func TestFiles(t *testing.T) {
	_, watcher, sender, folder := start(t, func(bool) bool { return true })
	ctx := context.Background()
	for round, wanted := range []string{"secret.txt", "secret (2).txt"} {
		status, answer := sender.post(ctx, "prepare-upload", strings.NewReader(strings.Replace(offered, "SUM", sum("hello"), 1)))
		var session session
		if status != 200 || json.Unmarshal(answer, &session) != nil || len(session.Files) != 2 {
			t.Fatal(status, string(answer))
		}
		watcher.expect(t, "ask secret.txt, photo.png")
		if status, _ := sender.post(ctx, "prepare-upload", strings.NewReader(offered)); status != 409 {
			t.Fatal("a second offer got", status)
		}
		upload := func(id, token, contents string) int {
			query := url.Values{"sessionId": {session.ID}, "fileId": {id}, "token": {token}}
			// Without the length, as LocalSend does.
			status, _ := sender.post(ctx, "upload?"+query.Encode(), io.MultiReader(strings.NewReader(contents)))
			return status
		}
		if status := upload("b", "wrong", "hello"); status != 403 {
			t.Fatal("a wrong token got", status)
		}
		if status := upload("b", session.Files["b"], "hallo"); status != 422 {
			t.Fatal("a damaged file got", status)
		}
		if status := upload("b", session.Files["b"], "hello"); status != 200 {
			t.Fatal("the file got", status)
		}
		contents, err := os.ReadFile(filepath.Join(folder, wanted))
		if err != nil || string(contents) != "hello" {
			t.Fatal(string(contents), err)
		}
		if round == 0 {
			if status := upload("a", session.Files["a"], "much longer"); status != 400 {
				t.Fatal("a file that is too long got", status)
			}
			watcher.expect(t, "finish secret.txt|1 of 2 did not arrive")
		} else {
			upload("a", session.Files["a"], "png")
			watcher.expect(t, "finish secret (2).txt, photo.png|")
		}
	}
	if left, _ := filepath.Glob(filepath.Join(escape(folder), ".*")); len(left) > 0 {
		t.Fatal("left behind:", left)
	}
}

func TestMessage(t *testing.T) {
	_, watcher, sender, _ := start(t, nil)
	message := `{"info": {"alias": "Phone"}, "files": {"1": {"fileName": "a.txt", "size": 2, "fileType": "text/plain", "preview": "Hi"}}}`
	if status, _ := sender.post(context.Background(), "prepare-upload", strings.NewReader(message)); status != 204 {
		t.Fatal(status)
	}
	watcher.expect(t, "Phone: Hi")
}

func TestSenderChangesTheirMind(t *testing.T) {
	receiver, watcher, sender, _ := start(t, nil)
	ctx, hangUp := context.WithCancel(context.Background())
	go func() {
		watcher.expect(t, "ask secret.txt, photo.png")
		hangUp()
	}()
	sender.post(ctx, "prepare-upload", strings.NewReader(offered))
	watcher.expect(t, "withdraw Cancelled by the sender")

	statuses := make(chan int)
	go func() {
		// The first one may need a moment to end.
		for {
			status, _ := sender.post(context.Background(), "prepare-upload", strings.NewReader(offered))
			if status != 409 {
				statuses <- status
				return
			}
		}
	}()
	watcher.expect(t, "ask secret.txt, photo.png")
	sender.post(context.Background(), "cancel", nil)
	watcher.expect(t, "withdraw Cancelled by the sender")
	if status := <-statuses; status != 403 || receiver.Transfer() != nil {
		t.Fatal(status)
	}
}

func TestStrangeRequests(t *testing.T) {
	_, _, sender, _ := start(t, nil)
	for _, body := range []string{"", "[]", "{}", `{"info": {"alias": "x"}, "files": {}}`, `{"info": {"alias": "x"}, "files": {"a": {"fileName": "x", "size": -1}}}`} {
		if status, _ := sender.post(context.Background(), "prepare-upload", bytes.NewReader([]byte(body))); status != 400 {
			t.Errorf("%q got %d", body, status)
		}
	}
	if status, _ := sender.post(context.Background(), "nothing", nil); status != 404 {
		t.Error(status)
	}
}

func TestNames(t *testing.T) {
	for sent, wanted := range map[string]string{
		`C:\a\b.txt`: "b.txt", "../..": "file", "": "file", ".hidden": "hidden", "a\u202e\nb.png": "ab.png", "e\u0301.jpg": "é.jpg",
		strings.Repeat("ü", 300) + ".jpeg": strings.Repeat("ü", 100) + ".jpeg",
	} {
		if name := fileName(sent); name != wanted {
			t.Errorf("%q became %q", sent, name)
		}
	}
}
