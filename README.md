# Librem 5 seL4 OS

A very small OS for the Librem 5: the seL4 kernel, and drivers and a touch GUI in
Rust with no external crates. Status and next steps are in [PLAN.md](PLAN.md).

<p>
  <img src="pictures/lock.png" width="200" alt="Lock screen with the time">
  <img src="pictures/home.png" width="200" alt="Home screen with twelve apps">
  <img src="pictures/maps.png" width="200" alt="Map of the area around Bonn">
  <img src="pictures/note.png" width="200" alt="Writing a note on the screen's keyboard">
</p>

<p>
  <img src="pictures/calendar.png" width="200" alt="Calendar with a marked day">
  <img src="pictures/network.png" width="200" alt="Details of the Wi-Fi connection">
  <img src="pictures/settings.png" width="200" alt="Settings in the light theme">
  <img src="pictures/themes.png" width="200" alt="The five color themes">
</p>

The pictures were taken in QEMU. Map data © OpenStreetMap contributors.

## Build the image
    ./make-image.sh          # writes build/librem5-sel4.img, for an SD card or the phone's storage

It is a raw disk image, not an ISO: the phone's boot loader cannot read ISOs.

You need Rust with the `aarch64-unknown-none` target, Python 3, and the
[Microkit SDK 2.4.0](https://github.com/seL4/microkit/releases/tag/2.4.0)
unpacked in `third_party/`.

## Try it from an SD card (this erases the card)
1. Insert the card and find its name, for example `disk4`:
   `diskutil list external physical`
2. `diskutil unmountDisk /dev/disk4`
3. `sudo dd if=build/librem5-sel4.img of=/dev/rdisk4 bs=1m`
4. `diskutil eject /dev/disk4`

A graphical tool such as balenaEtcher works too.

### Boot the card
Put the card in the phone, switch it off, then hold **Volume Down** while switching
it on. While the phone still has PureOS nothing is written to its own storage, and without
Volume Down it starts PureOS. Files are then only kept in memory, until you switch it off.

## Install it on the phone's own storage (this erases PureOS)
Files are then kept: they get their own 1 GB partition, which later installs leave alone. Give them more room in
Disk > Partitions. After that, use `./update.sh` for new versions: `flash.sh` forgets spare partitions, and looks for the files
only at their first place (where they stay, if you only change their size).
Works on a real phone. Try the same image from an SD card first: afterwards the phone no longer starts
from SD cards, because our own boot loader (`src/bin/boot.rs`) replaces U-Boot. Purism's first stage stays,
because the memory setup in it is closed.

**1. Save the boot loader, while PureOS still runs.** `flash.sh` needs this copy, and it is your way
back. In a terminal on the phone:

    sudo dd if=/dev/mmcblk0boot0 of=boot0.img

If that file is empty (`flash.sh` then says that it has no boot loader), the phone keeps its boot loader
at the start of the main storage. Copy that instead, under the same name:

    sudo dd if=/dev/mmcblk0 of=boot0.img bs=1M count=4

Copy `boot0.img` into a folder named `backup` here, and keep another copy somewhere else. Do not
publish it: it contains closed firmware.

**2. Install, and later update.** `brew install uuu`, then:

    ./make-image.sh
    ./flash.sh

It checks the copy, asks you to type `erase`, and waits for the phone in flash mode: all three
switches off, battery out, hold **Volume Up**, plug in the USB cable, put the battery in. It asks for your
computer's password, because only an administrator may take over the phone in flash mode.

To erase the files too, for example after a forgotten passcode, type `erase files` instead.

Afterwards, switch the three switches on again, or Wi-Fi finds no card. Without the battery the clock may have
stopped. It then starts at 24 December 2026; set it in Settings > Date and time.

| LED while starting | Meaning |
|---|---|
| Blue | loading |
| Purple | seL4 starts next |
| 1 red blink, again and again | the storage does not answer |
| 2 red blinks | there is no system of ours on it |
| 3 red blinks | the system is damaged |

If the phone does not start any more, flash mode still works: it is built into the processor. Run
`./flash.sh` again, or go back to PureOS with Purism's
[librem5-flash-image](https://source.puri.sm/Librem5/librem5-flash-image).

## What the LED says

The LED changes color at each stage. The phone also buzzes briefly whenever it
starts, so a second buzz means that it crashed and restarted.

| LED, in this order | Meaning |
|---|---|
| Green from the start | Only U-Boot, the phone's boot loader, is running |
| Blue | U-Boot found the card |
| Blue, blinking | The card is readable but `loader.img` is not; the normal system starts next |
| Purple, very short | Everything is loaded, seL4 starts next |
| Red, about 1 second | seL4 works, display setup is running |
| Green again | Display is on, touchscreen not found |
| Green and blue | Display and touchscreen both work |

Display setup has 10 steps. If one fails, the LED blinks its number (1 to 5 blinks in
**blue** or 1 to 5 blinks in **green**) and the phone tries again by itself, until it works. The first five tries are quick and without blinking.

| Blinks | Step | Blinks | Step |
|---|---|---|---|
| 1 blue | board revision, power domain | 1 green | start the DSI link |
| 2 blue | clocks | 2 green | panel power |
| 3 blue | reset lines | 3 green | LCDIF (sends the picture) |
| 4 blue | DSI PHY settings | 4 green | panel commands |
| 5 blue | DSI host settings | 5 green | backlight |

If red stays on, a step froze the phone or the display driver crashed.

The serial console (UART1, 115200) prints the same information.
To switch off, hold the power button for a second and choose Shut down. If that does nothing, hold it for
five seconds, or take out the battery.

While the phone charges, the charger chip lights red by itself, without our system. Steady means charging. Blinking about once
a second means that it has stopped because something is wrong, for example a battery that is too hot; then
`phone.py log` has a line "power: charger fault" with the reason.

## Home screen

Hold a finger on an app's tile until it lights up and lifts, and drag it to another place. The others make room. The order is saved with the settings.

## Lock screen, sleep and charging
The phone starts locked: swipe up from the lower half of the screen. Settings > Passcode adds four digits. That keeps
curious people out, but the files are not encrypted. After five wrong tries it waits 30 seconds.

Press the power button to sleep, and again to wake up. Hold it for a second for a menu with Reboot and Shut down; texts
and drawings that are not saved are lost then. In sleep the screen, its
picture signal, the touchscreen and the LEDs are off, and the memory is slowed down. If the phone does not wake, hold the button for ten seconds.
Without a cable the phone suspends 30 seconds later: the processor is off and there is no Wi-Fi. The power button or a cable
wakes it. Settings > Battery shows what the last sleep used. The button needs our boot loader, so it does nothing
when the system starts from an SD card.

`src/bin/power.rs` sets the charger every 10 seconds, if it is not as it should be: at most 1.5 A and 4.19 V, less from
45 C on or below 10 C, nothing from 50 C on or below 1 C, and never more than the cable's other end allows. Settings > Battery shows what flows, and can stop at 80 or 90 % or
charge slowly, with at most 0.5 A.

## USB debugging
Settings > USB debugging > Turn on, then connect the phone to a computer. It appears there as a serial
port that needs no driver, and sends what all programs print, starting with the last 32 KB from before:

    cat /dev/cu.usbmodem*        # macOS; /dev/ttyACM0 on Linux

Every minute there is a line about power. "mA" is what flows into the battery; without a cable it is negative, and
then it is all that the phone uses. After that: how it may charge, what the cable allows, and the charger's registers.
The last hours are kept, so unplug the phone for a while, then connect and read.

### Control the phone
    python3 tools/phone.py unlock , tap Settings , screen a.png

shows a picture of the screen, taps, swipes, types, presses the power button and restarts the phone. `phone.py` alone lists all
that it can do. For finding faults:

    python3 tools/phone.py log              # the newest 256 KB of texts, with the time since the start
    python3 tools/phone.py log before       # of the start before this one, from the storage
    python3 tools/phone.py work 10          # which programs keep the processor busy
    python3 tools/phone.py measure 20       # what the phone uses, from the battery alone
    python3 tools/phone.py sleep 120        # the same asleep

The passcode still has to be typed, and there is no command that reads files. But whoever has the cable sees what is on the
screen and can use the phone when it is not locked. The texts are also kept as "System log" in Files > Config: saved
before sleep, restart and shutdown, and every ten minutes if there is something new. They have no passwords, network names, phone numbers or messages.

If it does not work, the number after "Details" says
how far it got. It is the sum of: 1 bus reset, 2 connected, 4 asked what we are, 8 accepted, 16 a command
failed. 1001 to 1004: the controller does not start (`Error` in `src/usb.rs`; 4 is the power).

### Update the system over USB
With USB debugging on and the cable connected, on the Mac or Linux computer:

    ./update.sh

This builds the system, sends it, and the phone restarts with it. Your files stay. Save an open note first. The phone
writes the new system beside the old one, checks it, and only then switches, so a pulled cable or an empty battery leaves
the old one in use. It does not go back by itself if the new system starts but does not work: then use `./flash.sh`.
The first system that knows this has to be installed with `./flash.sh`. It works only if the system is on the phone's own
storage, and does not replace our boot loader.

While USB debugging is on, whoever has the cable can replace the system, also if the phone is locked. Turn it off
when you do not need it.

## Test without the phone
    ./run-qemu.sh            # the GUI in a window, the mouse is the finger, its right button the power button
    python3 tools/phone.py state     # controls that one too, if no phone is connected
    ./build.sh qemu && python3 tests/gui.py     # GUI, and files after a power cut
    rustc --edition 2021 --test -O tests/fs.rs -o build/fs-test && build/fs-test
    tests/exfat.sh           # macOS checks and reads volumes that our filesystem made
    rustc --edition 2021 --test -O tests/sdio.rs -o build/sdio-test && build/sdio-test
    python3 tests/wpa.py > build/wpa_messages.rs     # needs openssl; for the next two
    rustc --edition 2021 --test -O tests/wpa.rs -o build/wpa-test && build/wpa-test
    rustc --edition 2021 --test -O tests/sae.rs -o build/sae-test && build/sae-test
    rustc --edition 2021 --test -O tests/brcm.rs -o build/brcm-test && build/brcm-test
    rustc --edition 2021 --test -O tests/net.rs -o build/net-test && build/net-test   # --ignored: asks the real internet
    rustc --edition 2021 --test -O tests/emmc.rs -o build/emmc-test && build/emmc-test
    rustc --edition 2021 --test -O tests/parts.rs -o build/parts-test && build/parts-test
    rustc --edition 2021 --test -O tests/squash.rs -o build/squash-test && build/squash-test   # brew install squashfs
    rustc --edition 2021 --test -O tests/usb.rs -o build/usb-test && build/usb-test
    rustc --edition 2021 --test -O tests/update.rs -o build/update-test && build/update-test
    python3 tests/update.py  # update.sh's program with pretend phones
    rustc --edition 2021 --test -O tests/date.rs -o build/date-test && build/date-test
    rustc --edition 2021 --test -O tests/charger.rs -o build/charger-test && build/charger-test
    rustc --edition 2021 --test -O tests/press.rs -o build/press-test && build/press-test
    rustc --edition 2021 --test -O tests/theme.rs -o build/theme-test && build/theme-test
    rustc --edition 2021 --test -O tests/rtc.rs -o build/rtc-test && build/rtc-test
    rustc --edition 2021 --test -O tests/memory.rs -o build/memory-test && build/memory-test
    rustc --edition 2021 --test -O tests/tcp.rs -o build/tcp-test && build/tcp-test
    rustc --edition 2021 --test -O tests/map.rs -o build/map-test && build/map-test
    python3 tests/ecdsa.py > build/ecdsa_vectors.rs
    rustc --edition 2021 --test -O tests/ecdsa.rs -o build/ecdsa-test && build/ecdsa-test
    rustc --edition 2021 --test -O tests/touch.rs -o build/touch-test && build/touch-test
    tests/tls.sh             # needs openssl from Homebrew; "tests/tls.sh live" asks the servers of OpenStreetMap and GNOME once
    rustc --edition 2021 --test -O tests/gps.rs -o build/gps-test && build/gps-test
    rustc --edition 2021 --test -O tests/modem.rs -o build/modem-test && build/modem-test
    rustc --edition 2021 --test -O tests/sound.rs -o build/sound-test && build/sound-test
    rustc --edition 2021 --test -O tests/photo.rs -o build/photo-test && build/photo-test && python3 tests/qoi.py
    python3 tests/network.py build/qemu/modem   # while run-qemu.sh runs: a pretend phone network
    python3 tests/imx.py     # the phone's drivers and boot loader on an emulated i.MX8M Mini
    python3 tests/firmware.py # the firmware for that machine, which can suspend like the phone's
    python3 tests/kernel.py  # our kernel (kernel/build.py): 5000 suspends in a row
    python3 tests/bootarea.py    # flash.sh with a fake uuu

## Files
| | |
|---|---|
| `src/rt.rs` | seL4 system calls, event loop, console, delays |
| `src/imx.rs` | clocks, pins, GPIO, LED, I2C |
| `src/fs.rs` | the filesystem: exFAT, with one directory and room for 65536 files |
| `src/parts.rs` | the partitions, and how they change without losing files |
| `src/store.rs` | how the GUI asks the storage program for files |
| `src/gfx.rs`, `src/input.rs`, `src/date.rs` | drawing, touch events, dates |
| `src/bin/gui/` | the apps: `main.rs` what they do, `view.rs` how they look, `keyboard.rs` text fields for all of them, `lock.rs` lock screen and sleep, `home.rs` moving the tiles |
| `src/bin/gps.rs`, `src/gps.rs` | the GPS chip and its text |
| `src/bin/camera.rs`, `src/camera.rs`, `src/photo.rs` | the cameras, and from their raw pictures to photos |
| `src/bin/modem.rs`, `src/host.rs`, `src/modem.rs`, `src/sms.rs` | the modem: its power, USB, commands and messages |
| `src/bin/sound.rs`, `src/sound.rs` | the sound of calls |
| `src/bin/maps.rs`, `src/map.rs`, `src/places.rs`, `src/maps.rs` | the map: gets and draws it, reads tiles and places, and what the GUI sees |
| `src/packets.rs`, `src/tcp.rs`, `src/tls.rs`, `src/cert.rs`, `src/ecdsa.rs`, `src/sha384.rs`, `src/http.rs` | its way to the internet, through the Wi-Fi program |
| `src/rtc.rs` | the clock chip's registers, and a clock that goes on without it |
| `kernel/` | what we add to seL4 so that the phone can suspend, `build.py` to build it, and in `sdk/` the finished kernels that `build.sh` uses |
| `src/memory.rs` | slows the memory down in sleep |
| `src/theme.rs` | the five color themes |
| `src/bin/display.rs`, `touch.rs`, `clock.rs`, `wifi.rs` | the drivers on the phone |
| `src/bin/power.rs`, `src/charger.rs` | keeps charging within safe limits, and prints once a minute what battery and charger measure |
| `src/battery.rs` | what the GUI sees of the battery |
| `src/bin/button.rs`, `src/press.rs` | the power button, short and long presses, reboot and shut down |
| `src/sdio.rs`, `src/brcm.rs`, `src/scan.rs`, `src/wifi.rs` | how to talk to the Wi-Fi card, its Broadcom chip and the firmware on it, and what the GUI sees of it |
| `src/join.rs`, `src/wpa.rs`, `src/sae.rs`, `src/net.rs` | join a network, WPA2 and WPA3, and address and time |
| `src/bin/storage.rs`, `src/emmc.rs`, `src/usdhc.rs` | files on the phone, its storage chip, and the controller of that and the Wi-Fi card |
| `src/nor.rs`, `src/squash.rs` | the flash chip with the Wi-Fi firmware (read only), and how to unpack it |
| `src/usb.rs`, `src/bin/usb.rs`, `src/log.rs`, `src/control.rs`, `src/bin/gui/remote.rs` | USB debugging: the serial port, its clocks and power, the shared text, and the commands |
| `tools/phone.py` | controls the phone from the computer |
| `src/bin/boot.rs` | our boot loader |
| `tools/sdimage.py`, `tools/bootarea.py` | make the disk image; put our loader into the phone's boot area |
| `src/bin/qemu_*.rs` | stand-ins used only in QEMU |
| `tools/roots.py`, `src/roots/` | the certificates that the system trusts, from Mozilla |
| `tools/mkexfat.rs` | creates an empty filesystem in a new file |
| `update.sh`, `tools/update.py`, `src/update.rs` | send a new system over USB, and take it on the phone |
| `system/*.system` | which program may use which device |

## License
GPL-2.0-only, see [LICENSE](LICENSE); the display setup follows Linux drivers, which have the same license.
The certificates in `src/roots/` come from Mozilla's list, which is under the MPL-2.0.

## Wi-Fi
Settings > Wi-Fi > Turn on, then tap a network. It needs WPA2, WPA3 or no password at all. A network that offers both WPA2 and
WPA3 is joined with WPA3; one that was saved with WPA2 stays so until you forget it and enter the password again. Protected management messages (PMF) are used wherever the network has them.
The phone remembers one network and joins it by itself, also after a restart. Tap it again to see its state or to
forget it. Once connected, the clock is set from the internet every 6 hours; choose your time zone in Settings > Date and time.
For WPA2 only a key made from the password is saved, but WPA3 needs **the password itself**. Neither is encrypted on the phone.
Forgetting the network overwrites it.

Tap the joined network for its details: signal, speed, addresses, router and DNS server. Settings > Wi-Fi > Options has the
DNS server and the address (MAC) that networks see: made up for each network (as it comes), a new one each time, or the
phone's own, if a network only lets in addresses that it knows.

The time goes into the phone's clock chip, so it stays without Wi-Fi.

## Maps
Move the map with a finger, zoom with two fingers or with - and +. It needs Wi-Fi and the time. The map comes from OpenStreetMap
([policy for its tiles](https://operations.osmfoundation.org/policies/vector/)).

"GPS" switches the receiver on and brings the map to where you are. The first time can take some minutes, and it needs the open sky.
It is off again when you leave the map or the phone sleeps.

The search asks [Photon](https://photon.komoot.io), a free service of Komoot with OpenStreetMap's data; it sees what you search for. Heavy use
is not allowed. Other servers: Settings > Map servers; an empty field brings the usual one back. A server like Nominatim works too, but
read [the policy of OpenStreetMap's own](https://operations.osmfoundation.org/policies/nominatim/) first.

Which certificates are trusted comes from Mozilla's list. Building never downloads it. To update it (a few times a year is enough), then build again:

    python3 tools/roots.py

## Calls and messages
Settings > Mobile network > Turn on, with the cellular switch on. If the SIM card has a PIN, type it in Phone. A call shows over everything else and wakes the
phone, also from suspend; the modem therefore needs power in sleep too. In a call "Loud" is the loudspeaker. Messages are SMS only: for one with
pictures (MMS) there is only a note. **Not tried on a real phone yet, so do not rely on it for emergency calls.**

## Camera
"Take" makes a photo, a tap on the picture focuses the rear camera, "Turn" changes to the other camera, and "Photos" shows what is saved: QOI files in
Files > Pictures. The camera switch must be on. It works on a real phone, with about 6 pictures a second on the screen; the rear camera sometimes takes a few seconds to start.

## Wi-Fi firmware
The Wi-Fi chip needs closed firmware from its maker. It is not part of this project: the Wi-Fi driver reads
it from the phone's small flash chip, where Purism puts it. Nothing is ever written to that chip.

Settings > Wi-Fi shows up to 10 networks, the strongest first; hidden ones are left out. If something
fails, the number after "Details" says where: thousands are the step (1 to 9 the chip and its firmware, 10 to 12
the flash chip, 13 to 17 the first commands, 18 the search,
19 to 24 joining), the last digit is the error (`src/sdio.rs`, or
`src/squash.rs` for steps 10 to 12). USB debugging also shows the firmware's own number for a refusal.
