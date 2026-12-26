"""Everything a Rosebush app needs, in one file without dependencies. Put it beside your program.

    import rosebush

    app = rosebush.App()

    @app.on("input")
    def tapped(event):
        app.notify(f"You used {event['id']}")

    app.show(rosebush.column(rosebush.button("hello", "Say hello", icon="mdi:hand-wave")))
    app.run()

docs/apps.md explains the messages behind this. Handlers run one after another in a thread of their own,
so they may wait for answers. The program ends when Rosebush goes away.
"""

import json
import os
import queue
import socket
import sys
import threading

DATA = os.environ.get("ROSEBUSH_DATA", ".")
"""The folder for the app's own files. It survives updates."""
FILES = os.environ.get("ROSEBUSH_FILES", ".")
"""The folder that all apps share. The person can move it, so never save this path: keep only what comes after it."""


class Refused(Exception):
    """Rosebush could not do what was asked."""


class App:
    def __init__(self):
        self.permissions = []
        self.volumes = {}
        self.format = {"use-24-hour": False, "week-starts-on-monday": False}
        """How the person wants to read times, from Rosebush's settings. "format" events say when it changes."""
        self.states = {}
        """Home Assistant's states by entity, as far as `watch` asked for them."""
        self.open_views = {}
        """The views that someone sees now, with their (width, height)."""
        self._handlers = {}
        self._waiting = {}
        self._last = 0
        self._lock = threading.Lock()
        self._events = queue.Queue()
        self._socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._socket.connect(os.environ["ROSEBUSH_SOCKET"])
        self._reader = self._socket.makefile("r", encoding="utf-8")
        self._write({"type": "hello", "token": os.environ["ROSEBUSH_TOKEN"]})
        welcome = self._reader.readline()
        if not welcome:
            sys.exit("Rosebush did not accept this app")
        self._note(json.loads(welcome))
        threading.Thread(target=self._read, daemon=True).start()

    # Events

    def on(self, kind):
        """Calls the function with every event of this kind, such as "input" or "entity-command"."""

        def keep(function):
            self._handlers.setdefault(kind, []).append(function)
            return function

        return keep

    def run(self):
        """Handles events until Rosebush goes away."""
        while (event := self._events.get()) is not None:
            for function in self._handlers.get(event["type"], []):
                try:
                    function(event)
                except Refused as error:
                    print(f"{event['type']}: {error}", file=sys.stderr)

    def _read(self):
        try:
            for line in self._reader:
                event = json.loads(line)
                if event["type"] in ("done", "failed") and event.get("ref") is not None:
                    waiting = self._waiting.pop(event["ref"], None)
                    if waiting:
                        waiting.put(event)
                    continue
                if event["type"] == "failed":
                    print(f"Rosebush: {event['error']}", file=sys.stderr)
                self._note(event)
                self._events.put(event)
        except OSError:
            pass
        for waiting in list(self._waiting.values()):
            waiting.put({"type": "failed", "error": "Rosebush went away"})
        self._events.put(None)

    def _note(self, event):
        kind = event["type"]
        if kind == "welcome":
            self.permissions, self.volumes = event["permissions"], event["volumes"]
            self.format = event.get("format", self.format)
        elif kind == "format":
            self.format = {name: event[name] for name in self.format}
        elif kind == "volumes":
            self.volumes = {name: event[name] for name in ("media", "assistant", "notification")}
        elif kind == "states":
            for state in event["states"]:
                self.states[state["entity_id"]] = state
        elif kind == "opened":
            self.open_views[event["view"]] = (event["width"], event["height"])
        elif kind == "closed":
            self.open_views.pop(event["view"], None)

    # Writing times like the rest of the screen

    def clock(self, hour, minute):
        """Such as "7:05 PM" or "19:05"."""
        if self.format["use-24-hour"]:
            return f"{hour}:{minute:02}"
        return f"{hour % 12 or 12}:{minute:02} {'AM' if hour < 12 else 'PM'}"

    def weekdays(self):
        """The days in the order of a calendar's columns. Monday is 0 and Sunday is 6, as in Python's `time`."""
        return [0, 1, 2, 3, 4, 5, 6] if self.format["week-starts-on-monday"] else [6, 0, 1, 2, 3, 4, 5]

    # Requests

    def _write(self, message):
        line = json.dumps(message, ensure_ascii=False) + "\n"
        with self._lock:
            self._socket.sendall(line.encode())

    def send(self, kind, **data):
        """Sends a request without waiting. If it fails, Rosebush's log says why."""
        self._write({"type": kind, **data})

    def ask(self, kind, timeout=60, **data):
        """Sends a request and returns its result. Raises `Refused` if it fails."""
        answer = queue.Queue()
        with self._lock:
            self._last += 1
            number = self._last
        self._waiting[number] = answer
        self._write({"type": kind, "ref": number, **data})
        try:
            event = answer.get(timeout=timeout)
        except queue.Empty:
            self._waiting.pop(number, None)
            raise Refused("There was no answer in time") from None
        if event["type"] == "failed":
            raise Refused(event["error"])
        return event["result"]

    def show(self, root, view="main"):
        self.send("show", view=view, root=root)

    def set_properties(self, name, **values):
        """Sets properties of the exported global `name` in the app's Slint files. Write "_" for "-"."""
        self.send("set-properties", **{"global": name}, values={key.replace("_", "-"): value for key, value in values.items()})

    def watch(self, *entities):
        """Asks for the states of these entities, now and at every change. "light.*" means all lights."""
        self.send("watch-states", entities=list(entities))

    def call(self, action, **data):
        """Performs an action in Home Assistant: app.call("light.turn_on", entity_id="light.desk")."""
        domain, _, service = action.partition(".")
        return self.ask("call-service", domain=domain, service=service, data=data)

    def play(self, source, title="", artist="", album="", cover="", repeat=False):
        """Plays a file from `DATA`, the app's own folder or `FILES`, or an address."""
        self.ask("play", source=source, title=title, artist=artist, album=album, cover=cover, repeat=repeat)

    def pause(self):
        self.send("control-playback", command="pause")

    def resume(self):
        self.send("control-playback", command="play")

    def stop(self):
        self.send("control-playback", command="stop")

    def now_playing(self, title=None, **track):
        """For sound that the app makes itself. Without a title, it no longer plays."""
        self.send("now-playing", track=None if title is None else {"title": title, "playing": True, **track})

    def set_volumes(self, **volumes):
        """Any of media, assistant and notification, in percent."""
        return self.ask("set-volumes", **volumes)

    def speak(self, text):
        self.ask("speak", text=text)

    def transcribe(self):
        """Listens to one sentence and returns it. Empty if nobody said anything."""
        return self.ask("transcribe")["text"]

    def notify(self, message, title="", tag=""):
        self.send("notify", title=title, message=message, tag=tag)

    def clear_notification(self, tag):
        self.send("clear-notification", tag=tag)

    def dialog(self, title, text="", buttons=("OK",)):
        """Returns the button, or "" if someone closed the dialog. Waits as long as it takes."""
        return self.ask("dialog", timeout=None, title=title, text=text, buttons=list(buttons))["button"]

    def input(self, title, label="", value="", password=False, text="", button="OK"):
        """Asks for a text with the keyboard. Returns `None` if someone closed it."""
        field = {"label": label, "value": value, "password": password}
        answer = self.ask("dialog", timeout=None, title=title, text=text, buttons=[button], field=field)
        return answer["text"] if answer["button"] else None

    def pick_time(self, title="Select time", hour=12, minute=0):
        """Asks for a time, on the face of a clock. Returns (hour, minute), or `None` if someone closed it."""
        answer = self.ask("dialog", timeout=None, title=title, time={"hour": hour, "minute": minute})
        return tuple(int(part) for part in answer["text"].split(":")) if answer["button"] else None

    def pick_file(self, title="Choose a file", extensions=()):
        """Asks for a file on this computer, such as app.pick_file("Music", ["mp3", "flac"]).
        Returns its whole path, or `None` if someone closed it. It may be gone later, so copy what you need."""
        answer = self.ask("dialog", timeout=None, title=title, file={"extensions": list(extensions)})
        return answer["text"] if answer["button"] else None

    def alert(self, title, text="", buttons=("OK",)):
        """Like `dialog`, but fills the screen and comes before everything else, for what cannot wait."""
        return self.ask("dialog", timeout=None, title=title, text=text, buttons=list(buttons), alert=True)["button"]

    def set_entities(self, *entities):
        """Offers these to Home Assistant, in place of all earlier ones. See `entity`."""
        self.ask("set-entities", entities=list(entities))

    def set_state(self, entity, state):
        self.send("set-state", entity=entity, state=state)


