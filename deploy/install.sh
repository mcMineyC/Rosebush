#!/bin/sh
# Run on the Pi: sudo ./install.sh
set -eu
cd "$(dirname "$0")"
[ "$(id -u)" = 0 ] || { echo "Run with sudo."; exit 1; }
[ "$(dpkg --print-architecture)" = arm64 ] || { echo "Needs 64-bit Raspberry Pi OS."; exit 1; }
user="${SUDO_USER:-}"
if [ -z "$user" ] || [ "$user" = root ]; then echo "Run with sudo from your normal account."; exit 1; fi

apt-get update
apt-get install -y libgbm1 libegl1 libgles2 libgl1-mesa-dri libinput10 libudev1 libxkbcommon0 xkb-data libfontconfig1 libasound2 libstdc++6
systemctl stop rosebush 2>/dev/null || true
install -m 755 rosebush /usr/local/bin/rosebush
sed "s/__USER__/$user/" rosebush.service > /etc/systemd/system/rosebush.service
systemctl daemon-reload
systemctl enable rosebush
systemctl restart rosebush
sleep 3
systemctl --no-pager --lines=15 status rosebush
