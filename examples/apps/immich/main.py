"""Shows the photos of an Immich server. See docs/apps.md, immich.py for the server and phone.py for logging in with a phone."""

import json
import os
import secrets
import shutil
import threading
import time
import traceback

import immich
import qr
import rosebush
from phone import Door, own_address
from rosebush import button, card, choice, column, icon_button, list_item, progress, row, slider, spacer, text

SAVED = os.path.join(rosebush.DATA, "settings.json")
PICTURES = os.path.join(rosebush.DATA, "pictures")
NO_PICTURE = os.path.abspath("icon.png")
"""Takes the place of pictures that are deleted. Nobody sees it, but the display looks for all files again when it draws the view anew."""
KEEP = 20
"""Pictures that stay on the disk, for those who go back."""
DELAYS = [3, 5, 10, 15, 20, 30, 45, 60, 120, 300, 600, 900, 1800, 3600]
"""Seconds"""
TRANSITIONS = ["Fade", "Slide", "Zoom", "Wipe", "None"]
VIDEOS = {"Leave out": False, "Show a still picture": True}
TRY_AGAIN = 30
"""Seconds after an error"""
OPEN_FOR = 10 * 60
"""Seconds that a phone can still log in after someone looked at the code"""
MAX_BROKEN = 20
"""Photos in a row that cannot be shown, before it says so."""
PAGE = 50
"""Albums that the list shows before someone asks for more."""

app = rosebush.App()
saved = {"server": "", "secret": "", "is-key": False, "name": "", "album": None, "album-name": "", "delay": 30, "transition": "Fade", "videos": False}
try:
    with open(SAVED, encoding="utf-8") as file:
        saved.update(json.load(file))
except FileNotFoundError:
    pass


