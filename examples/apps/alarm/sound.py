"""Makes the sound of the alarm: three beeps every second, louder and louder."""

import array
import math
import os
import sys
import wave

RATE = 22050
SECONDS = 60
STEPS = 12
BEEP = 0.12


def second(volume):
    samples = array.array("h", bytes(2 * RATE))
    length = int(BEEP * RATE)
    for start in (0.0, 0.2, 0.4):
        first = int(start * RATE)
        for index in range(length):
            # Soft edges, or every beep would click.
            edge = min(1.0, index / 200, (length - index) / 200)
            phase = 2 * math.pi * index / RATE
            samples[first + index] = int(32000 * volume * edge * (0.7 * math.sin(880 * phase) + 0.3 * math.sin(1760 * phase)))
    if sys.byteorder == "big":
        samples.byteswap()
    return samples.tobytes()


def make(path):
    with wave.open(path + ".part", "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(RATE)
        for step in range(STEPS):
            file.writeframes(second(0.1 + 0.9 * step / (STEPS - 1)) * (SECONDS // STEPS))
    os.replace(path + ".part", path)
