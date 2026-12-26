"""Receives files and messages from LocalSend. See docs/apps.md, and localsend.py for the protocol."""

import json
import os
import shutil
import threading
import time

import rosebush
from localsend import Receiver, free_name
from rosebush import button, card, column, icon, icon_button, image, list_item, progress, row, spacer, switch, text, text_field

SETTINGS = os.path.join(rosebush.DATA, "settings.json")
NAME = "LocalSend"
FILES = os.path.join(rosebush.FILES, NAME)
"""In the folder that all apps share, so that they can use what arrives. Rosebush finds a file there as NAME/file."""
PAGE = 50
"""How many files the list shows before someone asks for more."""
KINDS = {
    "picture": ("mdi:image-outline", (".png", ".jpg", ".jpeg", ".webp")),
    "sound": ("mdi:music-note", (".mp3", ".wav", ".flac", ".ogg", ".m4a")),
    "text": ("mdi:file-document-outline", (".txt", ".md", ".log", ".csv", ".json")),
    "video": ("mdi:video-outline", (".mp4", ".mov", ".mkv", ".webm")),
    "archive": ("mdi:folder-zip-outline", (".zip", ".gz", ".7z", ".tar")),
}

app = rosebush.App()
# Files arrive in threads of their own.
lock = threading.RLock()
settings = {"name": "Rosebush", "accept": False}
try:
    with open(SETTINGS, encoding="utf-8") as file:
        settings.update(json.load(file))
except FileNotFoundError:
    pass
opened = None
"""The name of the file that is open."""
shown = PAGE
drawn = 0.0


def path(name):
    return os.path.join(FILES, name)


def kind(name):
    end = os.path.splitext(name)[1].lower()
    return next((kind for kind, (_, ends) in KINDS.items() if end in ends), "")


def received():
    """All files as (time, size, name), the latest first."""
    with os.scandir(FILES) as entries:
        files = [(entry.stat(), entry.name) for entry in entries if not entry.name.startswith(".")]
    return sorted(((about.st_mtime, about.st_size, name) for about, name in files), reverse=True)


def size(number):
    for unit in ("bytes", "kB", "MB"):
        if number < 1000:
            return f"{number:.0f} {unit}"
        number /= 1000
    return f"{number:.1f} GB"


def moment(then):
    then, now = time.localtime(then), time.localtime()
    return app.clock(then.tm_hour, then.tm_min) if then[:3] == now[:3] else time.strftime("%d %b %Y", then).lstrip("0")


def files(count):
    return "1 file" if count == 1 else f"{count} files"


# Views


def transfer(offer):
    done = len(offer.done())
    return card(
        row(text(f"Receiving from {offer.sender}", "title"), spacer(), button("cancel", "Cancel", style="outlined")),
        text(f"{done} of {files(len(offer.files))}, {size(offer.received)} of {size(offer.size)}"),
        progress(100 * offer.received / offer.size if offer.size else None),
        color="primary-container",
    )


def open_file(name):
    what = kind(name)
    if what == "picture":
        content = image(f"{NAME}/{name}", grow=1)
    elif what == "text":
        with open(path(name), encoding="utf-8", errors="replace") as file:
            start = file.read(5000)
        content = card(text(start if len(start) < 5000 else start + "…"))
    else:
        content = column(spacer(), icon(KINDS[what][0] if what else "mdi:file-outline", width=64), text(size(os.path.getsize(path(name)))), spacer(), align="center", grow=1)
    return column(
        row(
            icon_button("back", "mdi:arrow-left", style="text"),
            text(name, "title"),
            spacer(),
            icon_button("play", "mdi:play", style="filled") if what == "sound" else None,
            icon_button("delete", "mdi:delete-outline"),
        ),
        content,
    )


def file_list(all_files):
    items = [
        list_item("open:" + name, name, f"{size(length)}, {moment(then)}", icon=KINDS[kind(name)][0] if kind(name) else "mdi:file-outline")
        for then, length, name in all_files[:shown]
    ]
    return column(*items, button("more", "Show more", style="text") if len(all_files) > shown else None, gap=8)


