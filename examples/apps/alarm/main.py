"""An alarm clock. It rings even when the display is off, and tells Home Assistant when. See docs/apps.md."""

import json
import os
import shutil
import threading
import time
import traceback
from datetime import datetime

import rosebush
import sound
from rosebush import button, card, column, entity, icon, row, slider, spacer, text
from schedule import DAYS, day_name, day_names, due

LONGEST_SNOOZE = 30
"""Minutes"""
RING_FOR = 10 * 60
"""Then it gives up. An alarm that is later than this, because the device was off, does not ring either."""
SAVED = os.path.join(rosebush.DATA, "alarms.json")
SOUND = "alarm.wav"
OWN_SOUND = "own-sound"
"""A copy of the file that someone chose, because the disk that it came from may be gone in the morning."""
SOUND_TYPES = ["mp3", "m4a", "wav", "flac", "ogg"]
MAX_SOUND = 64 * 1024 * 1024
"""Rosebush plays no bigger ones."""
TRY_FOR = 6
"""Seconds of a new sound"""

app = rosebush.App()
# The clock, the question on the screen and the handlers run in different threads.
lock = threading.RLock()
# `quiet` is the media volume from before the alarm, while it rings. `sound` is the name of the chosen file, or empty.
saved = {"alarms": [], "last": 0, "volume": 60, "snooze": 9, "quiet": None, "sound": ""}
try:
    with open(SAVED, encoding="utf-8") as file:
        saved.update(json.load(file))
except FileNotFoundError:
    pass
opened = 0
"""The alarm whose card is open."""
shown = {}
"""The properties that the list has."""
ringing = None


class Ring:
    def __init__(self, alarm):
        self.alarm = alarm
        self.started = time.monotonic()
        self.playing_since = None
        self.next_try = 0.0
        self.complained = False


def save():
    # Under another name first, so that a power cut never leaves half a file.
    with open(SAVED + ".part", "w", encoding="utf-8") as file:
        json.dump(saved, file)
        file.flush()
        os.fsync(file.fileno())
    os.replace(SAVED + ".part", SAVED)


def find(number):
    return next((alarm for alarm in saved["alarms"] if alarm["id"] == number), None)


def shown_time(alarm):
    return app.clock(alarm["hour"], alarm["minute"])


def shown_minutes(minutes):
    return "1 minute" if minutes == 1 else f"{minutes} minutes"


def shown_moment(moment):
    then = time.localtime(moment)
    return app.clock(then.tm_hour, then.tm_min)


# Views


def alarm_card(alarm):
    """What `Alarm` in ui/alarms.slint wants to know."""
    on = bool(alarm["on"] or alarm["snooze"])
    if alarm["snooze"]:
        days = "Ringing" if ringing and ringing.alarm is alarm else "Snoozed until " + shown_moment(alarm["snooze"])
    elif alarm["days"]:
        days = day_names(alarm["days"], app.weekdays())
    else:
        days = day_name(due(alarm), time.time()) if on else "Not scheduled"
    hour, _, period = shown_time(alarm).partition(" ")
    week = [{"id": day, "letter": DAYS[day][0], "name": DAYS[day], "on": day in alarm["days"]} for day in app.weekdays()]
    return {"id": alarm["id"], "time": hour, "period": period, "label": alarm["name"], "days": days, "on": on, "week": week}


def show_alarms():
    """Only what has changed: new properties draw the whole list anew."""
    alarms = sorted(saved["alarms"], key=lambda alarm: (alarm["hour"], alarm["minute"], alarm["id"]))
    properties = {"alarms": [alarm_card(alarm) for alarm in alarms], "opened": opened, "ready": True}
    changed = {name: value for name, value in properties.items() if shown.get(name) != value}
    if changed:
        shown.update(changed)
        app.set_properties("State", **changed)


def settings_view():
    return column(
        card(
            text("Volume"),
            row(icon("mdi:volume-high"), slider("volume", saved["volume"], min=10), gap=16),
        ),
        card(
            text("Snooze for " + shown_minutes(saved["snooze"])),
            row(icon("mdi:alarm-snooze"), slider("snooze", saved["snooze"], min=1, max=LONGEST_SNOOZE), gap=16),
        ),
        card(
            text("Sound"),
            row(icon("mdi:music-note"), text(saved["sound"] or "Built-in, louder and louder", grow=1), gap=16),
            row(
                spacer(),
                button("built-in-sound", "Use the built-in one", style="text") if saved["sound"] else None,
                button("choose-sound", "Choose a file", style="tonal"),
                gap=8,
            ),
        ),
    )


def show():
    """Brings every view, and Home Assistant, up to date."""
    with lock:
        times = [(moment, alarm) for alarm in saved["alarms"] if (moment := due(alarm))]
        moment, alarm = min(times, key=lambda pair: pair[0]) if times else (None, None)
        day, hour = (day_name(moment, time.time()), shown_moment(moment)) if moment else ("", "")
        show_alarms()
        app.show(settings_view(), view="settings")
        app.show(card(
            row(icon("mdi:alarm" if moment else "mdi:alarm-off"), text(day or "Alarm", "title")),
            spacer(),
            text(hour or "Not set", "headline"),
            text(alarm["name"] or day_names(alarm["days"], app.weekdays()) or "Once", "label") if alarm else None,
            color="primary-container" if moment else "surface-container-high",
        ), view="next")
        app.set_state("next_alarm", datetime.fromtimestamp(moment).astimezone().isoformat() if moment else None)
        app.set_state("ringing", ringing is not None)


