"""Uses what the example app does not, and shows what came of it. For apps_check."""

import os
import signal
import sys
import time

import rosebush

app = rosebush.App()
seen = []


def show():
    app.show(rosebush.column(
        rosebush.row(*[rosebush.button(name, name) for name in ("home", "sound", "track", "limits", "crash", "leave")], gap=8),
        *[rosebush.text(line, "label") for line in seen], gap=4))


def report(*line):
    seen.append(" ".join(str(word) for word in line))
    show()


@app.on("states")
def states(event):
    for state in event["states"]:
        report(state["entity_id"], state["state"])


@app.on("playback")
def playback(event):
    report("sound", event["state"])


@app.on("playback-command")
def command(event):
    report("command", event["command"])


@app.on("volumes")
def volumes(event):
    report("media volume", event["media"])


@app.on("input")
def pressed(event):
    seen.clear()
    what = event["id"]
    if what == "home":
        app.watch("light.be*")
        app.call("light.turn_on", entity_id="light.bed", brightness_pct=40)
        report("called")
    elif what == "sound":
        app.set_volumes(media=35)
        app.play("chime.flac", title="Chime", artist="Probe", cover="icon.png")
        report("playing")
    elif what == "track":
        app.now_playing("Outside", artist="Someone", length=100, position=10)
        report("track")
    elif what == "limits":
        for kind, data in (("transcribe", {}), ("set-entities", {"entities": []}), ("play", {"source": "../../../etc/passwd"}), ("nonsense", {}), ("show", {"view": "other", "root": {}}), ("call-service", {"domain": "../x", "service": "y"})):
            try:
                app.ask(kind, **data)
                report(kind, "worked")
            except rosebush.Refused as error:
                report(kind, "-", error)
    elif what == "crash":
        os.kill(os.getpid(), signal.SIGKILL)
    elif what == "leave":
        sys.stdout.flush()
        os._exit(0)


print("the probe runs")
time.sleep(0)
show()
app.run()
