#!/bin/sh
# Write the system and our boot loader to the phone's own storage over USB. This erases
# the system that is there (PureOS), but keeps files made with this one. See README.md.
set -eu
cd "$(dirname "$0")"
copy=backup/boot0.img
image=build/librem5-sel4.img
[ -f $copy ] || { echo "Missing $copy: copy it from the phone first, see README.md" >&2; exit 1; }
[ -f $image ] || { echo "Missing $image: run ./make-image.sh first" >&2; exit 1; }
command -v uuu >/dev/null || { echo "Missing uuu: brew install uuu" >&2; exit 1; }

# U-Boot is not installed. It only runs from memory, because it can write the storage.
python3 tools/bootarea.py uboot $copy build/uboot.imx
python3 tools/bootarea.py rust $copy build/boot/aarch64-unknown-none/release/boot build/rust.imx

echo "This erases the system on the phone (PureOS and everything in it, if that is there)."
echo "Files made with this system stay, unless you type \"erase files\"."
printf 'Type "erase" or "erase files" to go on: '
read -r answer
wipe=
case $answer in
    erase) ;;
    # Anything over the start of our filesystem: then the phone makes a new one.
    "erase files") wipe='FB: ucmd mmc write 0x43000000 0x20800 0x10
' ;;
    *) echo "Nothing was changed."; exit 1 ;;
esac

# The steps of Purism's librem5-flash-image: U-Boot writes the boot area, then the storage.
cat > build/flash.lst <<END
uuu_version 1.0.1
CFG: FB: -vid 0x316d -pid 0x4c05
CFG: SDP: -chip MX8MQ -compatible MX8MQ -vid 0x316d -pid 0x4c05
SDP: boot -f uboot.imx
SDPU: delay 1000
SDPU: write -f uboot.imx -offset 0x57c00
SDPU: jump
SDPV: delay 1000
SDPV: write -f uboot.imx -skipspl
SDPV: jump
SDPS: boot -f uboot.imx
FB: ucmd setenv fastboot_buffer 0x43000000
FB: download -f rust.imx
FB: ucmd mmc dev 0 1
FB: ucmd mmc write 0x43000000 0x42 0x1000
FB: ucmd mmc partconf 0 0 1 0
FB: ucmd mmc dev 0 0
${wipe}FB: ucmd setenv fastboot_dev mmc
FB: ucmd setenv mmcdev 0
FB: flash -raw2sparse all $(basename $image)
FB: reboot
FB: Done
END
echo "Now start the phone in flash mode, see README.md."
exec sudo uuu build/flash.lst
