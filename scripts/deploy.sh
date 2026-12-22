#!/bin/sh
# Copy the Pi build over SSH and install it.
# Usage: scripts/deploy.sh pi@raspberrypi.local
set -eu
[ $# = 1 ] || { echo "Usage: $0 user@pi-address"; exit 1; }
cd "$(dirname "$0")/.."
ssh "$1" 'mkdir -p rosebush-install'
scp dist/rosebud dist/rosebush deploy/install.sh deploy/rosebud.service deploy/rosebush.service "$1:rosebush-install/"
ssh -t "$1" 'chmod +x rosebush-install/install.sh && sudo rosebush-install/install.sh'