def save():
    # Only for this user, because of the token. Under another name first, so that a power cut never leaves half a file.
    with open(os.open(SAVED + ".part", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w", encoding="utf-8") as file:
        json.dump(saved, file)
        file.flush()
        os.fsync(file.fileno())
    os.replace(SAVED + ".part", SAVED)


def later(function, *values):
    threading.Thread(target=function, args=values, daemon=True).start()


def set_state(**values):
    app.set_properties("State", **values)


class Show(threading.Thread):
    """Brings one photo after the other to the screen while someone can see it."""

    def __init__(self):
        super().__init__(daemon=True)
        self.changed = threading.Condition()
        self.client = None
        self.visible = False
        self._playlist = None
        self._steps = []
        self._layers = [None, None]
        """The photos in the two layers of ui/frame.slint."""
        self._front = 0
        self._due = 0.0
        self._error = ""

    # For the other threads

    def use(self, client):
        """Starts anew, with this client or with none."""
        with self.changed:
            self.client = client
            self._playlist = client and immich.Playlist(client, saved["album"], saved["videos"])
            self._steps.clear()
            self._layers = [None, None]
            self._due = 0.0
            self._error = ""
            self.changed.notify_all()

    def look(self, visible):
        with self.changed:
            self.visible = visible
            self.changed.notify_all()

    def step(self, by):
        with self.changed:
            # Someone who taps faster than photos arrive does not mean all of it.
            if len(self._steps) < 3:
                self._steps.append(by)
            self.changed.notify_all()

    def delay_changed(self):
        with self.changed:
            self._due = time.monotonic() + saved["delay"]
            self.changed.notify_all()

    # In its own thread

    def run(self):
        while True:
            with self.changed:
                self.changed.wait_for(lambda: self.visible and self._playlist)
                client, playlist = self.client, self._playlist
            try:
                self._turn(client, playlist)
            except immich.LoggedOut as error:
                print(error)
                if self._current(playlist):
                    forget("Immich has ended the session. Log in again.")
            except Exception as error:
                if not isinstance(error, (immich.Failed, OSError)):
                    traceback.print_exc()
                message = str(error) if isinstance(error, immich.Failed) else "Something went wrong. Settings, Logs says more."
                if message != self._error:
                    print(message)
                with self.changed:
                    if self._playlist is playlist:
                        self._error = message
                        self._steps.clear()
                        # The last photo is better than an error.
                        if self._layers[self._front] is None:
                            set_state(mode="message", message=message)
                        self.changed.wait_for(lambda: self._playlist is not playlist or self._steps, TRY_AGAIN)

    def _current(self, playlist):
        with self.changed:
            return self._playlist is playlist

    def _turn(self, client, playlist):
        """Shows the next photo when it is time."""
        started = self._layers[self._front] is not None
        if started:
            # The hidden layer is free once the last transition is over.
            with self.changed:
                self.changed.wait_for(lambda: self._playlist is not playlist or self._steps, 1.2)
            if not self._current(playlist):
                return
            if not self._steps:
                self._prepare(client, playlist, 1)
        with self.changed:
            while started and self._playlist is playlist and self.visible and not self._steps and (left := self._due - time.monotonic()) > 0:
                self.changed.wait(left)
            if self._playlist is not playlist or not self.visible:
                return
            step = self._steps.pop(0) if self._steps else 1
        photo, waits = self._prepare(client, playlist, step)
        if waits:
            # Time to read the picture, so that the transition does not stumble.
            time.sleep(0.4)
        with self.changed:
            if self._playlist is not playlist:
                return
            if photo and photo != self._layers[self._front]:
                self._front = 1 - self._front
                set_state(mode="photos", second_shown=self._front == 1, direction=step, transition=saved["transition"])
            if photo:
                playlist.move(step)
            self._error = ""
            self._due = time.monotonic() + saved["delay"]

    def _prepare(self, client, playlist, step):
        """Puts the photo into the hidden layer. Returns it, and whether that was necessary."""
        for _ in range(MAX_BROKEN):
            photo = playlist.peek(step)
            if photo is None:
                if step < 0:
                    return None, False
                raise immich.Failed("There are no photos in this album." if saved["album"] else "There are no photos yet.")
            if photo in self._layers:
                return photo, False
            try:
                path = self._fetch(client, photo)
                break
            except immich.Missing as error:
                print(f"Left out {photo}: {error}")
                playlist.drop(step)
        else:
            raise immich.Failed("Immich has no pictures that this display can read.")
        with self.changed:
            if self._playlist is playlist:
                self._layers[1 - self._front] = photo
                set_state(**{"first" if self._front else "second": path})
        return photo, True

    def _fetch(self, client, photo):
        """The path of the picture. Every photo has a name of its own, as the display remembers pictures by name."""
        os.makedirs(PICTURES, mode=0o700, exist_ok=True)
        with os.scandir(PICTURES) as entries:
            files = sorted(entries, key=lambda entry: entry.stat().st_mtime, reverse=True)
        for old in files[KEEP:]:
            os.remove(old.path)
        for file in files[:KEEP]:
            if os.path.splitext(file.name)[0] == photo:
                os.utime(file.path)
                return file.path
        contents, ending = client.picture(photo)
        path = os.path.join(PICTURES, photo + ending)
        # The name does not matter to `files` until all of it is there.
        with open(path + ".part", "wb") as file:
            file.write(contents)
        os.replace(path + ".part", path)
        return path


# Logging in


class Login:
    """The code on the screen, and the questions for those without a phone."""

    def __init__(self):
        self._lock = threading.RLock()
        self._door = None
        self._code = ""
        self._closing = None
        self._asking = threading.Lock()

    def show(self, message=""):
        """Shows the code, a new one if need be. It works a while longer than someone sees it."""
        with self._lock:
            address = own_address()
            if self._door and (not address or not self._door.site.startswith(f"http://{address}:")):
                self._close()
            if address and not self._door:
                self._door = Door(address, self._entered)
                self._code = os.path.join(rosebush.DATA, f"code-{secrets.token_hex(4)}.png")
                with open(os.open(self._code, os.O_WRONLY | os.O_CREAT, 0o600), "wb") as file:
                    file.write(qr.png(self._door.link))
            if self._closing:
                self._closing.cancel()
            self._closing = threading.Timer(OPEN_FOR, self._expired)
            self._closing.daemon = True
            self._closing.start()
            picture = {"code": self._code} if self._door else {}
            set_state(mode="login", message=message, site=self._door.site if self._door else "", **picture)

    def _expired(self):
        with self._lock:
            self._close()
            if not show.client and show.visible:
                self.show()

    def _close(self):
        if self._door:
            later(self._door.close)
            set_state(code=NO_PICTURE)
            os.remove(self._code)
            self._door = None

    def _entered(self, door, entered):
        """What came from a phone. Returns an error for it, or ""."""
        try:
            return self._try(door, *(str(entered.get(name, "")) for name in ("server", "email", "password", "key")))
        except Exception:
            traceback.print_exc()
            return "Something went wrong. Settings, Logs says more."

    def _try(self, door, server, email="", password="", key=""):
        try:
            client, name = immich.log_in(server, email, password, key)
        except immich.Failed as error:
            return str(error)
        with self._lock:
            if show.client or door and door is not self._door:
                later(end_session, client)
                return "" if show.client else "Scan the code on the screen again."
            if saved["server"] != client.server:
                saved.update({"album": None, "album-name": ""})
            saved.update({"server": client.server, "secret": client.secret, "is-key": client.is_key, "name": name})
            save()
            self._close()
            set_state(mode="message", message="Loading photos…")
            show.use(client)
        show_settings()
        return ""

    def ask(self):
        """Asks on this screen."""
        if not self._asking.acquire(blocking=False):
            return
        try:
            server, email = saved["server"], ""
            while not show.client:
                server = app.input("Log in to Immich", "Server address", server, text="Such as photos.example.com or 192.168.1.5:2283", button="Next")
                email = server and app.input("Log in to Immich", "Email", email, text=server, button="Next")
                password = email and app.input("Log in to Immich", "Password", password=True, text=email, button="Log in")
                if not password:
                    return
                error = self._try(None, server, email, password)
                if error and app.dialog("Could not log in", error, ["Try again", "Cancel"]) != "Try again":
                    return
        except rosebush.Refused as error:
            print(f"No question on the screen: {error}")
        finally:
            self._asking.release()


def end_session(client):
    try:
        client.log_out()
    except immich.Failed as error:
        print(f"The session could not be ended: {error}")


def forget(message=""):
    """Logs out on this side."""
    show.use(None)
    saved.update({"secret": "", "is-key": False, "name": ""})
    save()
    set_state(first=NO_PICTURE, second=NO_PICTURE)
    shutil.rmtree(PICTURES, ignore_errors=True)
    login.show(message)
    show_settings()


# Settings


albums = None
"""All albums while someone chooses one."""
shown = PAGE


def words(seconds):
    number, unit = (seconds, "second") if seconds < 60 else (seconds // 60, "minute") if seconds < 3600 else (seconds // 3600, "hour")
    return f"{number} {unit}s" if number != 1 else unit


def album_list():
    return column(
        row(icon_button("back", "mdi:arrow-left", style="text"), text("Show photos from", "title"), spacer()),
        list_item("album:", "All photos", icon="mdi:image-multiple-outline", color=None if saved["album"] else "secondary-container"),
        *(
            list_item("album:" + number, name, f"{count} photos and videos" if count != 1 else "1 photo or video", icon="mdi:image-album", color="secondary-container" if number == saved["album"] else None)
            for number, name, count in albums[:shown]
        ),
        button("more", "Show more", style="text") if len(albums) > shown else None,
        gap=8,
    )


def show_settings():
    if not show.client:
        view = column(card(text("Not logged in", "title"), text("Open the app to log in with a phone, or do it here."), row(button("log-in", "Log in on this device", style="tonal"), spacer())))
    elif albums is not None:
        view = album_list()
    else:
        view = column(
            card(row(column(text(saved["name"], "title"), text(saved["server"], "label"), gap=4), button("log-out", "Log out", style="outlined"))),
            list_item("choose", "Show photos from", saved["album-name"] if saved["album"] else "All photos", icon="mdi:image-album"),
            card(
                text(f"A new photo every {words(saved['delay'])}"),
                slider("delay", min(range(len(DELAYS)), key=lambda place: abs(DELAYS[place] - saved["delay"])), min=0, max=len(DELAYS) - 1),
            ),
            card(text("Transition"), choice("transition", TRANSITIONS, saved["transition"])),
            card(text("Videos"), choice("videos", list(VIDEOS), next(name for name, value in VIDEOS.items() if value == saved["videos"]))),
        )
    app.show(view, view="settings")


# Using it


@app.on("opened")
def opened(event):
    if event["view"] == "main":
        show.look(True)
        if not show.client:
            login.show()


@app.on("closed")
def closed(event):
    global albums
    if event["view"] == "main":
        show.look(False)
    elif event["view"] == "settings" and albums is not None:
        albums = None
        show_settings()


@app.on("input")
def used(event):
    global albums, shown
    part, value = event["id"], event["value"]
    if part == "State.step":
        show.step(1 if value[0] > 0 else -1)
        return
    if part in ("State.log-in-here", "log-in"):
        later(login.ask)
        return
    client = show.client
    if not client:
        return
    if part == "log-out":
        if app.dialog("Log out of Immich?", saved["server"], ["Log out", "Cancel"]) == "Log out" and show.client is client:
            later(end_session, client)
            saved.update({"album": None, "album-name": ""})
            forget()
        return
    if part == "choose":
        app.show(column(progress()), view="settings")
        try:
            albums, shown = client.albums(), PAGE
        except immich.Failed as error:
            show_settings()
            app.dialog("No albums", str(error))
    elif part == "back":
        albums = None
    elif part == "more":
        shown += PAGE
    elif part.startswith("album:"):
        number = part[len("album:"):] or None
        name = next((name for known, name, _ in albums or () if known == number), "")
        albums = None
        if number != saved["album"]:
            saved.update({"album": number, "album-name": name})
            save()
            show.use(client)
    elif part == "delay":
        saved["delay"] = DELAYS[round(value)]
        save()
        show.delay_changed()
    elif part == "transition":
        saved["transition"] = value
        save()
    elif part == "videos" and VIDEOS[value] != saved["videos"]:
        saved["videos"] = VIDEOS[value]
        save()
        show.use(client)
    show_settings()


for name in os.listdir(rosebush.DATA):
    # From a program that was stopped while it showed a code.
    if name.startswith("code-"):
        os.remove(os.path.join(rosebush.DATA, name))
set_state(code=NO_PICTURE, first=NO_PICTURE, second=NO_PICTURE)
show = Show()
login = Login()
if saved["secret"]:
    set_state(mode="message", message="Loading photos…")
    show.use(immich.Client(saved["server"], saved["secret"], saved["is-key"]))
show.start()
show_settings()
app.run()
