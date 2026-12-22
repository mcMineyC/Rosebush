"""Plays Music Assistant's part for sendspin_check with the same Sendspin library:
takes commands on standard input and reports on standard output. Nothing is announced on the network."""

import asyncio
import json
import logging
import math
import struct
import sys

from PIL import Image
from aiosendspin.models.types import MediaCommand
from aiosendspin.noise.keys import Identity
from aiosendspin.noise.trust_store import InMemoryServerPairingStore
from aiosendspin.server import AudioFormat, ClientConnectedEvent, ClientDisconnectedEvent, SendspinServer
from aiosendspin.server.roles.artwork.v1 import ArtworkV1Role
from aiosendspin.server.roles.color.state import Color
from aiosendspin.server.roles.controller import events as control
from aiosendspin.server.roles.metadata.state import Metadata
from aiosendspin.server.roles.player.events import OutputDelayChangedEvent, VolumeChangedEvent

PORT = int(sys.argv[1])
RATE, TONE = 48_000, 330
FORMAT = AudioFormat(sample_rate=RATE, bit_depth=16, channels=2)
# One tenth of a second holds a whole number of waves, so it can repeat.
SOUND = b"".join(struct.pack("<hh", *[round(12000 * math.sin(math.tau * TONE * i / RATE))] * 2) for i in range(RATE // 10))


def say(what, **data):
    print(json.dumps({"event": what, **data}), flush=True)


class Complaints(logging.Handler):
    """Reports what this library tolerates from older players, because other servers do not."""

    def emit(self, record):
        text = record.getMessage()
        # The player's library cannot do without these yet.
        if "non-compliant client" in text and "artwork" not in text:
            say("complaint", text=text)


logging.getLogger("aiosendspin").addHandler(Complaints())
# Images in parts, as in the current specification. This library would send older players one message.
in_parts, whole = (lambda role: False), ArtworkV1Role.uses_single_message_framing
ArtworkV1Role.uses_single_message_framing = in_parts


def cover(*colour):
    """A noisy picture, so that it needs more than one part."""
    noise = Image.effect_noise((1000, 1000), 60)
    return Image.composite(Image.new("RGB", noise.size, colour), Image.merge("RGB", [noise] * 3), Image.new("L", noise.size, 200))


async def main():
    server = SendspinServer(asyncio.get_running_loop(), Identity.generate(), "Test Music", pairing_store=InMemoryServerPairingStore())
    commands = [MediaCommand.PLAY, MediaCommand.PAUSE, MediaCommand.STOP, MediaCommand.NEXT, MediaCommand.PREVIOUS, MediaCommand.SEEK,
                MediaCommand.REPEAT_OFF, MediaCommand.REPEAT_ONE, MediaCommand.REPEAT_ALL, MediaCommand.SHUFFLE, MediaCommand.UNSHUFFLE]
    client, playing = None, None
    names = {
        control.ControllerPlayEvent: "play", control.ControllerPauseEvent: "pause", control.ControllerStopEvent: "stop",
        control.ControllerNextEvent: "next", control.ControllerPreviousEvent: "previous",
    }

    def group_event(_, event):
        if name := names.get(type(event)):
            say("command", command=name)
        elif isinstance(event, control.ControllerSeekEvent):
            say("command", command="seek", position=event.position_ms)
        elif isinstance(event, control.ControllerRepeatEvent):
            say("command", command="repeat", mode=event.mode.value)
            client.group.group_role("controller").set_repeat(event.mode)
        elif isinstance(event, control.ControllerShuffleEvent):
            say("command", command="shuffle", on=event.shuffle)
            client.group.group_role("controller").set_shuffle(event.shuffle)

    def client_event(_, event):
        if isinstance(event, VolumeChangedEvent):
            say("player", volume=event.volume, muted=event.muted)
        elif isinstance(event, OutputDelayChangedEvent):
            say("delay", delay=event.output_delay_ms)

    async def welcome(client_id):
        nonlocal client
        await server.approve_unpaired(client_id)
        fresh = client is None
        client = server.get_client(client_id)
        # The roles become active once the approval has reached the player.
        while len(client.active_role_ids) < 5:
            await asyncio.sleep(0.05)
        if fresh:
            client.add_event_listener(client_event)
            client.group.add_event_listener(group_event)
        controller = client.group.group_role("controller")
        controller.set_supported_commands(commands)
        controller.set_seek_max_ms(200_000)
        info = client.info.device_info
        say("connected", name=client.name, mac=info.mac_address, roles=sorted(client.active_role_ids))

    def server_event(_, event):
        if isinstance(event, ClientConnectedEvent):
            asyncio.create_task(welcome(event.client_id))
        elif isinstance(event, ClientDisconnectedEvent):
            say("disconnected")

    server.add_event_listener(server_event)

    async def stream():
        push = client.group.start_stream()
        while True:
            push.prepare_audio(SOUND, FORMAT)
            await push.commit_audio()
            await push.sleep_to_limit_buffer(3_000_000)

    reader = asyncio.StreamReader()
    await asyncio.get_running_loop().connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)
    while line := (await reader.readline()).decode().strip():
        command, _, argument = line.partition(" ")
        role = client.group.group_role if client else None
        if command == "connect":
            server.connect_to_client(f"ws://127.0.0.1:{PORT}/sendspin", retry_initial_connection=True)
        elif command == "play":
            role("metadata").set_metadata(Metadata(title=argument, artist="Test Band", album="Test Album", track_progress=30_000, track_duration=200_000, playback_speed=1000))
            role("color").set_color(Color(background_dark=(20, 60, 50), background_light=(200, 240, 225), primary=(40, 160, 120), accent=(240, 180, 60), on_dark=(190, 240, 215), on_light=(10, 70, 50)))
            await role("artwork").set_album_artwork(cover(200, 30, 30))
            playing = asyncio.create_task(stream())
        elif command == "pause":
            playing.cancel()
            role("metadata").freeze_progress()
            await client.group.stop()
        elif command == "schedule":
            # The next track, to be shown only when it is heard.
            at = server.clock.now_us() + 2_500_000
            role("metadata").set_metadata(Metadata(title=argument, artist="Next Band", track_progress=0, track_duration=90_000, playback_speed=1000), timestamp_us=at)
            role("color").set_color(Color(background_dark=(70, 20, 60), primary=(200, 60, 160), on_dark=(250, 200, 235)), timestamp_us=at)
            await role("artwork").set_album_artwork(cover(30, 200, 30), timestamp_us=at)
        elif command == "cover":
            # "whole" or "parts", or "none" for no cover.
            ArtworkV1Role.uses_single_message_framing = whole if argument == "whole" else in_parts
            await role("artwork").set_album_artwork(None if argument == "none" else cover(30, 30, 200))
        elif command == "volume":
            role("player").set_volume(int(argument))
        elif command == "mute":
            role("player").set_mute(argument == "on")


asyncio.run(main())
