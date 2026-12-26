"""Shows the cameras of a Frigate server and its events. See docs/apps.md, and frigate.py for the requests."""

import json
import os
import shutil
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from urllib.parse import quote

import rosebush
from frigate import Frigate, Problem, SignInNeeded, Untrusted, server_address
from rosebush import button, card, choice, column, grid, icon, icon_button, image, list_item, progress, row, spacer, text, video
from relay import Relay

SETTINGS = os.path.join(rosebush.DATA, "settings.json")
LIVE = os.path.join(rosebush.DATA, "live")
THUMBS = os.path.join(rosebush.DATA, "thumbs")
TABS = ["Cameras", "Events"]
KINDS = {"Motion": "", "Alerts": "alert", "Detections": "detection"}
"""With what Frigate calls them. Motion is not an event for Frigate."""
PAGE = 30
MOST = 120
"""How many events the list can show. A view has room for 600 parts."""
ALL_EVERY, ONE_EVERY, EVENTS_EVERY = 1.0, 0.2, 30.0
"""Seconds between the pictures of all cameras, of one camera, and between looks for new events."""
STALE = 10
"""After so many seconds, a picture is no longer live."""
RENEW_EVERY = 3600
"""Frigate's sessions end after a day unless someone uses them, so the app does even when nobody looks."""

for folder in (LIVE, THUMBS):
    shutil.rmtree(folder, ignore_errors=True)
    os.makedirs(folder)

app = rosebush.App()
# Pictures arrive in a thread of their own. Nothing waits for the network while it has this.
lock = threading.RLock()
wake = threading.Event()
"""Someone did something that the worker should see at once."""
pool = ThreadPoolExecutor(4)

server = None
user = ""
cameras = None
"""As (id, title), or `None` before the server has told them."""
trouble = ""
"""What is wrong, in words."""
signed_out = False
tab, kind = "Cameras", "Motion"
opened = None
"""The camera that fills the page."""
shown = PAGE
frames = {}
"""When the latest picture of each camera arrived."""
without_video = set()
"""The cameras whose video did not play. They show single pictures instead."""
events = None
more = False
thumbs = {}
"""The files with the pictures of events, or `None` for those without one. The names are used again, because the
display remembers every name that it has seen."""