# Ringing


def set_volume(percent):
    try:
        app.set_volumes(media=percent)
    except rosebush.Refused as error:
        print(f"The volume stays: {error}")


def start(alarm):
    global ringing
    with lock:
        now = time.time()
        # If the program dies now, the snooze makes it ring again at once.
        alarm.update(snooze=now, since=now, on=alarm["on"] and bool(alarm["days"]))
        if saved["quiet"] is None:
            saved["quiet"] = app.volumes["media"]
        ringing = Ring(alarm)
        save()
        set_volume(saved["volume"])
        show()
        threading.Thread(target=question, args=(ringing,), daemon=True).start()


def question(ring):
    try:
        answer = app.alert(shown_time(ring.alarm), ring.alarm["name"] or "It is time.", ["Stop", f"Snooze {saved['snooze']} min"])
    except rosebush.Refused as error:
        print(f"Nobody can answer on the screen: {error}")
        return
    # It closes by itself if the display goes away, and then someone may still be asleep.
    end(ring, snooze=answer != "Stop")


def end(ring, snooze):
    """Whoever comes first ends it: the screen, Home Assistant or the clock."""
    global ringing
    with lock:
        if ring is None or ringing is not ring:
            return False
        ringing = None
        ring.alarm["snooze"] = time.time() + saved["snooze"] * 60 if snooze else None
        quiet, saved["quiet"] = saved["quiet"], None
        save()
        if ring.playing_since is not None:
            app.stop()
        set_volume(quiet)
        show()
        return True


def tell(message):
    """Takes the place of the question, which would otherwise stay on the screen."""

    def ask():
        try:
            app.dialog("Alarm", message)
        except rosebush.Refused:
            pass

    threading.Thread(target=ask, daemon=True).start()


def tell_snoozed():
    tell(f"Snoozed for {shown_minutes(saved['snooze'])}.")


def keep_ringing(ring):
    now = time.monotonic()
    if now - ring.started > RING_FOR:
        if end(ring, snooze=False):
            tell(f"Nobody stopped the alarm at {shown_time(ring.alarm)}.")
    elif ring.playing_since is None and now >= ring.next_try:
        # An alarm with the wrong sound is better than one without any.
        for file in [OWN_SOUND, SOUND] if saved["sound"] else [SOUND]:
            try:
                app.play(file, title=ring.alarm["name"] or "Alarm", repeat=True)
                ring.playing_since = time.monotonic()
                return
            except rosebush.Refused as error:
                problem = error
        ring.next_try = now + 5
        if not ring.complained:
            ring.complained = True
            app.notify(f"The alarm has no sound: {problem}", tag="sound")


def check_alarms():
    now = time.time()
    for alarm in saved["alarms"]:
        moment = due(alarm)
        if moment is None or moment > now:
            continue
        if now - moment <= RING_FOR:
            return start(alarm)
        alarm.update(snooze=None, since=now, on=alarm["on"] and bool(alarm["days"]))
        save()
        show()
        app.notify(f"The alarm at {shown_time(alarm)} did not ring, because the device was off or busy.")
    if saved["quiet"] is not None:
        # The program died while it rang, and came back too late to go on.
        set_volume(saved["quiet"])
        saved["quiet"] = None
        save()


