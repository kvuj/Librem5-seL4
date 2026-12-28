#!/bin/sh
# Build the OS and the image to flash: build/librem5-sel4.img
set -eu
cd "$(dirname "$0")"
./build.sh librem5
python3 tools/sdimage.py build/librem5-sel4.img build/librem5/loader.img boot.cmd
# Our boot loader, for flash.sh. It is a program of its own, at another address.
cargo rustc -q --release --bin boot --target-dir build/boot -- -Clink-arg=--defsym=BASE=0x40200000
ls -lh build/librem5-sel4.img
echo "Write this file to an SD card, or run ./flash.sh. See README.md."
