"""Plays Home Assistant's part for voice_check: connects with Home Assistant's own
ESPHome library, takes commands on standard input and reports on standard output."""

import asyncio
import base64
import functools
import http.server
import json
import os
import struct
import subprocess
import sys
import tempfile
import threading

from aioesphomeapi import APIClient, APIConnectionError, InvalidEncryptionKeyAPIError
from aioesphomeapi import MediaPlayerCommand, TextSensorState
from aioesphomeapi import VoiceAssistantEventType as Event
from aioesphomeapi import VoiceAssistantTimerEventType as Timer

PORT, KEY = int(sys.argv[1]), sys.argv[2]


def say(what, **data):
    print(json.dumps({"event": what, **data}), flush=True)


def loudness(sound):
    samples = struct.unpack(f"<{len(sound) // 2}h", sound[: len(sound) // 2 * 2])
    return round((sum(s * s for s in samples) / max(1, len(samples))) ** 0.5)


def speech(sound):
    """Milliseconds from the first loud moment to the last."""
    moments = [i for i in range(0, len(sound), 640) if loudness(sound[i : i + 640]) > 200]
    return (moments[-1] - moments[0]) // 32 + 20 if moments else 0


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def make_sounds(folder):
    for name, tone, seconds in (("reply", 440, 2), ("announcement", 660, 1.5), ("music", 330, 20)):
        subprocess.run(
            ["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", f"sine={tone}:duration={seconds}",
             "-ar", "48000", "-ac", "1", f"{folder}/{name}.flac"], check=True)


async def main():
    folder = tempfile.mkdtemp()
    make_sounds(folder)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=folder))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_port}"

    # The check first looks at the display without Home Assistant.
    sys.stdin.readline()
    for name, key in (("plaintext", None), ("wrong-key", base64.b64encode(os.urandom(32)).decode())):
        client = APIClient("127.0.0.1", PORT, None, noise_psk=key)
        try:
            await client.connect(login=True)
            say("accepted", client=name)
        except APIConnectionError as error:
            say("refused", client=name, kind=type(error).__name__)

    client = APIClient("127.0.0.1", PORT, None, noise_psk=KEY)

    async def lost(expected):
        say("closed", expected=expected)

    await client.connect(on_stop=lost, login=True)
    info = await client.device_info()
    entities, _ = await client.list_entities_services()
    say("device", name=info.name, friendly=info.friendly_name, mac=info.mac_address,
        features=info.voice_assistant_feature_flags, entities=[type(e).__name__ for e in entities])
    client.subscribe_states(lambda s: say("text", key=s.key, text=s.state) if isinstance(s, TextSensorState)
                            else say("media", state=int(s.state), volume=round(s.volume, 2), muted=s.muted))

    sound = bytearray()

    async def start(conversation, flags, settings, phrase):
        sound.clear()
        say("start", phrase=phrase, volume=settings.volume_multiplier)
        return 0

    async def stop(aborted):
        say("stop", bytes=len(sound), aborted=aborted)

    async def audio(data, *_):
        sound.extend(data)

    async def finished(message):
        say("finished", success=message.success)

    unsubscribe = client.subscribe_voice_assistant(
        handle_start=start, handle_stop=stop, handle_audio=audio, handle_announcement_finished=finished)
    config = await client.get_voice_assistant_configuration(5)
    say("wake-words", available=[w.id for w in config.available_wake_words], active=list(config.active_wake_words))

    send = client.send_voice_assistant_event
    reader = asyncio.StreamReader()
    await asyncio.get_running_loop().connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)
    while line := (await reader.readline()).decode().strip():
        command, _, argument = line.partition(" ")
        if command == "sound":
            say("sound", bytes=len(sound), loudness=loudness(sound), speech=speech(sound))
        elif command == "record":
            asyncio.create_task(record(argument or "0.8"))
        elif command == "hear":
            send(Event.VOICE_ASSISTANT_RUN_START, {})
            send(Event.VOICE_ASSISTANT_STT_START, None)
            send(Event.VOICE_ASSISTANT_STT_VAD_END, None)
            send(Event.VOICE_ASSISTANT_STT_END, {"text": argument})
        elif command in ("reply", "ask"):
            send(Event.VOICE_ASSISTANT_INTENT_END, {"continue_conversation": "1" if command == "ask" else "0"})
            send(Event.VOICE_ASSISTANT_TTS_START, {"text": argument})
            send(Event.VOICE_ASSISTANT_TTS_END, {"url": f"{base}/reply.flac"})
            send(Event.VOICE_ASSISTANT_RUN_END, None)
        elif command == "unreachable":
            # Home Assistant in a container names an address that only it can reach.
            asyncio.create_task(announce(client, "http://192.0.2.1:8123/api/tts_proxy/chime.flac", argument))
        elif command == "broken":
            asyncio.create_task(announce(client, f"{base}/missing.flac", argument))
        elif command == "misheard":
            send(Event.VOICE_ASSISTANT_ERROR, {"code": "stt-no-text-recognized", "message": "No text recognized"})
            send(Event.VOICE_ASSISTANT_RUN_END, None)
        elif command == "end":
            send(Event.VOICE_ASSISTANT_RUN_END, None)
        elif command == "announce":
            asyncio.create_task(announce(client, f"{base}/announcement.flac", argument))
        elif command == "timer":
            client.send_voice_assistant_timer_event(Timer.VOICE_ASSISTANT_TIMER_FINISHED, "1", argument, 60, 0, False)
        elif command == "music":
            client.media_player_command(1, media_url=f"{base}/music.flac")
        elif command == "media":
            client.media_player_command(1, command=MediaPlayerCommand[argument])
        elif command == "volume":
            client.media_player_command(1, volume=float(argument))
        elif command == "wake-word":
            await client.set_voice_assistant_configuration([argument])
        elif command == "leave":
            unsubscribe()


async def record(seconds):
    """Reports what the speaker plays for so long: how loud it is and the pitch of its tone."""
    ffmpeg = await asyncio.create_subprocess_exec(
        "ffmpeg", "-loglevel", "error", "-f", "avfoundation", "-i", ":BlackHole 2ch", "-t", seconds,
        "-ar", "16000", "-ac", "1", "-f", "s16le", "-", stdout=asyncio.subprocess.PIPE, stdin=asyncio.subprocess.DEVNULL)
    sound, _ = await ffmpeg.communicate()
    samples = struct.unpack(f"<{len(sound) // 2}h", sound)
    middle = samples[len(samples) // 4 : len(samples) * 3 // 4]
    crossings = sum((a < 0) != (b < 0) for a, b in zip(middle, middle[1:]))
    say("recorded", loudness=loudness(sound), tone=round(crossings * 8000 / max(1, len(middle)), -1))


async def announce(client, address, text):
    result = await client.send_voice_assistant_announcement_await_response(
        address, 20, text)
    say("announced", success=result.success)


asyncio.run(main())
