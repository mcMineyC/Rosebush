"""Plays the videos of examples/video_check.rs and shows what it hears about them."""

import json
import os

import rosebush
from rosebush import button, column, row, text, video

app = rosebush.App()
which, more, heard = "film", {}, {}


def show():
    source = {"film": "film.mp4", "live": "http://127.0.0.1:%s/live" % open(os.path.join(rosebush.DATA, "port")).read(), "broken": "broken.mp4"}[which]
    bar = {"film": rosebush.CONTROLS, "live": ("play", "time", "sound"), "broken": ("play",)}[which]
    app.show(column(
        row(*(button(name, name) for name in ("film", "live", "broken", "pause", "jump", "bare"))),
        text(json.dumps(heard)),
        video(which, source, () if more.get("bare") else bar, grow=1, live=which == "live", playing=more.get("playing"), position=more.get("position")),
    ))
    app.show(video("clip", "film.mp4", muted=True, repeat=True, style="cover", grow=1), view="clip")


@app.on("input")
def used(event):
    global which, more, heard
    part = event["id"]
    if part in ("film", "live", "broken") and event["value"] is None and part != which:
        which, more, heard = part, {}, {}
    elif part == "pause":
        more["playing"] = False
    elif part == "jump":
        more["position"] = 20
    elif part == "bare":
        more["bare"] = True
    elif event["view"] == "main":
        heard = event["value"] or {"tapped": True}
    show()


show()
app.run()
