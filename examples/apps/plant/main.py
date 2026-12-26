"""Watches the soil of a plant and waters it. An example of what a Rosebush app can do: see docs/apps.md."""

import json
import os
import threading
import time

import rosebush
from rosebush import card, choice, column, entity, icon, level_tile, row, slider, spacer, switch, text, text_field, tile, button, progress

app = rosebush.App()
SETTINGS = os.path.join(rosebush.DATA, "settings.json")
MODES = ["Off", "Remind me", "By itself"]


class Plant:
    """Stands in for the hardware. With a real sensor, `moisture` would read an ADC, for example the file
    /sys/bus/iio/devices/iio:device0/in_voltage0_raw, and `pump` would switch a GPIO pin with gpiozero."""

    def __init__(self):
        self.moisture = 47.0
        self.pumping = False

    def pass_time(self, seconds):
        self.moisture += seconds * (4.0 if self.pumping else -0.05)
        self.moisture = max(0.0, min(100.0, self.moisture))

    def pump(self, on):
        self.pumping = on


plant = Plant()
settings = {"name": "Basil", "target": 40, "mode": "Remind me", "note": ""}
try:
    with open(SETTINGS, encoding="utf-8") as file:
        settings.update(json.load(file))
except FileNotFoundError:
    pass
reminded = False
# The clock below and the handlers run in different threads.
lock = threading.RLock()


def change(name, value):
    settings[name] = value
    with open(SETTINGS, "w", encoding="utf-8") as file:
        json.dump(settings, file)
    show()


def show():
    """Brings every view, and Home Assistant, up to date."""
    with lock:
        moisture, dry = round(plant.moisture), plant.moisture < settings["target"]
        app.show(column(
            row(
                card(
                    row(icon("mdi:sprout", width=32), text(settings["name"], "title")),
                    spacer(),
                    text(f"{moisture}%", "display"),
                    text("Too dry" if dry else "The soil is fine"),
                    progress(moisture),
                    color="tertiary-container" if dry else "primary-container",
                ),
                column(
                    tile("water", "Water", "On, tap to stop" if plant.pumping else "Tap to start", icon="mdi:watering-can", on=plant.pumping, grow=1),
                    level_tile("target", "Keep above", settings["target"], icon="mdi:water-percent", grow=1),
                ),
                grow=1,
            ),
            choice("mode", MODES, settings["mode"]),
            row(
                text_field("name", "Name", settings["name"]),
                button("note", "Note", style="tonal", icon="mdi:microphone"),
                button("say", "Say it", icon="mdi:bullhorn"),
            ),
            text(settings["note"], "label") if settings["note"] else None,
        ))
        app.show(card(
            row(icon("mdi:watering-can", width=32), text("Watering", "title"), spacer(), switch("water", "", plant.pumping)),
            text(f"{settings['name']} is kept above {settings['target']}%."),
            spacer(),
            slider("target", settings["target"]),
        ), view="controls")
        app.set_properties("State", moisture=moisture, target=settings["target"], pumping=plant.pumping)
        app.set_state("moisture", moisture)
        app.set_state("pump", plant.pumping)
        app.set_state("target", settings["target"])
        app.set_state("mode", settings["mode"])


def water(on):
    with lock:
        plant.pump(on)
    show()


@app.on("input")
def used(event):
    part, value = event["id"], event["value"]
    if part in ("water", "State.water"):
        water(value if isinstance(value, bool) else not plant.pumping)
    elif part == "target":
        change("target", round(value))
    elif part in ("mode", "name"):
        change(part, value)
        listen_for_commands()
    elif part == "note":
        note = app.transcribe()
        if note and app.dialog("Keep this note?", note, ["Keep", "Drop"]) == "Keep":
            change("note", note)
    elif part == "say":
        app.speak(f"{settings['name']} is at {round(plant.moisture)} percent.")


@app.on("entity-command")
def commanded(event):
    if event["entity"] == "pump":
        water(event["value"])
    elif event["entity"] == "target":
        change("target", round(event["value"]))
    elif event["entity"] == "mode":
        change("mode", event["value"])


def listen_for_commands():
    """The name of the plant is part of the sentences, so they change with it."""
    app.set_voice_commands("""
        [Water]
        (water | start watering) <which>
        which = [my | the] ($name | plant | plants)
        [Stop]
        stop watering [<Water.which>]
        [Moisture]
        how (is | wet is | dry is) <Water.which> [doing]
        [Target]
        keep <Water.which> above (5..95){target} [percent]
        [Note]
        note for <Water.which> *{note}
    """, {"name": ["".join(letter if letter.isalnum() else " " for letter in settings["name"])]}, strip=True)


@app.on("voice-command")
def told(event):
    if event["intent"] == "Water":
        water(True)
        app.speak(f"Watering {settings['name']}.")
    elif event["intent"] == "Stop":
        water(False)
    elif event["intent"] == "Moisture":
        app.speak(f"{settings['name']} is at {round(plant.moisture)} percent.")
    elif event["intent"] == "Target":
        change("target", event["slots"]["target"])
    elif event["intent"] == "Note":
        change("note", event["slots"]["note"])


def watch():
    global reminded
    shown = None
    while True:
        time.sleep(0.5)
        with lock:
            plant.pass_time(0.5)
            dry = plant.moisture < settings["target"]
            if plant.pumping and plant.moisture > settings["target"] + 15:
                plant.pump(False)
            elif dry and settings["mode"] == "By itself":
                plant.pump(True)
            if dry and not reminded and settings["mode"] == "Remind me":
                app.notify(f"{settings['name']} needs water.", tag="dry")
            elif reminded and not dry:
                app.clear_notification("dry")
            reminded = dry and settings["mode"] == "Remind me"
            now = (round(plant.moisture), plant.pumping)
        if now != shown:
            shown = now
            show()


app.set_entities(
    entity("sensor", "moisture", "Moisture", unit="%", class_="moisture"),
    entity("switch", "pump", "Pump", icon="mdi:water-pump"),
    entity("number", "target", "Target", unit="%", min=5, max=95),
    entity("select", "mode", "Mode", options=MODES),
)
listen_for_commands()
threading.Thread(target=watch, daemon=True).start()
app.run()