def show():
    """Brings all views up to date."""
    global opened, drawn
    with lock:
        drawn = time.monotonic()
        all_files, offer = received(), receiver.offer
        if opened and not os.path.exists(path(opened)):
            opened = None
        if opened:
            main = open_file(opened)
        elif all_files:
            main = file_list(all_files)
        else:
            main = column(
                spacer(), icon("mdi:inbox-arrow-down", width=64), text("Ready to receive", "headline"),
                text(f"Open LocalSend on a device in the same network, and choose \"{settings['name']}\"."), spacer(), align="center",
            )
        if offer and offer.accepted:
            main = column(transfer(offer), {**main, "grow": 1} if opened or all_files else None)
        app.show(main)
        app.show(column(
            card(text("Name for other devices"), text_field("name", "Name", settings["name"])),
            card(switch("accept", "Accept files without asking", settings["accept"], detail="Then anyone in this network can put files on this device.")),
            card(
                row(
                    column(
                        text(f"{files(len(all_files))}, {size(sum(length for _, length, _ in all_files))}"),
                        text(f"{size(shutil.disk_usage(FILES).free)} free. They stay when you uninstall the app.", "label"),
                        gap=4,
                    ),
                    button("delete-all", "Delete all", style="outlined", disabled=not all_files),
                ),
            ),
            text(f"Port {receiver.port}, " + ("encrypted" if receiver.identity else "not encrypted because openssl is missing"), "label"),
        ), view="settings")


# What LocalSend calls


def later(function, *values):
    threading.Thread(target=function, args=values, daemon=True).start()


def dialog(title, message, buttons=("OK",)):
    """The button, or "" if someone closed it or another dialog took its place."""
    try:
        return app.dialog(title, message, buttons)
    except rosebush.Refused as error:
        print(f"No question on the screen: {error}")
        return ""


class Screen:
    def ask(self, offer, answer):
        if settings["accept"]:
            answer(True)
            return
        names = [file.name for file in offer.files.values()]
        listed = ", ".join(names[:3]) + (f" and {len(names) - 3} more" if len(names) > 3 else "")
        later(lambda: answer(dialog(f"{files(len(names))} from {offer.sender}?", f"{listed}\n{size(offer.size)}, from {offer.ip}", ["Accept", "Decline"]) == "Accept"))

    def withdraw(self, offer, reason):
        # Takes the place of the question.
        later(dialog, f"{files(len(offer.files))} from {offer.sender}", reason + ".")

    def message(self, sender, message):
        global opened
        with lock:
            name = free_name(FILES, f"Message from {sender}.txt".replace("/", "-"))
            with open(path(name), "w", encoding="utf-8", errors="replace") as file:
                file.write(message)
            opened = name
            show()
        later(dialog, f"Message from {sender}", message if len(message) <= 400 else message[:400] + "…")

    def progress(self):
        if time.monotonic() - drawn > 0.5:
            show()

    def finish(self, offer, reason):
        global opened
        done = offer.done()
        with lock:
            if len(offer.files) == len(done) == 1:
                opened = done[0].name
            show()
        what = done[0].name if len(done) == 1 else files(len(done))
        app.notify(f"{reason}. {what} arrived." if reason and done else reason + "." if reason else what, title=f"From {offer.sender}", tag="received")


# Using it


@app.on("format")
def format_changed(event):
    show()


@app.on("input")
def used(event):
    global opened, shown
    part, value = event["id"], event["value"]
    if part.startswith("open:"):
        opened = part[len("open:"):]
    elif part == "back":
        opened = None
    elif part == "more":
        shown += PAGE
    elif part == "cancel":
        receiver.stop()
    elif part == "play" and opened:
        app.play(f"{NAME}/{opened}", title=opened)
    elif part == "delete" and opened:
        name = opened
        if dialog("Delete this file?", name, ["Delete", "Keep"]) == "Delete":
            remove(name)
    elif part == "delete-all":
        # Not those that arrive while someone thinks.
        names = [name for _, _, name in received()]
        if dialog(f"Delete {files(len(names))}?", "They cannot be brought back.", ["Delete", "Keep"]) == "Delete":
            for name in names:
                remove(name)
    elif part in ("name", "accept"):
        if part == "name":
            value = value.strip() or "Rosebush"
            receiver.rename(value)
        settings[part] = value
        with open(SETTINGS + ".part", "w", encoding="utf-8") as file:
            json.dump(settings, file)
        os.replace(SETTINGS + ".part", SETTINGS)
    show()


def remove(name):
    try:
        os.remove(path(name))
    except FileNotFoundError:
        pass


def bring_over():
    """Version 1.0 kept the files in the app's own folder."""
    old = os.path.join(rosebush.DATA, "received")
    if os.path.isdir(old):
        os.makedirs(FILES, exist_ok=True)
        for name in os.listdir(old):
            if not name.startswith("."):
                shutil.move(os.path.join(old, name), path(free_name(FILES, name)))
        shutil.rmtree(old)


bring_over()
receiver = Receiver(rosebush.DATA, FILES, settings["name"], Screen())
show()
receiver.start()
app.run()