def watch():
    minute = None
    try:
        while True:
            with lock:
                if ringing:
                    keep_ringing(ringing)
                else:
                    check_alarms()
                # "Tomorrow" becomes "Today" at midnight.
                if minute != (minute := int(time.time() // 60)):
                    show()
            time.sleep(0.5)
    except Exception:
        # Without this thread nothing rings. Rosebush starts the program again.
        traceback.print_exc()
        os._exit(1)


@app.on("playback")
def played(event):
    with lock:
        ring = ringing
        if ring is None or ring.playing_since is None or event["state"] == "playing":
            return
        if event["state"] == "stopped" and time.monotonic() - ring.playing_since <= 1:
            # A speaker that does not work. The clock tries again.
            ring.playing_since = None
            ring.next_try = time.monotonic() + 5
            return
    # Someone used the player, or other music took the speaker.
    if end(ring, snooze=True):
        tell_snoozed()


# Using it


@app.on("format")
def format_changed(event):
    show()


@app.on("input")
def used(event):
    global opened
    part, value = event["id"].replace("State.", ""), event["value"]
    # The other handlers go on while someone chooses.
    if part in ("add", "change-time", "change-label"):
        threading.Thread(target={"add": add, "change-time": change_time, "change-label": change_label}[part], args=value, daemon=True).start()
        return
    if part == "choose-sound":
        threading.Thread(target=choose_sound, daemon=True).start()
        return
    with lock:
        if part == "volume":
            saved["volume"] = round(value)
        elif part == "snooze":
            saved["snooze"] = max(1, min(LONGEST_SNOOZE, round(value)))
        elif part == "built-in-sound":
            saved["sound"] = ""
        elif alarm := find(int(value[0])):
            if part == "open":
                opened = 0 if opened == alarm["id"] else alarm["id"]
            elif part == "switch":
                alarm.update(on=value[1], snooze=None, since=time.time())
            elif part == "toggle-day":
                alarm.update(days=sorted(set(alarm["days"]) ^ {int(value[1])}), since=time.time())
            elif part == "delete":
                saved["alarms"].remove(alarm)
        save()
        show()


def new_alarm(hour, minute):
    saved["last"] += 1
    alarm = {"id": saved["last"], "hour": hour, "minute": minute, "days": [], "name": "", "on": True, "snooze": None, "since": time.time()}
    saved["alarms"].append(alarm)
    return alarm


def add():
    global opened
    if chosen := app.pick_time(hour=7):
        with lock:
            opened = new_alarm(*chosen)["id"]
            save()
            show()


def change_time(number):
    alarm = find(int(number))
    if alarm and (chosen := app.pick_time(hour=alarm["hour"], minute=alarm["minute"])):
        with lock:
            alarm.update(hour=chosen[0], minute=chosen[1], on=True, snooze=None, since=time.time())
            save()
            show()


def change_label(number):
    alarm = find(int(number))
    if alarm and (name := app.input("Label", label="Label", value=alarm["name"])) is not None:
        with lock:
            alarm["name"] = name.strip()
            save()
            show()


def choose_sound():
    """Copies the file and plays the start of it, so that nobody finds out in the morning that it does not work."""
    chosen = app.pick_file("Sound of the alarm", SOUND_TYPES)
    if not chosen:
        return
    copy = os.path.join(rosebush.DATA, OWN_SOUND)
    try:
        if os.path.getsize(chosen) > MAX_SOUND:
            return tell("This file is too big. It can have 64 MB.")
        shutil.copyfile(chosen, copy + ".new")
    except OSError as error:
        return tell(f"Could not copy this file: {error.strerror}")
    with lock:
        if ringing:
            return
        try:
            app.play(OWN_SOUND + ".new", title=os.path.basename(chosen))
        except rosebush.Refused as error:
            os.remove(copy + ".new")
            return tell(str(error))
        os.replace(copy + ".new", copy)
        saved["sound"] = os.path.basename(chosen)
        save()
        show()
    time.sleep(TRY_FOR)
    with lock:
        # An alarm that has started meanwhile has taken its place.
        if not ringing:
            app.stop()


@app.on("entity-command")
def commanded(event):
    snooze = event["entity"] == "snooze"
    if end(ringing, snooze):
        if snooze:
            tell_snoozed()
        else:
            tell("The alarm is off.")


def answer(message):
    try:
        app.speak(message)
    except rosebush.Refused as error:
        print(f"Could not say this: {error}")
        app.notify(message, tag="voice")


@app.on("voice-command")
def said(event):
    """Rosebush's own commands. The manifest says "alarms", so they come here."""
    if event["intent"] == "SetAlarm":
        answer(set_alarm(event["slots"]["hour"], event["slots"]["minute"]))
    elif end(ringing, snooze=event["intent"] == "SnoozeAlarm"):
        # Whatever asked on the screen is answered.
        app.close_dialog()
        if event["intent"] == "SnoozeAlarm":
            answer(f"Snoozed for {shown_minutes(saved['snooze'])}.")
    elif event["intent"] == "StopAlarm" and stop_snoozed():
        answer("The alarm is off.")
    else:
        answer("No alarm is ringing.")


def set_alarm(hour, minute):
    with lock:
        same = (alarm for alarm in saved["alarms"] if (alarm["hour"], alarm["minute"], alarm["days"]) == (hour, minute, []))
        if alarm := next(same, None):
            # Saying it twice should not ring twice.
            alarm.update(on=True, snooze=None, since=time.time())
        else:
            alarm = new_alarm(hour, minute)
        save()
        show()
        return f"Alarm set for {shown_time(alarm)}, {day_name(due(alarm), time.time()).lower()}."


def stop_snoozed():
    with lock:
        snoozed = [alarm for alarm in saved["alarms"] if alarm["snooze"]]
        for alarm in snoozed:
            alarm.update(snooze=None, since=time.time())
        if snoozed:
            save()
            show()
        return bool(snoozed)


if not os.path.exists(os.path.join(rosebush.DATA, SOUND)):
    sound.make(os.path.join(rosebush.DATA, SOUND))
# Home Assistant calls the first one "…_next_alarm", which is what the Today page looks for.
app.set_entities(
    entity("text-sensor", "next_alarm", "Next alarm", icon="mdi:alarm"),
    entity("binary-sensor", "ringing", "Ringing", icon="mdi:bell-ring"),
    entity("button", "stop", "Stop", icon="mdi:alarm-off"),
    entity("button", "snooze", "Snooze", icon="mdi:alarm-snooze"),
)
threading.Thread(target=watch, daemon=True).start()
app.run()