def write(path, content):
    # At once, so that the display never finds half a picture. Only this user may read it.
    with open(os.open(path + ".part", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "wb") as file:
        file.write(content)
    os.replace(path + ".part", path)


def save():
    with lock:
        known = {"address": server.address, "pin": server.pin, "cookies": dict(server.cookies), "user": user} if server else {}
        write(SETTINGS, json.dumps(known).encode())


def renewed(whose):
    # Not while someone is still signing in.
    if whose is server:
        save()


def make_server(address, pin="", cookies=None):
    made = Frigate(address, pin, cookies, lambda: renewed(made))
    return made


def live_file(camera):
    return f"live/{quote(camera, safe='')}.jpg"


def title(camera):
    return next((name for id, name in cameras or [] if id == camera), camera)


# Views


def message(symbol, headline, detail="", action=None):
    return column(spacer(), icon(symbol, width=64), text(headline, "headline"), text(detail) if detail else None, action, spacer(), align="center", grow=1)


def waiting():
    return column(spacer(), progress(style="circle"), spacer(), align="center", grow=1)


def is_live(camera):
    return time.monotonic() - frames.get(camera, -STALE) < STALE


def camera_tile(id, name, height):
    if is_live(id):
        picture = image(live_file(id), id="open:" + id, style="cover", height=height)
    else:
        picture = card(spacer(), icon("mdi:cctv", width=48), spacer(), id="open:" + id, align="center", height=height)
    return column(picture, text(name, "label"), gap=4)


def all_cameras():
    if not cameras:
        return message("mdi:cctv-off", "No cameras", "Frigate has none that you may see.")
    columns = min(len(cameras), 3)
    width = app.open_views.get("main", (872, 436))[0]
    height = (width - 12 * (columns - 1)) / columns * 9 / 16
    # One camera would be higher than the page.
    height = min(height, 340)
    return grid(columns, *(camera_tile(id, name, height) for id, name in cameras))


def has_video(camera):
    return camera in server.streams and camera not in without_video


def one_camera():
    if has_video(opened):
        # The sound would stop the music, so it waits until someone wants it.
        main = video("live", relay.address(opened), ("sound", "full-screen"), live=True, muted=True, grow=1)
    else:
        main = image(live_file(opened), grow=1) if is_live(opened) else waiting()
    return column(row(icon_button("back", "mdi:arrow-left", style="text"), text(title(opened), "title"), spacer()), main)


def day(then):
    then, now = time.localtime(then), time.time()
    for name, seconds in (("Today", 0), ("Yesterday", 86400)):
        if then[:3] == time.localtime(now - seconds)[:3]:
            return name
    return time.strftime("%A, %d %B", then).replace(" 0", " ")


def lasted(event):
    if event["end"] is None:
        return "still going on"
    seconds = max(1, round(event["end"] - event["start"]))
    return f"{seconds} s" if seconds < 60 else f"{round(seconds / 60)} min"


def event_row(event):
    then = time.localtime(event["start"])
    thumb = thumbs.get(event["id"])
    if thumb:
        picture = image(thumb, style="cover", width=128, height=72)
    else:
        picture = card(icon("mdi:motion-sensor"), align="center", width=128, height=72)
    detail = f"{app.clock(then.tm_hour, then.tm_min)}, {lasted(event)}"
    return row(picture, list_item(None, title(event["camera"]), f"{event['what']}, {detail}" if event["what"] else detail))


def event_list():
    if events is None:
        return waiting()
    if not events:
        return message("mdi:motion-sensor-off", f"No {kind.lower()}", "Nothing moved in the last 24 hours." if kind == "Motion" else "")
    items, last = [], None
    for event in events:
        if day(event["start"]) != last:
            last = day(event["start"])
            items.append(text(last, "title"))
        items.append(event_row(event))
    return column(*items, button("more", "Show more", style="text") if more and shown < MOST else None, gap=8)


def content():
    if not server:
        return message("mdi:cctv", "No server yet", "Connect to your Frigate server to see its cameras.", button("connect", "Connect"))
    if signed_out:
        return message("mdi:account-lock-outline", "Signed out", "Frigate wants you to sign in again.", button("sign-in", "Sign in"))
    if cameras is None:
        if trouble:
            return message("mdi:lan-disconnect", "No connection", trouble, button("connect", "Change the server", style="tonal"))
        return waiting()
    if opened:
        main = one_camera()
    else:
        head = row(choice("tab", TABS, tab), spacer(), choice("kind", KINDS, kind) if tab == "Events" else None)
        main = column(head, all_cameras() if tab == "Cameras" else event_list())
    if trouble:
        return column(card(text(trouble), color="error-container"), {**main, "grow": 1})
    return main


def show():
    with lock:
        app.show(content())


def show_settings():
    with lock:
        if server:
            about = column(text(server.address), text(f"Signed in as {user}" if user else "Open to everyone", "label"), gap=4)
            buttons = [button("connect", "Change", style="tonal"), button("disconnect", "Disconnect", style="outlined")]
        else:
            about, buttons = text("No server"), [button("connect", "Connect")]
        app.show(column(card(row(about, *buttons))), view="settings")


# Connecting


def tell(headline, detail):
    app.dialog(headline, str(detail))


def approve(candidate, problem):
    """Asks whether to trust the certificate. Returns the server with it, or `None`."""
    fingerprint = problem.fingerprint.upper()
    # Four lines that can be compared.
    lines = "\n".join(" ".join(fingerprint[at:at + 4] for at in range(line, line + 16, 4)) for line in range(0, 64, 16))
    if candidate.pin:
        headline, detail = "The certificate has changed", "Go on only if you know why. Someone could pretend to be the server."
    else:
        headline, detail = "Trust this server?", "Its certificate is its own, which is usual for Frigate. This is the fingerprint (SHA-256):"
    if app.dialog(headline, f"{detail}\n{lines}", ["Trust", "Cancel"]) != "Trust":
        return None
    return make_server(candidate.address, problem.fingerprint, candidate.cookies)


def sign_in(candidate):
    """Asks whatever is needed to get into the server, and then uses it."""
    global server, user, cameras, trouble, signed_out, opened, events, thumbs, shown
    name = user
    while True:
        try:
            profile = candidate.profile()
            found = candidate.cameras()
            break
        except Untrusted as problem:
            candidate = approve(candidate, problem)
            if not candidate:
                return
        except SignInNeeded:
            name = app.input("Sign in to Frigate", label="User name", value=name, button="Next")
            if not name:
                return
            password = app.input("Sign in to Frigate", label="Password", password=True, button="Sign in")
            if not password:
                return
            try:
                candidate.login(name, password)
                # An answer without a session would ask for the password for ever.
                candidate.profile()
            except Problem as problem:
                if app.dialog("Could not sign in", str(problem), ["Try again", "Cancel"]) != "Try again":
                    return
        except Problem as problem:
            tell("Could not connect", problem)
            return
    with lock:
        server, cameras = candidate, found
        user = profile["username"] if profile["username"] != "anonymous" else ""
        trouble, signed_out, opened, events, shown = "", False, None, None, PAGE
        thumbs = {}
        frames.clear()
    save()


def connect():
    typed = app.input("Connect to Frigate", label="Address", value=server.address if server else "https://", text="Such as https://192.168.1.10:8971", button="Next")
    if typed is None:
        return
    try:
        address = server_address(typed)
    except Problem as problem:
        tell("Could not connect", problem)
        return
    # The same server keeps its session and its certificate.
    same = server and server.address == address
    sign_in(make_server(address, server.pin, server.cookies) if same else make_server(address))


def disconnect():
    global server, user, cameras, trouble, signed_out, opened, events
    if app.dialog("Disconnect from Frigate?", "You have to sign in again afterwards.", ["Disconnect", "Cancel"]) != "Disconnect":
        return
    with lock:
        server, user, cameras, trouble, signed_out, opened, events = None, "", None, "", False, None, None
        frames.clear()
    save()


# The worker


def fetch_frames(source, wanted, height):
    """Returns the last problem, if no camera had a picture."""
    def fetch(camera):
        try:
            write(os.path.join(rosebush.DATA, live_file(camera)), source.latest(camera, height))
        except (SignInNeeded, Untrusted):
            raise
        except Problem as problem:
            return problem
        with lock:
            if source is server:
                frames[camera] = time.monotonic()
        return None

    problems = list(pool.map(fetch, wanted))
    if problems and all(problems):
        raise problems[-1]


def fetch_thumbs(source, wanted):
    global thumbs
    ids = {event["id"] for event in wanted}
    with lock:
        thumbs = {id: file for id, file in thumbs.items() if id in ids}
        free = [name for name in (f"thumbs/{number}" for number in range(MOST)) if name not in thumbs.values()]
    missing = [event for event in wanted if event["id"] not in thumbs]
    # A few at a time, so that they appear one after another and someone can leave.
    for at in range(0, len(missing), 4):
        if wake.is_set():
            return
        some = missing[at:at + 4]
        for event, picture in zip(some, pool.map(source.picture, some)):
            if picture:
                name = free.pop()
                write(os.path.join(rosebush.DATA, name), picture)
                thumbs[event["id"]] = name
            elif event["end"] and time.time() - event["end"] > 300:
                # The recording of something recent may still come.
                thumbs[event["id"]] = None
        show()


def fetch_events(source, of, count):
    global events, more
    if of == "Motion":
        now = time.time()
        found = source.motion([id for id, _ in cameras], now - 86400, now)
    else:
        found = source.reviews(KINDS[of], count + 1)
    with lock:
        if source is not server or (of, count) != (kind, shown):
            return
        events, more = found[:count], len(found) > count
        wanted = events
    show()
    fetch_thumbs(source, wanted)


def look(source):
    """Brings what is on the screen up to date. Returns the seconds until the next time."""
    global cameras
    if cameras is None:
        found = source.cameras()
        with lock:
            if source is server:
                cameras = found
        show()
    camera = opened
    if camera:
        if has_video(camera):
            return RENEW_EVERY
        fetch_frames(source, [camera], 540)
        return ONE_EVERY
    if tab == "Cameras":
        fetch_frames(source, [id for id, _ in cameras], 270)
        return ALL_EVERY
    fetch_events(source, kind, shown)
    return EVENTS_EVERY


def work():
    global cameras, trouble, signed_out
    renewed_at = None
    while True:
        wake.clear()
        source, began, pause = server, time.monotonic(), RENEW_EVERY
        if source and not signed_out:
            try:
                if renewed_at is None or began - renewed_at >= RENEW_EVERY:
                    found = source.cameras()
                    with lock:
                        if source is server:
                            cameras = found
                    renewed_at = began
                if "main" in app.open_views:
                    pause = look(source)
                problem = ""
            except SignInNeeded:
                problem = "signed out"
            except Untrusted:
                problem = "The certificate of the server has changed. Connect again in Settings to check it."
            except Problem as error:
                problem = str(error)
            except Exception as error:
                # Such as an answer that Frigate gives only in another version. The next one may be better.
                print(f"Unexpected: {type(error).__name__}: {error}")
                problem = "Frigate gave an answer that this app does not understand."
            with lock:
                if source is server:
                    if trouble and not problem:
                        # The server is back, and so may be its streams.
                        without_video.clear()
                    signed_out = problem == "signed out"
                    trouble = "" if signed_out else problem
            if problem:
                pause = 10 if "main" in app.open_views else 300
            show()
        wake.wait(max(0.05, pause - (time.monotonic() - began)))


# Using it


@app.on("opened")
def view_opened(event):
    if event["view"] == "main":
        show()
        wake.set()


@app.on("format")
def format_changed(event):
    show()


@app.on("input")
def used(event):
    global opened, tab, kind, shown, events
    part, value = event["id"], event["value"]
    if part == "connect":
        connect()
    elif part == "sign-in" and server:
        sign_in(make_server(server.address, server.pin))
    elif part == "disconnect" and server:
        disconnect()
    with lock:
        if part.startswith("open:"):
            opened = part[len("open:"):]
            without_video.discard(opened)
        elif part == "live" and value and value["state"] == "failed" and opened:
            without_video.add(opened)
        elif part == "back":
            opened = None
        elif part == "tab" and value in TABS:
            tab = value
        elif part == "kind" and value in KINDS and value != kind:
            kind, events, shown = value, None, PAGE
        elif part == "more":
            shown = min(shown + PAGE, MOST)
    show()
    show_settings()
    wake.set()


try:
    with open(SETTINGS, encoding="utf-8") as file:
        settings = json.load(file)
except (FileNotFoundError, ValueError):
    settings = {}
if settings:
    user = settings["user"]
    server = make_server(settings["address"], settings["pin"], settings["cookies"])
relay = Relay(lambda camera: server.stream(camera))
show()
show_settings()
threading.Thread(target=work, daemon=True).start()
app.run()
