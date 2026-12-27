#!/bin/sh
# Run on the Pi: sudo ./install.sh
set -eu
cd "$(dirname "$0")"
[ "$(id -u)" = 0 ] || { echo "Run with sudo."; exit 1; }
[ "$(dpkg --print-architecture)" = arm64 ] || { echo "Needs 64-bit Raspberry Pi OS."; exit 1; }
user="${SUDO_USER:-}"
if [ -z "$user" ] || [ "$user" = root ]; then echo "Run with sudo from your normal account."; exit 1; fi

apt-get update
apt-get install -y libgbm1 libegl1 libgles2 libgl1-mesa-dri libinput10 libudev1 libxkbcommon0 xkb-data libfontconfig1 libasound2 libstdc++6 ca-certificates ffmpeg
# For the hardware of apps. The service would not start with a group that does not exist.
groups=audio
for group in gpio i2c spi dialout plugdev; do
    if getent group "$group" >/dev/null; then groups="$groups $group"; fi
done
# Before the split, rosebush.service was the display itself. This replaces it.
systemctl stop rosebud rosebush 2>/dev/null || true
for name in rosebush rosebud; do
    install -m 755 "$name" "/usr/local/bin/$name"
    sed "s/__USER__/$user/; s/__GROUPS__/$groups/" "$name.service" > "/etc/systemd/system/$name.service"
done
systemctl daemon-reload
systemctl enable rosebush rosebud
systemctl restart rosebush rosebud
sleep 3
systemctl --no-pager --lines=15 status rosebush rosebud
