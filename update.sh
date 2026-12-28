#!/bin/sh
# Build the system and send it to the phone over the USB cable. Settings > USB debugging must be on.
set -eu
cd "$(dirname "$0")"
./build.sh librem5
exec python3 tools/update.py build/librem5/loader.img
