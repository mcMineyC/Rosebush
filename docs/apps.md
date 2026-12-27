# Apps

An app is a zip file with a manifest, an icon and one or more programs. Drop it into a folder, and Rosebush unpacks
it, asks for permission, starts its programs and keeps them running. The programs talk to Rosebush over a unix
socket, one JSON object per line, so they can be written in any language.

![An open app](apps.png)

- [Your first app](#your-first-app)
- [How it works](#how-it-works) and [how an app registers](#how-an-app-registers)
- [The manifest](#the-manifest) and [permissions](#permissions)
- [The connection](#the-connection), [requests](#requests) and [events](#events)
- [Views from the toolkit](#views-from-the-toolkit) and [views in Slint](#views-in-slint)
- [Widgets](#widgets), [settings](#settings), [times](#times), [files](#files), [pages for phones](#pages-for-phones), [entities](#entities-in-home-assistant), [voice commands](#voice-commands), [hardware](#hardware)
- [Other platforms](#other-platforms), [safety](#safety), [limits](#limits), [finding problems](#finding-problems)

## Your first app

It counts taps and remembers them. It is written in [Go](https://go.dev), like all apps here. Make a folder `counter` with two files.

`manifest.json`:

```json manifest
{
  "id": "dev.example.counter",
  "name": "Counter",
  "version": "1.0",
  "api": 1,
  "daemons": [
    {
      "name": "main",
      "run": {
        "linux-aarch64": ["bin/linux-aarch64/counter"],
        "linux-x86_64": ["bin/linux-x86_64/counter"],
        "macos-aarch64": ["bin/macos-aarch64/counter"],
        "macos-x86_64": ["bin/macos-x86_64/counter"]
      }
    }
  ],
  "permissions": ["entities"]
}
```

`main.go`:

```go counter
package main

import (
	"log"
	"strconv"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

func main() {
	app := Connect()
	count := 0
	if err := Load("count.json", &count); err != nil {
		log.Fatal(err)
	}
	show := func() {
		app.Show(Column(
			Card(Title("Taps"), Spacer(), Text(strconv.Itoa(count)).Style("display")).Color("primary-container").Grow(),
			Button("add", "Add one").Icon("mdi:plus"),
		))
		app.SetState("count", count)
	}
	app.On("input", func(event Event) {
		if event.ID == "add" {
			count++
			if err := Save("count.json", count); err != nil {
				log.Print(err)
			}
			show()
		}
	})
	if err := app.SetEntities(Entity{Kind: "sensor", ID: "count", Name: "Count", Icon: "mdi:counter"}); err != nil {
		log.Fatal(err)
	}
	show()
	app.Run()
}
```

Get the package `rosebush` and the tool that packs apps:

    cd counter
    go mod init counter
    go get github.com/mcMineyC/Rosebush/sdk/rosebush@main
    go install github.com/mcMineyC/Rosebush/tools/pack@main

Pack it and drop it:

    ~/go/bin/pack . ..
    cp ../dev.example.counter-1.0.zip ~/.local/share/rosebush/apps/drop/                        # this computer
    scp ../dev.example.counter-1.0.zip pi@raspberrypi.local:.local/share/rosebush/apps/drop/    # the Pi

A notification says that it is installed. Allow it in Settings, Apps, and open it from the Apps page. Home
Assistant has a new sensor "Counter Count" if the voice satellite is set up.

`pack` builds the program for every platform in the manifest, on any of them, and puts it where the manifest says. With `-platforms linux-aarch64` it builds only
for the Pi. Everything else in the folder goes into the zip too, except the Go sources and hidden files. Any other way
to make a zip works too, as long as `manifest.json` is at the top or in the only folder at the top.

[examples/apps/plant](../examples/apps/plant) is a bigger example. It has a page, a widget from the toolkit, a widget in Slint,
four entities, voice commands, a dialog, speech both ways and notifications. In the folder of this repository:

    go run ./tools/pack examples/apps/plant ~/.local/share/rosebush/apps/drop/

[examples/apps/alarm](../examples/apps/alarm) is an alarm clock: its page is a Slint file, it keeps time by itself, plays a sound it made, and asks a question on the
screen that Home Assistant can answer too.

[examples/apps/localsend](../examples/apps/localsend) receives files and messages from [LocalSend](https://localsend.org) on phones and computers in the same network. It
is a server on port 53317 of its own, asks before it takes anything, and shows the pictures and texts that arrive. They lie in `LocalSend` in the [shared folder](#files), where other apps and Settings find them.

[examples/apps/frigate](../examples/apps/frigate) shows the cameras of a [Frigate](https://frigate.video) server and its events. One camera is a [live video](#videos):
the app signs in to the server and hands the stream on at an address of its own. All cameras together are pictures, files that it writes again every second under
the same name, only while someone looks.

[examples/apps/immich](../examples/apps/immich) is a photo frame for [Immich](https://immich.app) 2 and newer. It fades between photos in a Slint file, and someone can log in with a phone: the screen shows a
QR code for a small page that the app serves. A tap on the photo shows the next one, and one on its left third the one before. The rest is in Settings, Photo frame.

## How it works

    app's programs  <-- run/apps.sock -->  rosebush (service)  <-- run/rosebush.sock -->  rosebud (display)
                                                 |
                                                 +-- Home Assistant, speaker, microphone

- `rosebush` hosts the apps (`daemon/src/apps/`): it installs them, supervises their programs, checks permissions and
  passes everything on. Apps run even when the display does not.
- `rosebud` draws them (`src/apps.rs`, `src/layout.rs`, `src/embed.rs`). An app never draws by itself. It describes its views as
  data, or brings Slint files that the display runs.
- The messages are defined in `protocol/src/apps.rs`.

Everything lies in the folder `apps` of the data folder, readable only by the user of the service. The data folder is
`~/.local/share/rosebush` unless Settings, Storage names another one:

| Path | What is in it |
| --- | --- |
| `drop/` | Put zip files here. |
| `installed/<id>/` | The unpacked app. Replaced by every update, so do not write here. |
| `data/<id>/` | The app's own files. They survive updates and go when the app is uninstalled. |
| `archive/<id>-<version>.zip` | The zip files that were installed. |
| `apps.json` | What the person allowed, stopped and hid. |
| `toolkit/` | Rosebush's own Slint files, for the Slint views of apps. |

Beside `apps` is the folder `files`, which all apps share. See [files](#files).

## How an app registers

There is no call to register. Dropping the zip is all, and the manifest says the rest.

1. **Drop.** Rosebush looks into `drop/` every second and takes a zip whose size and time have not changed since the last look. For
   slow copies, use another name first and rename the file when it is complete.
2. **Check.** It unpacks the zip beside the installed apps and checks the manifest. If anything is wrong, a notification says what, the
   zip becomes `*.zip.failed`, and an installed version stays as it was.
3. **Install.** An older version with the same `id` is stopped and replaced. Its data stays.
4. **Review.** A new app waits in Settings, Apps with its permissions until someone taps Allow. An update goes on by itself unless it
   wants a permission that nobody has allowed yet.
5. **Start.** Rosebush starts every program under `daemons`, now and whenever the service starts. The working folder is the
   app's own, and the environment has only these besides `PATH`, `LANG`, `LC_ALL`, `TZ` and `TMPDIR`:

   | Variable | |
   | --- | --- |
   | `ROSEBUSH_SOCKET` | The unix socket to connect to. |
   | `ROSEBUSH_TOKEN` | Proves which app this is. New with every start of the app. |
   | `ROSEBUSH_DATA`, `HOME` | The folder for the app's own files. |
   | `ROSEBUSH_FILES` | The folder that all apps share. |
   | `ROSEBUSH_APP` | The app's `id`. |

6. **Hello.** The program connects and sends its token within ten seconds. Rosebush answers with `welcome`, then with an `opened` for each of the
   app's views that someone sees right now. With a wrong token, it closes the connection.
7. **Work.** The app sends `set-entities`, `show` and whatever else it needs, and receives events.

The whole conversation of the counter, as it goes over the socket (`>` from the app):

    > {"type":"hello","token":"5f0c…"}
    < {"type":"welcome","api":1,"permissions":["entities"],"volumes":{"media":60,"assistant":70,"notification":50},"format":{"use-24-hour":false,"week-starts-on-monday":false}}
    > {"type":"set-entities","ref":1,"entities":[{"type":"sensor","id":"count","name":"Count","icon":"mdi:counter"}]}
    < {"type":"done","ref":1,"result":null}
    > {"type":"show","view":"main","root":{"type":"column","children":[…]}}
    > {"type":"set-state","entity":"count","state":0}
    < {"type":"opened","view":"main","width":872.0,"height":436.0}
    < {"type":"input","view":"main","id":"add","value":null}
    > {"type":"show","view":"main","root":{"type":"column","children":[…]}}
    > {"type":"set-state","entity":"count","state":1}

### Running, stopping and crashing

- A program that ends with 0 has finished and is not started again. After any other end, Rosebush starts it again after 1, 2, 4, 8 and
  16 seconds. The sixth failure in a row makes the app "crashed". A program that ran for two minutes starts with a clean record.
- To stop a program, Rosebush sends `SIGTERM` to it and all that it started, and `SIGKILL` three seconds later.
- "Force stop" in Settings lasts until someone starts or opens the app. Opening an app also starts a stopped or crashed one.
- When its last connection ends, an app's views disappear, its sound stops, its dialog closes, and its entities have no state.
- Several programs of one app each connect with the same token. All of them receive all events, and answers go to the one that asked.

## The manifest

`manifest.json`, with everything it can have:

```json manifest
{
  "id": "dev.example.lamp",
  "name": "Lamp",
  "version": "1.4.2",
  "api": 1,
  "description": "Turns a USB lamp into a light for the whole house.",
  "icon": "icon.png",
  "daemons": [
    {
      "name": "driver",
      "run": {
        "linux-aarch64": ["bin/driver-arm64", "--fast"],
        "linux-x86_64": ["bin/driver-x64", "--fast"]
      }
    },
    { "name": "screen", "run": { "any": ["sh", "screen.sh"] } }
  ],
  "permissions": ["home", "hardware"],
  "widgets": [{ "id": "dimmer", "name": "Dimmer", "size": "medium" }],
  "views": { "dimmer": { "file": "ui/dimmer.slint", "component": "Dimmer" } },
  "display": { "full-screen": false, "title-bar": true },
  "alarms": false
}
```

| Field | | |
| --- | --- | --- |
| `id` | required | Who the app is, for ever. 2 to 64 small letters, digits, `.`, `-` and `_`, starting with a letter. A domain in reverse avoids clashes. |
| `name`, `version` | required | Shown to people. Versions are not compared: whatever is dropped last wins. |
| `api` | required | `1`. Goes up only when older apps would break. |
| `description` | | One sentence for Settings. |
| `icon` | | PNG, JPEG or WebP in the zip. Square, 192 pixels or more. Rosebush rounds the corners. |
| `daemons` | required | At least one. `name` is for the log. |
| `daemons[].run` | required | The program and its arguments for each platform, or `any`. Platforms are `linux-aarch64` (the Pi), `linux-x86_64`, `macos-x86_64`, `macos-aarch64`. The program is a file in the zip, or a command of the system such as `sh`. If a daemon has nothing for this computer, the app is "not made for this device". |
| `permissions` | | See below. |
| `widgets` | | `id` like above, but not `main` or `settings`. `size` is `small`, `medium` or `large`. |
| `views` | | Which views are Slint files: `main` or the id of a widget. All others come from `show`. |
| `display` | | How `main` is shown. With `"full-screen": true` it fills the screen as soon as someone opens the app. With `"title-bar": false` it also gets the room of the bar with its name. Without this field, neither. See below. |
| `alarms` | | `true` for an alarm clock. While it runs, it gets [Rosebush's own voice commands](#commands-for-an-alarm-clock) for alarms. |

An app without a title bar shows it for four seconds after it opens, and again when someone touches the upper edge. So the upper 28 pixels of `main` belong to Rosebush:
put nothing there that someone has to tap. The button in the bar still switches between the page and the whole screen. The sizes of `main` are

| | With title bar | Without |
| --- | --- | --- |
| On the page | 872 × 436 | 872 × 492 |
| Full screen | 1024 × 536 | 1024 × 600 |

A person can make any running app the place that the display returns to by itself, in Settings, Display.

### Permissions

The person sees them before the app starts. A request without its permission fails.

| Permission | Allows |
| --- | --- |
| `home` | `watch-states`, `call-service` |
| `entities` | `set-entities`, `set-state` |
| `audio` | `play`, `control-playback`, `now-playing`, `speak`, and the sound of [videos](#videos) |
| `volume` | `set-volumes` |
| `microphone` | `transcribe` |
| `voice-commands` | `set-voice-commands` |
| `notifications` | `notify`, `clear-notification` |
| `hardware` | Nothing by itself. Tells the person that the app uses USB, GPIO and the like. |
| `network` | `open-page`. Also tells the person that the app uses the network. |

`show`, `set-properties`, `get-volumes`, `dialog` and `close-dialog` need none.

## The connection

- A unix stream socket. UTF-8, one JSON object per line, with a `type`. Unknown fields are ignored, so watch your spelling.
- Any request can carry a `ref`, which can be any JSON value. Then exactly one `done` or `failed` with the same `ref` follows.
  Without a `ref`, only failures come back, with `"ref": null`.
- Answers can come in another order than the requests. `dialog`, `transcribe`, `speak`, `play` and `call-service` take their time.
- Keep reading. An app that lets 512 messages pile up is disconnected.

The Go package wraps this: `app.Send(type, …)` sends, `app.Ask(type, …)` waits for the result or returns an error of the type
`Refused`, and `app.On(type, …)` handles events. Every request also has a method of its own. Handlers run one after another in
the goroutine that called `app.Run()`, and they may wait for answers. The examples leave out the errors.

## Requests

### hello

```json
{"type": "hello", "token": "5f0c0b6e"}
```

Must be the first line. `Connect()` does it.

### show

```json
{"type": "show", "view": "main", "root": {"type": "text", "text": "Hello", "style": "headline"}}
```

Replaces the whole view. `view` is `main`, which is also what it is when left out, `settings`, or the id of a widget. `root` is described under
[Views from the toolkit](#views-from-the-toolkit). Show a view whenever it changes, whether or not someone looks. Rosebush passes on the
latest one 20 times a second at most. Go: `app.Show(root)` or `app.ShowView("dimmer", root)`

### set-properties

```json
{"type": "set-properties", "global": "State", "values": {"moisture": 47, "pumping": false}}
```

Sets properties in the app's Slint files. See [Views in Slint](#views-in-slint). Go: `app.SetProperties("State", Map{"moisture": 47})`

### watch-states

```json
{"type": "watch-states", "entities": ["light.desk", "sensor.*"]}
```

Asks for Home Assistant's states, and replaces an earlier list. They arrive as `states`, first all that match and then every change.
A name can end in `*`. Go: `app.Watch("light.desk", "sensor.*")`, then `app.State("light.desk")`

### call-service

```json
{"type": "call-service", "ref": 2, "domain": "light", "service": "turn_on", "data": {"entity_id": "light.desk", "brightness_pct": 40}}
```

Performs an action in Home Assistant, on the real home. The result is the list of states that changed.
Go: `app.Call("light.turn_on", Map{"entity_id": "light.desk", "brightness_pct": 40})`

### play

```json
{"type": "play", "ref": 3, "source": "sounds/rain.mp3", "title": "Rain", "artist": "Plant", "album": "", "cover": "rain.png"}
```

Plays MP3, WAV, FLAC and the like through the speaker at the media volume, and shows it on the Media page. `source` and `cover` are files of the app, shared files or
http addresses. The file is loaded completely first, so endless streams do not work. Other music pauses. Done when it starts.
With `"repeat": true`, the sound plays over and over until something stops it.

How it goes on arrives as `playback`. Go: `app.Play(Track{Source: "sounds/rain.mp3", Title: "Rain"})`

### control-playback

```json
{"type": "control-playback", "command": "pause"}
```

`play`, `pause` or `stop`, for what `play` started. Go: `app.Pause()`, `app.Resume()`, `app.Stop()`

### now-playing

```json
{"type": "now-playing", "track": {"title": "Blue Train", "artist": "John Coltrane", "album": "Blue Train", "cover": "train.jpg", "playing": true, "position": 12.5, "length": 643}}
```

For an app whose sound does not go through Rosebush, such as a radio on USB. The Media page shows the track, and its buttons arrive as
`playback-command`. Times are in seconds. The position runs on by itself, so send this only when something changes.
`"track": null` ends it. Go: `app.NowPlaying(&Track{Title: "Blue Train", Length: 643})` and `app.NowPlaying(nil)`

### get-volumes

```json
{"type": "get-volumes", "ref": 4}
```

The result is `{"media": 60, "assistant": 70, "notification": 50}`, in percent. `welcome` and `volumes` bring them anyway: `app.volumes`

### set-volumes

```json
{"type": "set-volumes", "ref": 5, "media": 30}
```

Those left out stay. The result is what they are now. Go: `app.SetVolumes(Map{"media": 30})`

### speak

```json
{"type": "speak", "ref": 6, "text": "The washing is done."}
```

Says it with the voice of Home Assistant's preferred assistant. Done when it starts. Fails while someone talks with the assistant.
Go: `app.Speak("The washing is done.")`

### transcribe

```json
{"type": "transcribe", "ref": 7}
```

Opens the microphone for one sentence, with the usual listening screen, and has Home Assistant's preferred assistant write it down. The result is
`{"text": "water the plant"}`, empty if nobody spoke. Fails when someone cancels. Go: `app.Transcribe()`

### set-voice-commands

```json
{"type": "set-voice-commands", "ref": 15, "sentences": "[Water]\nwater the $plant{plant}", "slots": {"plant": ["basil", "mint"]}, "strip": true}
```

Takes these sentences from the assistant, in place of all earlier ones of the app. `slots` and `strip` can be left out. If there is a mistake, it fails with the
number of the line, and the earlier ones stay. See [Voice commands](#voice-commands).
Go: `app.SetVoiceCommands("[Water]\nwater the $plant{plant}", map[string][]string{"plant": {"basil", "mint"}}, true)`

### notify

```json
{"type": "notify", "title": "Basil", "message": "It needs water.", "tag": "dry"}
```

Shows a notification, with the sound and Do Not Disturb of all others. Without a `title`, it has the name of the app.
One with the same `tag` replaces the earlier one. Go: `app.Notify("It needs water.", "Basil", "dry")`

### clear-notification

```json
{"type": "clear-notification", "tag": "dry"}
```

Go: `app.ClearNotification("dry")`

### dialog

```json
{"type": "dialog", "ref": 8, "title": "Rename the plant", "text": "It is Basil now.", "buttons": ["Save", "Keep"], "field": {"label": "Name", "value": "Basil", "password": false}}
```

Asks something above everything else. Up to three buttons, "OK" if there are none. The first is the main one. `field` is optional
and brings up the keyboard. The result is `{"button": "Save", "text": "Mint"}`, and `button` is empty when someone closed it. An app has
one dialog at a time: a new one closes the old. Go: `app.Dialog("Sure?", "", "Yes", "No")` returns the button,
`app.Input(Question{Title: "Rename the plant", Label: "Name"})` the text, or `ErrClosed`.

```json
{"type": "dialog", "ref": 9, "title": "Select time", "time": {"hour": 7, "minute": 0}}
```

With `time`, it asks for a time instead, as Android does: on the face of a clock or with the keyboard, with 12 or 24 hours as the person wants. Hours go from 0 to 23, and the `text` of
the result is like `"07:05"`. Go: `app.PickTime("Select time", 7, 0)` returns the hour and the minute, or `ErrClosed`.

```json
{"type": "dialog", "ref": 10, "title": "Music", "file": {"extensions": ["mp3", "flac"]}}
```

With `file`, it asks for a file on this computer, starting in the shared folder. `text` in the result is the whole path. Without
`extensions`, it offers all files. The file may be on a disk that is gone later, so copy what you need. Go:
`app.PickFile("Music", "mp3", "flac")` returns the path, or `ErrClosed`.

```json
{"type": "dialog", "ref": 11, "title": "7:00", "text": "Work", "buttons": ["Stop", "Snooze"], "alert": true}
```

With `alert`, it fills the whole screen and comes before all other dialogs. Only its buttons close it. Use it for what cannot wait, such as an alarm.
Go: `app.Alert("7:00", "Work", "Stop", "Snooze")` returns the button, or `""` if the dialog was closed in another way, for example because the display stopped.

```json
{"type": "dialog", "ref": 12, "title": "Guest network", "text": "Scan this to join.", "buttons": ["Close"], "qr": "WIFI:T:WPA;S:Guests;P:welcome;;"}
```

With `qr`, it shows this text or address as a QR code, up to 600 bytes. Go: `app.ShowCode("Guest network", "WIFI:T:WPA;S:Guests;P:welcome;;", "")`

### close-dialog

```json
{"type": "close-dialog"}
```

Closes the app's dialog. Whoever waits for its answer gets an empty `button`. Go: `app.CloseDialog()`

### open-page

```json
{"type": "open-page", "ref": 13, "source": "web/index.html", "minutes": 10}
```

Opens a page for the browser of a phone. The result is `{"page": 1, "address": "http://192.168.1.20:8125/5f0c0b6e/"}`. See [Pages for phones](#pages-for-phones).
Go: `app.OpenPage("web/index.html", 10)`

```json
{"type": "open-page", "ref": 14, "title": "A picture", "text": "For the frame.", "extensions": ["png", "jpg"]}
```

Without `source`, it is Rosebush's own page, which sends one file at a time. Go: `app.ReceiveFile(FileRequest{Title: "A picture", Extensions: []string{"png", "jpg"}})` does all of it.

### close-page

```json
{"type": "close-page", "page": 1}
```

Go: `app.ClosePage(page)`, with what `OpenPage` returned.

### answer-page

```json
{"type": "answer-page", "call": 7, "result": {"count": 3}}
{"type": "answer-page", "call": 8, "error": "That is on the list already."}
```

Answers a `page-message`. Go: `app.AnswerPage(event, Map{"count": 3})` and `app.RefusePage(event, "That is on the list already.")`

### set-entities

```json
{"type": "set-entities", "ref": 9, "entities": [{"type": "number", "id": "target", "name": "Target", "icon": "mdi:water-percent", "unit": "%", "min": 5, "max": 95, "step": 1, "state": 40}]}
```

All of the app's entities at once. See [Entities](#entities-in-home-assistant). Go: `app.SetEntities(Entity{Kind: "number", ID: "target", Name: "Target", Min: 5, Max: 95})`

### set-state

```json
{"type": "set-state", "entity": "target", "state": 45}
```

`null` means unknown. Go: `app.SetState("target", 45)`

## Events

```json
{"type": "welcome", "api": 1, "permissions": ["home"], "volumes": {"media": 60, "assistant": 70, "notification": 50}, "format": {"use-24-hour": true, "week-starts-on-monday": false}}
{"type": "opened", "view": "main", "width": 872, "height": 436}
{"type": "closed", "view": "main"}
{"type": "input", "view": "main", "id": "target", "value": 45}
{"type": "states", "states": [{"entity_id": "light.desk", "state": "on", "attributes": {"brightness": 102}}]}
{"type": "playback", "state": "paused"}
{"type": "playback-command", "command": "next"}
{"type": "volumes", "media": 30, "assistant": 70, "notification": 50}
{"type": "format", "use-24-hour": true, "week-starts-on-monday": true}
{"type": "entity-command", "entity": "target", "value": 45}
{"type": "voice-command", "intent": "Water", "text": "water the basil", "heard": "Please water the basil.", "slots": {"plant": "basil"}}
{"type": "page-message", "page": 1, "call": 7, "data": {"add": "Milk"}}
{"type": "page-message", "page": 1, "call": 8, "file": {"name": "cat.png", "path": "/home/pi/.local/share/rosebush/apps/data/dev.example.list/.incoming/5f0c", "size": 48211}}
{"type": "page-closed", "page": 1}
{"type": "done", "ref": 5, "result": {"media": 30, "assistant": 70, "notification": 50}}
{"type": "failed", "ref": 2, "error": "light.turn_on failed: 400 Bad Request"}
```

| Event | When |
| --- | --- |
| `welcome` | The answer to `hello`. |
| `opened`, `closed` | Someone starts or stops seeing a view. `opened` comes again when its size changes, for example in full screen. Use them to save work. |
| `input` | Someone used a part. What `value` is depends on the part, see below. |
| `states` | Home Assistant's states, as Home Assistant writes them. `state` is `null` when the entity is gone. |
| `playback` | A sound from `play` is `playing`, `paused` or `stopped`. It also stops when other music starts. |
| `playback-command` | Someone used the player's buttons for a track from `now-playing`: `"play"`, `"pause"`, `"stop"`, `"next"`, `"previous"` or `{"seek": 90.5}`. Also `"pause"` when other music starts. Afterwards the app is no longer what plays. |
| `volumes` | Someone changed them. |
| `format` | Someone changed how times are written. See [Times](#times). |
| `entity-command` | Home Assistant changed an entity. Do it, then confirm with `set-state`. |
| `voice-command` | Someone said one of the app's sentences to the assistant. See [Voice commands](#voice-commands). |
| `page-message` | A page for phones sent something, and waits for `answer-page`. |
| `page-closed` | Nobody has used a page for its `minutes`, so it is gone. |
| `done`, `failed` | The answers to requests. |

Go hands every event to the functions of `app.On("…", …)` as an `Event`, except the answers to `app.Ask`.

## Views from the toolkit

A view is a tree of parts. Rosebush draws them with its own components, so they have its type, colours and shapes, follow its theme,
and work with its keyboard. There are no colours, fonts or positions to choose, only roles and structure.

```json
{"type": "column", "children": [
  {"type": "row", "grow": 1, "children": [
    {"type": "card", "color": "primary-container", "children": [
      {"type": "text", "text": "Basil", "style": "title"},
      {"type": "spacer"},
      {"type": "text", "text": "47%", "style": "display"}
    ]},
    {"type": "tile", "id": "water", "text": "Water", "detail": "Tap to start", "icon": "mdi:watering-can"}
  ]},
  {"type": "choice", "id": "mode", "options": ["Off", "By itself"], "text": "Off"}
]}
```

The same in Go:

```go
Column(
	Row(
		Card(Title("Basil"), Spacer(), Text("47%").Style("display")).Color("primary-container"),
		Tile("water", "Water", "Tap to start").Icon("mdi:watering-can"),
	).Grow(),
	Choice("mode", []string{"Off", "By itself"}, "Off"),
)
```

### Parts

| `type` | Fields besides the common ones | `value` of its `input` |
| --- | --- | --- |
| `column`, `row` | `children`, `gap` (12) | |
| `grid` | `children`, `columns` (2), `gap` | |
| `card` | `children`, `gap`. A column on a rounded surface. | `null`, if it has an `id` |
| `spacer` | Takes the space that is left. | |
| `divider` | | |
| `text` | `text`, `style`: `display`, `headline`, `title`, `body` (usual) or `label` | |
| `icon` | `icon` | |
| `image` | `src`, `style`: rounded and whole (usual), `cover` to fill its place, or `plain` for square corners | `null`, if it has an `id` |
| `video` | `src`, `controls`, `playing`, `muted`, `position`, `repeat`, `live`, `style` as for `image`. See [Videos](#videos). | what happened to it, or `null` for a tap |
| `qr-code` | `text` is what is in it, such as an address. Square and 200 wide unless `width` or `height` says otherwise. | |
| `button` | `text`, `icon`, `style`: `filled` (usual), `tonal`, `outlined` or `text` | `null` |
| `icon-button` | `icon`, `style`: `tonal` (usual) and those of buttons | `null` |
| `switch` | `text`, `detail`, `on` | `true` or `false` |
| `slider` | `value`, `min` (0), `max` (100) | the number, on release |
| `text-field` | `detail` is the label, `text` what is in it. `style`: `password` | the text, once confirmed |
| `choice` | `options`, `text` is the chosen one | the option |
| `tile` | `text`, `detail`, `icon`, `on` | `null` |
| `level-tile` | `text`, `icon`, `value`, `on`. Drag for the level, tap to switch. | a number, or `true` or `false` |
| `list-item` | `text`, `detail`, `icon` | `null` |
| `progress` | `value` from 0 to 100, or none while it is unknown. `style`: `circle` | |

All parts also have:

- `id`: comes back in `input`. Everything that someone can use needs one, unique in its view.
- `color`: a role. On cards, tiles, list items and filled or tonal buttons it is the surface, and what stands on it gets the matching colour by itself. Otherwise it
  is the colour of the part. Roles: `primary`, `secondary`, `tertiary`, `error`, each also with `-container`, `on-` or both,
  `surface`, `surface-container-low`, `surface-container`, `surface-container-high`, `surface-container-highest`, `on-surface`, `on-surface-variant`, `outline`, `outline-variant`.
- `width`, `height`: usually best left out. The units are the same as in `opened`.
- `grow`: its share of the space that is left over in its row or column.
- `align`: `start`, `center` or `end`. For the contents of a row or column, or for a text.
- `disabled`

Icons have Home Assistant's names, such as `mdi:leaf`, or Material Symbols with `m3o:`, `m3of:` and the like. Pictures are PNG, JPEG or WebP files
in the app's folder or its data folder. A picture with the same name is read again when the file has changed and the view is shown.

### How it is laid out

- A column makes its children as wide as itself, except icons, buttons and circles. With `align`, they are as wide as they need to be.
- A row gives what is left over to cards, columns, tiles, videos, sliders, text fields and list items in equal parts, and centres the others vertically.
- A view fills its place, and scrolls when it is too long. In a widget, a `card` as the root is the widget itself.
- What someone changes is shown at once. The next `show` decides what stays, so send one after every `input`.

### Videos

A video needs an `id`. Without `controls`, there is only the picture:

```json
{"type": "video", "id": "clip", "src": "clip.mp4", "repeat": true, "muted": true}
```

`controls` names what people can do. They appear in a bar at the bottom, which goes after four seconds and comes back with a tap:

```json
{"type": "video", "id": "film", "src": "film.mp4", "grow": 1, "controls": ["play", "seek", "time", "sound", "full-screen"]}
```

| Control | |
| --- | --- |
| `play` | Pauses and goes on. After the end, it starts again. |
| `seek` | A bar for the position. Not for live streams, or while the length is unknown. |
| `time` | The position and the length, or "Live". |
| `sound` | Mutes and unmutes. |
| `full-screen` | Fills the screen, and goes back. |

In Go, `Controls` has them all. `With` sets whatever has no method of its own:

```go
Video("film", "film.mp4", Controls...).Grow()
Video("door", "rtsp://192.168.1.20/stream", "sound", "full-screen").With("live", true).With("muted", true)
```

- `src` is a file, as for a picture, or an address with `http`, `https`, `rtsp` or `rtsps`. If a stream needs more than an address, such as a session, the app can
  serve it itself at `http://127.0.0.1` and a port of its own, as the Frigate app does. A password in an address is visible to other users of the computer in the list of processes.
- `playing` (`true`), `muted` (`false`) and `position` in seconds (0) say how it starts. Later they only count when they differ from the `show` before, so showing the view again
  does not undo what someone did with the controls. To pause a video that someone may have started again, send `true` and then `false`.
- `repeat` starts it again at the end.
- `live` is for streams that go on now. They are shown with as little delay as possible, and are connected again when they break off. What was missed during a pause is gone.
- The height is 9/16 of the width unless `height` or `grow` says otherwise.

The app hears an `input` with the `id` of the video when it plays, pauses, ends or fails, and when someone mutes it or moves to another position:

```json
{"type": "input", "view": "main", "id": "film", "value": {"state": "paused", "position": 12.4, "length": 60.0, "muted": false}}
```

`state` is `playing`, `paused`, `ended` or `failed`, which comes with an `error`. `length` is `null` while it is unknown. A tap on a video without controls sends `null` instead.

Videos only play while someone sees them; otherwise they wait where they are. Their sound needs the permission `audio`. Without it they are muted and have no `sound` control.
It is as loud as music, and stops the music. When music starts, the video goes on without its sound. The display does not go back to For you while a video plays, except when it is
live or repeats.

[ffmpeg](https://ffmpeg.org) decodes them, so nearly every format works, with up to 30 pictures in a second. Pictures larger than 1920 × 1080 are made smaller. The graphics
processor does the colours and the size. Decoding is the work of the processor, except that a Raspberry Pi up to 4 decodes H.264 with 8 bits and up to 1920 × 1080 in hardware.
Pictures of 640 × 480 and smaller are not worth that. If the hardware fails, the processor takes over. So for a Raspberry Pi, prefer H.264. None of this has been measured on one yet.
Views in Slint cannot show videos.

## Views in Slint

For anything that the toolkit cannot do, an app can bring [Slint](https://docs.slint.dev) files, view by view. The other views can still come from
`show`. Name the file and its exported component under `views` in the manifest. This is a whole view:

```slint
import { Theme, Label, Card, MaterialPalette, Rosebush } from "@rosebush";
import { FilledButton } from "@material";

export global State {
    in property <float> moisture;       // The program sets it with "set-properties".
    callback set-target(float);         // The program hears it as an "input".
}

export component Gauge inherits Card {
    background: MaterialPalette.primary_container;
    Label { x: 20px; y: 20px; text: round(State.moisture) + "%"; size: 28px; weight: Theme.medium; color: MaterialPalette.on_primary_container; }
    FilledButton { x: 20px; y: 100px; text: "Water"; clicked => { Rosebush.action("water"); } }
}
```

The component gets the size of its place, and must fit into 1024 × 536 (1024 × 600 without a title bar) as well as into the page if it is `main`.

| Import | What it has |
| --- | --- |
| `@rosebush` | `Theme` (`corner-large`, `corner-xl`, `corner-tile`, `regular`, `medium`), `MaterialPalette` with the colours of the current theme, `AppIcons` (see `ui/icons.slint`), and the parts below |
| `Label` | Text in Rosebush's type: `text`, `size`, `weight`, `color` |
| `Glyph` | A letter of an icon font: `glyph`, `font`, `color` |
| `Card` | A rounded surface: `background`, `foreground`, `clickable`, `clicked` |
| `Tile` | `icon`, `title`, `status` and those of `Card` |
| `SliderTile` | `icon`, `title`, `value`, `on`, `available`, `switchable`, `switched(bool)`, `level-set(float)`, `held` |
| `ClimateTile` | `title`, `status`, `target`, `minimum`, `maximum`, `available`, `target-set(int)` |
| `Rosebush` | `action(string)`, `dark`, `use-24-hour` and `week-starts-on-monday` |
| `@material` | All of Slint's [Material components](https://material.slint.dev) |
| Your own files | Relative to the file, as usual. So are pictures with `@image-url`. |

**From the program to the view.** Export a `global`, and send `set-properties` with its name. Numbers, strings, booleans, colours as `"#rrggbb"`, structs as objects and
models as arrays work. A picture is its full path as a string. `-` and `_` in names are the same. Values stay set until the app's connection ends, and all of the app's Slint views get them.

**From the view to the program.** `Rosebush.action("water")` arrives as

```json
{"type": "input", "view": "gauge", "id": "water", "value": null}
```

and every callback without a result in an exported global arrives with its arguments:

```json
{"type": "input", "view": "gauge", "id": "State.set-target", "value": [40]}
```

Good to know:

- The files are compiled on the device when someone first sees the view, in the background. Errors stand where the view would be, and in Settings, Logs.
- The view is built anew each time it comes into sight. Keep what matters in the program, not in the view.
- It runs inside the display. An endless loop or a huge animation there makes all of Rosebud slow or stuck, which a view from the toolkit cannot do.
- It must fit Slint 1.19 and Rosebush's own parts, which can change. Views from the toolkit keep working as long as `api` stays the same.

## Widgets

![Widgets](apps-widgets.png)

Widgets stand on the For you page below the cards. Name them in the manifest, and show them like any other view: `app.ShowView("dimmer", Card(…))`.

| `size` | Width × height |
| --- | --- |
| `small` | 280 × 180 |
| `medium` | 576 × 180 |
| `large` | 872 × 180 |

A widget appears once the app has shown it. The person can hide the widgets of an app in Settings, Apps.

## Settings

An app that shows a view called `settings` gets a place of its own in the list on the left of Settings, with its icon and name. It needs nothing in the manifest:

```go
app.ShowView("settings", Column(
	Card(Text("Volume"), Slider("volume", 60)),
	Card(Switch("loud", "Louder and louder", true)),
))
```

What someone changes arrives as `input` with the view `settings`. The app keeps it, in its data folder, and shows the view again. There is room for 590 × 472, and longer views
scroll. It comes from the toolkit, not from a Slint file, and is there while the app runs.

## Times

Settings, Display has a 24-hour clock and weeks that start on Monday. Apps should follow both, and not have such settings themselves. `welcome` brings them as `format`, and a `format`
event comes within a second when someone changes them. Go: `app.Format()`, and

```go
app.Clock(19, 5)    // "7:05 PM" or "19:05"
app.Weekdays()      // From Sunday or from Monday on.

// Write all times anew.
app.On("format", func(Event) { show() })
```

Slint files have `Rosebush.use-24-hour` and `Rosebush.week-starts-on-monday`.

## Files

| Folder | In Go | For |
| --- | --- | --- |
| `ROSEBUSH_DATA` | `Data` | What only this app needs. It goes when the app is uninstalled. |
| `ROSEBUSH_FILES` | `Files` | What other apps or the person can use as well, such as music, pictures and downloads. It stays. |

Read and write both like any folder; neither needs a permission. `play`, covers, pictures and videos take files from both, and from the unpacked app.
Put your files into a folder of their own in the shared one, and do not replace files of others.

The person can move all data to another folder in Settings, Storage. The app then starts anew with other paths, so save
only what comes after `ROSEBUSH_FILES`, never the whole path.

## Pages for phones

Typing on the screen is slow, and files are on the phone anyway. An app can show a QR code that opens a page in the phone's browser, with nothing to install there.
The manifest needs the permission `network`. To get one file, this is all:

```go
path, err := app.ReceiveFile(FileRequest{Title: "Choose a picture", Extensions: []string{"png", "jpg"}})
```

It shows the code, takes the file, and moves it into `Data`, or the `Folder` that you name. The error is `ErrClosed` if someone closed the code. `Check` can look at the path first, and
return an error with words for the person.

For anything else, bring an HTML file, in a folder of its own such as `web/`. `web/index.html`:

```html
<!DOCTYPE html>
<meta name="viewport" content="width=device-width">
<link rel="stylesheet" href="rosebush.css">
<script src="rosebush.js"></script>
<main>
  <h1>Shopping list</h1>
  <form><input placeholder="Milk"><button>Add</button></form>
  <p></p>
</main>
<script>
  document.querySelector("form").onsubmit = async (event) => {
    event.preventDefault();
    const [input, note] = [document.querySelector("input"), document.querySelector("p")];
    try {
      const answer = await Rosebush.send({ add: input.value });
      note.textContent = answer.count + " things on the list";
    } catch (error) {
      note.textContent = error.message;
    }
  };
</script>
```

And in the program:

```go
page, err := app.OpenPage("web/index.html", 10)
app.Show(QRCode(page.Address).Height(260))

app.On("page-message", func(event Event) {
	data := event.Data.(Map)
	things = append(things, data["add"].(string))
	app.AnswerPage(event, Map{"count": len(things)})
})
```

- Rosebush adds `rosebush.css`, its look for plain HTML, and `rosebush.js`: `await Rosebush.send(json)` and `await Rosebush.sendFile(input.files[0])` return what
  `AnswerPage` gives them, or throw an `Error` with the words from `RefusePage`. Without them, `POST` JSON to `send`, or a file to `file?name=cat.png`.
- Use relative addresses. The browser gets all files in the folder of the page and below, except hidden ones. A page at the top of the app's folder is served alone, because the programs are beside it.
- Answer every `page-message` within a minute. A file is at `path` until then: move or copy it first. Its `name` has no folders in it, but may exist already.
- A page closes with `close-page`, when the app ends, or when nobody has used it for its `minutes` (10, up to a day). Its address is new every time, so show the code again after `page-closed`.
- Everyone who has the address can use the page, and it is plain HTTP: others in the network could read along. Do not ask for passwords there.
- All pages use port 8125, or `upload_port` in `daemon.json`. A firewall has to allow it.

## Entities in Home Assistant

They belong to the ESPHome device of this display, so the voice satellite must be set up (Settings, Voice). Any dashboard, automation or
assistant can use them like all others.

| `type` | `state` and the `value` of `entity-command` | Fields |
| --- | --- | --- |
| `sensor` | number, no commands | `unit`, `class`, `decimals` |
| `binary-sensor` | `true` or `false`, no commands | `class` |
| `text-sensor` | text, no commands | |
| `switch` | `true` or `false` | |
| `number` | number | `min` (0), `max` (100), `step` (1), `unit`, `class` |
| `select` | one of the options | `options` |
| `button` | no state, `null` as the value | |

- All have `id` (small letters, digits and `_`), `name`, `icon` and `state`. `class` is Home Assistant's
  [device class](https://www.home-assistant.io/integrations/sensor/#device-class), such as `temperature`.
- Home Assistant shows the name of the app in front, as in "Plant Pump".
- `entity-command` is a wish. Home Assistant keeps the old state until the app sends `set-state`.
- Send the list once at the start, always the same. When it changes, Home Assistant has to connect again, and it forgets the settings of entities that are
  missing. While an app is stopped, its entities stay, without a state.

## Voice commands

An app can take sentences from the assistant. When someone has spoken, after the wake word or a tap, Home Assistant writes down what it heard. If that fits a
sentence of a running app, Rosebush stops Home Assistant there, closes the listening screen and sends the app a `voice-command`. Home Assistant neither acts nor answers, so the app
should do something that people notice, such as `speak`. Everything else goes to Home Assistant as usual. So do answers to a question that Home Assistant asked.

The app needs the permission `voice-commands`, and sends its sentences with [`set-voice-commands`](#set-voice-commands) every time it starts. They are written
like the `sentences.ini` of [Rhasspy](https://rhasspy.readthedocs.io/en/latest/training/#sentencesini):

```ini
[SetLamp]
# A rule, for use in several sentences.
where = [the] (desk | (bed side):bedside | $room){lamp}
turn <where> [lamp] (on | off){state}
dim <where> [lamp] to (0..100){level} [percent]

[AddItem]
add *{item} to [my] shopping list

[Cancel]
(never mind | cancel) <SetLamp.where>
```

| | |
| --- | --- |
| `[Name]` | On a line of its own, begins an intent. The sentences below it, one on each line, all arrive with this name. |
| `#`, `;` | At the start of a line, a comment. |
| `[the]` | Can be left out. |
| `(on \| off)` | One of these. |
| `(on \| off){state}` | A tag: what was said there becomes `state` in `slots`. It follows a word or a bracket without a space. A tag of a part that was not said is missing. |
| `[quickly{speed:fast}]` | A tag with a value of its own. |
| `lights:light`, `(bed side):bedside` | Replaces what was said, in `text` and in tags. `please:` leaves it out, and `:now` adds something that nobody said. |
| `0..100`, `0..100,5` | A whole number, here also in steps of 5. In a tag, it is a number and not a text. |
| `$room` | One of the values of `room` in `slots` of the request. The values can use all of this too. |
| `name = …`, `<name>` | A rule and its use. `<SetLamp.where>` is the rule of another intent. |
| `*{item}` | Any words, at least one, as they were said. Rhasspy does not have this. |

Capitals, punctuation and apostrophes do not matter. `%` is the word "percent", and `°` is "degrees". Numbers fit as digits and as English words. Rhasspy's converters, such as `!upper`, do not exist.

The whole sentence has to fit. The end of the wake word before it never matters. What else does not matter is up to `strip`:

- `false`, which is usual: nothing.
- `true`: a, an, the, please, kindly, can you, could you, would you, will you, thank you, thanks, hey, okay, um, uh and er, anywhere in the sentence.
- A list such as `["bitte", "right now"]`: these words and phrases instead.

Stripped words are also missing in `text` and at both ends of `*`, but not in `heard`. A sentence can still contain them, and then they are kept where it does. With `true`,
"Hey Jarvis, could you please add the oat milk to my shopping list?" arrives as

```json
{"type": "voice-command", "intent": "AddItem", "text": "add oat milk to my shopping list", "heard": "could you please add the oat milk to my shopping list?", "slots": {"item": "oat milk"}}
```

In Go:

```go
app.On("voice-command", func(event Event) {
	if event.Intent == "AddItem" {
		item, _ := event.Slots["item"].(string)
		items = append(items, item)
		app.Speak("Added " + item + ".")
	}
})
```

- If several sentences fit, the one with the fewest words in `*` wins, then the one with the fewest stripped words, then Rosebush itself, then the app whose `id` comes first in the alphabet.
- Rosebush has sentences of its own, such as "next" and "open the lamp app". They are in `daemon/src/commands.ini`, in this same syntax, with `strip` on.
- A sentence needs at least one word that has to be said. Keep it specific all the same: `turn *{what} on` takes the lights away from Home Assistant.
- The sentences are gone when the last connection of the app ends. Then Home Assistant gets them again.

### Commands for an alarm clock

An app with `"alarms": true` in its manifest gets these from Rosebush, as a `voice-command` like any other. It needs no sentences and no permission `voice-commands` for them.

| `intent` | Someone said | `slots` |
| --- | --- | --- |
| `SetAlarm` | "Set an alarm for 7:30", "… for 10 minutes" | `hour` from 0 to 23, and `minute` |
| `StopAlarm` | "Stop the alarm", or "shut up" while it rings | |
| `SnoozeAlarm` | "Snooze the alarm" | |

- Rosebush takes the alarm to be ringing for as long as the app shows a `dialog` with `alert`. That also ends the silence after "shut up".
- The app answers, for example with `speak`, because only it knows whether that worked.
- If several such apps run, the first by name gets the commands. Without any, they go to Home Assistant.

## Hardware

An app is a normal program of the user that runs the service, so it opens devices like any other program: `/dev/gpiochip0`, `/dev/i2c-1`,
`/dev/spidev0.0`, `/dev/ttyUSB0`. Nothing goes through Rosebush, so nothing slows it down, and every library works. Say `hardware` in the manifest.

`deploy/install.sh` puts the service into the groups `gpio`, `i2c`, `spi`, `dialout` and `plugdev` where they exist. What else is needed on the Pi:

- I²C, SPI and the serial pins are off at first: `sudo raspi-config`, Interface Options.
- GPIO in Go: [go-gpiocdev](https://github.com/warthog618/go-gpiocdev) needs nothing else on the Pi.

      pump, err := gpiocdev.RequestLine("gpiochip0", 17, gpiocdev.AsOutput(0))

      app.On("entity-command", func(event Event) {
          on, _ := event.Bool()
          level := 0
          if on {
              level = 1
          }
          pump.SetValue(level)
          app.SetState("pump", on)
      })

- USB serial devices work as they are. For raw USB (libusb), Linux lets only root in until a rule names the device. Put this into `/etc/udev/rules.d/60-lamp.rules`,
  with the numbers from `lsusb`, then run `sudo udevadm control --reload && sudo udevadm trigger`:

      SUBSYSTEM=="usb", ATTR{idVendor}=="1a86", ATTR{idProduct}=="7523", GROUP="plugdev", MODE="0660"

- Two programs cannot use the same pin. The microphone and the speaker belong to Rosebush: use `play` and `transcribe`.

An app cannot install system packages. Bring what it needs in the zip. Programs in Go need nothing, because `pack` builds them without C. A program that uses
C libraries must be built for `aarch64` and a glibc no newer than the Pi's.

## Other platforms

The protocol, the toolkit and the Slint views do not depend on the platform. The programs do.

| | Native programs (what Rosebush does) | WebAssembly | Libraries loaded into the display |
| --- | --- | --- | --- |
| Raspberry Pi, Linux, macOS | yes, built for each, or one script for all | yes | yes, built for each |
| Android | no | yes | no, not from a dropped zip |
| USB, GPIO, I²C, SPI | everything | only what Rosebush would pass through | everything |
| Languages and libraries | any | those that compile to WASI | Rust or C with exactly the same Slint |
| Cost on a Pi 3B+ | one process each, 3 to 10 MB for the ones here | the runtime, and slower code | the least |
| A crash takes down | the app | the app | the display |
| Can be locked in | not yet | yes, by design | no |

Android does not run programs that an app has unpacked itself, for apps that target Android 10 or newer. The Android build therefore lists dropped apps as not made for this device. An app that has to
run there could do so in two ways, neither of which exists yet: as WebAssembly inside `rosebush`, for apps without hardware, or on the Pi with its views shown on the phone
over the network. Both would keep the protocol and the views as they are, because an app never draws by itself. To stay ready for that:

- Prefer the toolkit, and keep `any` in `run` where a script will do.
- Do not depend on paths other than `ROSEBUSH_DATA`, `ROSEBUSH_FILES` and the working folder.

What already works on Android is an app's entities: the phone sees them through Home Assistant.

## Safety

Permissions decide what Rosebush does for an app. They are **not** a sandbox. The programs run as the same user as Rosebush. A malicious app could read that user's
files, including `settings.json` with Home Assistant's access token, and use the network without asking. Only drop apps that you trust, as you would with any program.

What Rosebush does see to: apps never get the token through the protocol, zip files cannot write outside their folder, files for pictures, videos and sounds come only from the app's own folders and the shared one,
other users of the computer cannot connect, dialogs carry the name of the app, and the microphone never opens without the listening screen.

## Limits

| | |
| --- | --- |
| Zip file | 512 MiB unpacked, 10 000 files, no links |
| View | 600 parts, 24 deep |
| One message | 4 MiB |
| Waiting messages | 512 |
| Entities | 100 |
| Voice commands | 10 000 parts in all sentences of an app, with everything that rules and slots add. 50 words spoken |
| Sound, cover | 64 MiB, 8 MiB |
| Videos | 4 playing at a time |
| Dialog | one at a time, 3 buttons |
| Pages for phones | 4 at a time, files up to 512 MiB, data up to 1 MiB |
| Views on the way to the display | 20 a second |

## Finding problems

- What a program prints goes to the log of the service, with the name of the app: Settings, Logs, or `journalctl -u rosebush -f`. So do the reasons for restarts.
- The Go package prints failures of requests that nobody waited for.
- To try a program by hand, let it start as an app. The token is valid only for the running app.
- Drop the zip again to try a change, even with the same version.

| It says | Because |
| --- | --- |
| "The manifest does not ask for the permission …" | Add it to `permissions` and drop the app again. Someone has to allow it. |
| A voice command goes to Home Assistant | The log says "The voice command … is for …" when one fits. Otherwise compare the sentence with what the screen shows as heard. |
| "Turn on the voice satellite …" | Sound, speech and entities need Settings, Voice. |
| "Home Assistant is not set up" | Settings, Network has no address or token. |
| "There is no picture or video …" | `src` is not in the app's folder or data folder. The rest of the view is shown. |
| "This video does not play" | The log and the `error` of its `input` say more. "ffmpeg is not installed" needs `sudo apt install ffmpeg`. |
| "crashed" | Six failures in a row. The log has what the program said. |
