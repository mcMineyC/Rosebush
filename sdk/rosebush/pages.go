package rosebush

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
)

// Page is open for the browser of a phone.
type Page struct {
	Page    uint64 `json:"page"`
	Address string `json:"address"`
}

func (app *App) openPage(data Map) (Page, error) {
	var page Page
	result, err := app.Ask("open-page", data)
	if err == nil {
		err = json.Unmarshal(result, &page)
	}
	return page, err
}

// OpenPage opens an HTML file of the app's for browsers in the same network. Show the address with ShowCode or QRCode. What
// the page sends arrives as "page-message" events, and each needs AnswerPage or RefusePage. It closes when nobody has used it
// for so many minutes.
func (app *App) OpenPage(source string, minutes int) (Page, error) {
	return app.openPage(Map{"source": source, "minutes": minutes})
}

// AnswerPage gives the result to Rosebush.send or Rosebush.sendFile in the page. Move a file before you answer, or it is gone.
func (app *App) AnswerPage(event Event, result any) {
	app.Send("answer-page", Map{"call": event.Call, "result": result})
}

// RefusePage has the page show this to whoever uses it.
func (app *App) RefusePage(event Event, problem string) {
	app.Send("answer-page", Map{"call": event.Call, "error": problem})
}

// ClosePage closes it at once.
func (app *App) ClosePage(page Page) { app.Send("close-page", Map{"page": page.Page}) }

// FileRequest is what ReceiveFile asks for. All of it can be left out.
type FileRequest struct {
	Title, Text string
	// What the names end in, such as "mp3".
	Extensions []string
	// Where the file goes, usually Data.
	Folder string
	// Says what is wrong with the file, and then the phone can send another one.
	Check func(path string) error
}

// ReceiveFile shows a QR code for a page where a phone can send a file, and returns the path of that. The error is ErrClosed if
// someone closed the code.
func (app *App) ReceiveFile(request FileRequest) (string, error) {
	if request.Title == "" {
		request.Title = "Send a file"
	}
	if request.Folder == "" {
		request.Folder = Data
	}
	page, err := app.openPage(Map{"title": request.Title, "text": request.Text, "extensions": list(request.Extensions)})
	if err != nil {
		return "", err
	}
	events := newQueue()
	app.lock.Lock()
	app.pages[page.Page] = events.add
	app.lock.Unlock()
	ref, _ := app.expect(events.add)
	defer func() {
		app.lock.Lock()
		delete(app.pages, page.Page)
		app.lock.Unlock()
		if app.forget(ref) {
			app.CloseDialog()
		}
		app.ClosePage(page)
	}()
	app.write(Map{
		"type": "dialog", "ref": ref, "title": request.Title, "qr": page.Address, "buttons": []string{"Cancel"},
		"text": "Scan this with a phone in the same network, and choose a file there.",
	})
	for {
		event, _ := events.next()
		if event.Type == "failed" {
			return "", Refused(event.failed)
		}
		if event.Type != "page-message" {
			return "", ErrClosed
		}
		path, err := request.take(event.File)
		if err != nil {
			app.RefusePage(event, err.Error())
			continue
		}
		_, err = app.Ask("answer-page", Map{"call": event.Call, "result": nil})
		return path, err
	}
}

func (request FileRequest) take(file *PageFile) (string, error) {
	var ends []string
	for _, extension := range request.Extensions {
		ends = append(ends, "."+strings.ToLower(strings.TrimLeft(extension, ".")))
	}
	fits := len(ends) == 0
	for _, end := range ends {
		fits = fits || file != nil && strings.HasSuffix(strings.ToLower(file.Name), end)
	}
	if !fits {
		return "", Refused("This has to be one of these: " + strings.Join(ends, ", "))
	}
	if file == nil {
		return "", Refused("Choose a file.")
	}
	if request.Check != nil {
		if err := request.Check(file.Path); err != nil {
			return "", err
		}
	}
	if err := os.MkdirAll(request.Folder, 0o700); err != nil {
		return "", err
	}
	path := filepath.Join(request.Folder, FreeName(request.Folder, file.Name))
	return path, Move(file.Path, path)
}
