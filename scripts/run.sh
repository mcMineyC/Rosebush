#!/bin/sh
# Builds and runs the display with its service on this computer. Closing the window stops both.
set -eu
cd "$(dirname "$0")/.."
cargo build -p rosebud -p rosebush
target/debug/rosebush &
service=$!
trap 'kill "$service" 2>/dev/null || true' EXIT INT TERM
target/debug/rosebud "$@"
