#!/bin/sh
# Try the GUI on this computer; the mouse is the finger. Extra options go to QEMU.
# After joining a pretended Wi-Fi network the maps app reaches the real internet.
# tools/phone.py controls it, as it does the phone.
# Saved files stay in build/qemu/files.img; delete it to start afresh.
set -eu
cd "$(dirname "$0")"
./build.sh qemu
disk=build/qemu/files.img
if [ ! -e $disk ]; then
    rustc --edition 2021 -O tools/mkexfat.rs -o build/mkexfat
    build/mkexfat $disk 32
fi
exec qemu-system-aarch64 -machine virt,virtualization=on -cpu cortex-a53 -m size=2G -rtc base=localtime \
    -device loader,file=build/qemu/loader.img,addr=0x70000000,cpu-num=0 \
    -global virtio-mmio.force-legacy=false -device virtio-tablet-device \
    -drive if=none,id=disk,format=raw,file=$disk -device virtio-blk-device,drive=disk \
    -device virtio-serial-device,bus=virtio-mmio-bus.20 -chardev socket,id=usb,path=build/qemu/usb,server=on,wait=off -device virtconsole,chardev=usb \
    -netdev user,id=net -device virtio-net-device,netdev=net \
    -device ramfb -serial mon:stdio -serial unix:build/qemu/modem,server=on,wait=off "$@"
