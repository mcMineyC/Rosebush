"""Plays Home Assistant's part for apps_check: follows the entities of the apps with Home Assistant's own
ESPHome library. Takes commands on standard input and reports on standard output."""

import asyncio
import json
import sys

from aioesphomeapi import APIClient, ReconnectLogic
from aioesphomeapi import VoiceAssistantEventType as Event

PORT, KEY = int(sys.argv[1]), sys.argv[2]


def say(what, **data):
    print(json.dumps({"event": what, **data}), flush=True)


async def main():
    client = APIClient("127.0.0.1", PORT, None, noise_psk=KEY)
    known = {}

    async def connected():
        entities, _ = await client.list_entities_services()
        known.clear()
        known.update({entity.object_id: entity for entity in entities})
        names = {entity.key: entity.object_id for entity in entities}
        say("entities", names=[f"{type(entity).__name__[:-4]} {entity.name}" for entity in entities])
        client.subscribe_states(lambda state: hasattr(state, "state") and say("state", entity=names.get(state.key), state=state.state if isinstance(state.state, (bool, float, str)) else int(state.state), missing=getattr(state, "missing_state", False)))
        # Apps only speak and listen while Home Assistant is there.
        client.subscribe_voice_assistant(handle_start=start, handle_stop=stop)

    async def start(*_):
        say("start")
        return 0

    async def stop(aborted):
        say("stop", aborted=aborted)

    async def lost(_):
        say("lost")

    await ReconnectLogic(client=client, on_connect=connected, on_disconnect=lost, name="rosebush").start()
    reader = asyncio.StreamReader()
    await asyncio.get_running_loop().connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)
    while line := (await reader.readline()).decode().strip():
        if line.startswith("hear "):
            client.send_voice_assistant_event(Event.VOICE_ASSISTANT_RUN_START, {})
            client.send_voice_assistant_event(Event.VOICE_ASSISTANT_STT_END, {"text": line[5:]})
            continue
        if line == "end":
            client.send_voice_assistant_event(Event.VOICE_ASSISTANT_RUN_END, None)
            continue
        kind, entity, value = line.split(" ", 2)
        key = known[entity].key
        if kind == "switch":
            client.switch_command(key, value == "on")
        elif kind == "number":
            client.number_command(key, float(value))
        elif kind == "select":
            client.select_command(key, value)
        elif kind == "button":
            client.button_command(key)


asyncio.run(main())
