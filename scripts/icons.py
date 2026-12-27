#!/usr/bin/env python3
"""Draws the icons of Rosebush and of the apps in `examples/apps`, from the round, filled Material Symbols.

    scripts/icons.py

Needs macOS and a network connection. The results are in Git, so this is only for changing them.
"""

import os
import re
import subprocess
import tempfile
import urllib.request

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
SOURCE = "https://fonts.gstatic.com/s/i/short-term/release/materialsymbolsrounded/{}/fill1/48px.svg"

# Tones 90 and 30 of one colour each, the "fixed" pair of Material 3 that suits light and dark themes.
APPS = {
    "alarm": ("alarm", "#ffddb3", "#633f00"),
    "frigate": ("videocam", "#d1e4ff", "#00497d"),
    "immich": ("photo_library", "#ffd8e4", "#633b48"),
    "localsend": ("share", "#9ff2e5", "#005048"),
    "plant": ("potted_plant", "#b7f397", "#205107"),
}
ROSEBUSH = ("local_florist", "#eaddff", "#4f378b")

ANDROID = """<?xml version="1.0" encoding="utf-8"?>
<!-- Made by scripts/icons.py from the Material Symbol "{name}". -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="108dp" android:height="108dp" android:viewportWidth="108" android:viewportHeight="108">
    <group android:scaleX="0.05" android:scaleY="0.05" android:translateX="30" android:translateY="78">
        <path android:fillColor="{colour}" android:pathData="{path}" />
    </group>
</vector>
"""


def glyph(name):
    with urllib.request.urlopen(SOURCE.format(name)) as answer:
        return re.search(r' d="([^"]+)"', answer.read().decode())[1]


def draw(target, icon, size, inset=0.0, corner=0.0):
    """`inset` and `corner` are parts of the size. Without them the colour fills the square."""
    name, container, content = icon
    side = 1 - 2 * inset
    scale = side * 0.58 / 960
    start = (1 - 960 * scale) / 2
    svg = (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{size}" height="{size}" viewBox="0 0 1 1">'
        f'<rect x="{inset}" y="{inset}" width="{side}" height="{side}" rx="{corner}" fill="{container}"/>'
        f'<path transform="translate({start} {start + 960 * scale}) scale({scale})" fill="{content}" d="{glyph(name)}"/></svg>'
    )
    with tempfile.TemporaryDirectory() as folder:
        source = os.path.join(folder, "icon.svg")
        with open(source, "w", encoding="utf-8") as file:
            file.write(svg)
        subprocess.run(["sips", "-s", "format", "png", source, "--out", target], check=True, stdout=subprocess.DEVNULL)


def main():
    os.chdir(ROOT)
    for app, icon in APPS.items():
        draw(f"examples/apps/{app}/icon.png", icon, 256)
    os.makedirs("assets/app", exist_ok=True)
    draw("assets/app/rosebush.png", ROSEBUSH, 512, corner=0.22)
    with tempfile.TemporaryDirectory(suffix=".iconset") as folder:
        for size in (16, 32, 128, 256, 512):
            for scale, suffix in ((1, ""), (2, "@2x")):
                # The margin and corners of Apple's template.
                draw(os.path.join(folder, f"icon_{size}x{size}{suffix}.png"), ROSEBUSH, size * scale, inset=0.098, corner=0.18)
        subprocess.run(["iconutil", "-c", "icns", folder, "-o", "assets/app/rosebush.icns"], check=True)
    with open("android/res/drawable/rosebud.xml", "w", encoding="utf-8") as file:
        file.write(ANDROID.format(name=ROSEBUSH[0], colour=ROSEBUSH[2], path=glyph(ROSEBUSH[0])))


main()
