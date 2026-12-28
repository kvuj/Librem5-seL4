# U-Boot runs this from the SD card. The LED shows how far it gets (README.md).
# U-Boot itself switches the green LED on, so change color first.
# GPIO numbers: 130 is green, 131 is red, 13 is blue.
gpio clear 130
gpio set 13
if load ${devtype} ${devnum}:${distro_bootpart} 0x41000000 loader.img; then
    usb stop
    dcache flush
    icache flush
    gpio set 131
    go 0x41000000
fi
# Only reached if loading failed. Blink, then U-Boot starts the normal system.
for n in 1 2 3 4 5 6; do
    gpio toggle 13
    sleep 1
done
