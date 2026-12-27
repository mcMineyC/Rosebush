#!/usr/bin/env python3
"""Makes the zip file of an app, with Rosebush's Python file beside its programs.

    scripts/pack_app.py examples/apps/plant dist/
"""

import json
import os
import sys
import zipfile

if len(sys.argv) != 3:
    sys.exit(__doc__)
folder, target = sys.argv[1:]
with open(os.path.join(folder, "manifest.json"), encoding="utf-8") as file:
    manifest = json.load(file)


def add(package, path, name):
    """Without the time of the file, so that the same app always makes the same zip."""
    about = zipfile.ZipInfo.from_file(path, name)
    about.date_time = (1980, 1, 1, 0, 0, 0)
    about.compress_type = zipfile.ZIP_DEFLATED
    with open(path, "rb") as file:
        package.writestr(about, file.read())


os.makedirs(target, exist_ok=True)
result = os.path.join(target, f"{manifest['id']}-{manifest['version']}.zip")
sdk = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "sdk", "python", "rosebush.py")
# Under another name first, so that Rosebush never finds half a file.
with zipfile.ZipFile(result + ".part", "w", zipfile.ZIP_DEFLATED) as package:
    for place, folders, names in os.walk(folder):
        folders[:] = sorted(name for name in folders if name != "__pycache__" and not name.startswith("."))
        for name in sorted(names):
            if not name.startswith("."):
                path = os.path.join(place, name)
                add(package, path, os.path.relpath(path, folder))
    if not os.path.exists(os.path.join(folder, "rosebush.py")):
        add(package, sdk, "rosebush.py")
os.replace(result + ".part", result)
print(result)