def entity(kind, id, name, **more):
    """`kind` is sensor, binary-sensor, text-sensor, switch, number, select or button.
    More: icon, unit, class (use class_), decimals, min, max, step, options, state."""
    return {"type": kind, "id": id, "name": name, **_clean(more)}


# The toolkit. Every part takes these as well: width, height, grow, align, color, style, disabled.


def _clean(more):
    return {key.rstrip("_").replace("_", "-"): value for key, value in more.items() if value is not None}


def node(kind, *children, **more):
    result = {"type": kind, **_clean(more)}
    if children:
        result["children"] = [child for child in children if child is not None]
    return result


def column(*children, **more):
    return node("column", *children, **more)


def row(*children, **more):
    return node("row", *children, **more)


def grid(columns, *children, **more):
    return node("grid", *children, columns=columns, **more)


def card(*children, **more):
    return node("card", *children, **more)


def spacer(**more):
    return node("spacer", **more)


def divider(**more):
    return node("divider", **more)


def text(text, style="body", **more):
    return node("text", text=text, style=style, **more)


def icon(name, **more):
    return node("icon", icon=name, **more)


def image(src, **more):
    return node("image", src=src, **more)


CONTROLS = ("play", "seek", "time", "sound", "full-screen")
"""All that a video can have."""


def video(id, src, controls=(), **more):
    """Plays a file from `DATA`, the app's own folder or `FILES`, or an address. `controls` says what people can do, such as
    ("play", "sound") or `CONTROLS`. Without any, there is only the picture.
    More: playing, muted, position, repeat, live."""
    return node("video", id=id, src=src, controls=list(controls), **more)


def button(id, text, style="filled", **more):
    return node("button", id=id, text=text, style=style, **more)


def icon_button(id, icon, **more):
    return node("icon-button", id=id, icon=icon, **more)


def switch(id, text, on, **more):
    return node("switch", id=id, text=text, on=on, **more)


def slider(id, value, **more):
    return node("slider", id=id, value=value, **more)


def text_field(id, label, value="", **more):
    return node("text-field", id=id, detail=label, text=value, **more)


def choice(id, options, chosen, **more):
    return node("choice", id=id, options=list(options), text=chosen, **more)


def tile(id, text, detail="", **more):
    return node("tile", id=id, text=text, detail=detail, **more)


def level_tile(id, text, value, on=True, **more):
    return node("level-tile", id=id, text=text, value=value, on=on, **more)


def list_item(id, text, detail="", **more):
    return node("list-item", id=id, text=text, detail=detail, **more)


def progress(value=None, **more):
    """Without a value, it shows that something goes on."""
    return node("progress", value=value, **more)
