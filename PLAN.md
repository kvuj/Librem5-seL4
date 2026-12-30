# Librem 5 seL4 OS: plan and progress

**Resuming? Read this file first**, then "Next step" and "Log" at the bottom.

## Rules (from the owner)
- seL4 is the kernel. Userspace and drivers are Rust.
- Very, very simple. Every driver and feature stays very small.
- **Minimal Rust dependencies: fewer than 10 in total, transitive ones included.**
  A seL4 crate is allowed if it simplifies the code. Current count: zero.
- First target: boot to a simple GUI with touch. No GPU acceleration.
- Sleep, buttons and the rest come after it boots.
- One script produces the image, for an SD card or the phone's own storage.
- PureOS may be erased (owner, 2026-12-24). The owner does the flashing.
- Files: at least 65536 of them, names of at least 64 letters (owner, 2026-12-24). No Unix tree.
- Apps are developed in QEMU. No downloads of closed firmware or of Purism's U-Boot.

## Design
| Part | Choice | Why |
|---|---|---|
| Kernel | seL4 from the official Microkit SDK 2.4.0, board `imx8mq_evk` | Same SoC, same RAM range (0x40000000, 3 GB), same UART1 as the phone. Nothing to patch. |
| Runtime | `src/rt.rs`: our own seL4 syscalls and Microkit event loop | Avoids rust-sel4 and its dependency tree |
| `display` PD | power, clocks, D-PHY, DSI, panel, LCDIF, backlight | Owns the display hardware |
| `touch` PD | FT5x06 controller on I2C3, interrupt driven | Sends touch points to the GUI |
| `gui` PD | software drawing into a shared framebuffer | Has no hardware access |
| Apps | all inside `gui`: `main.rs` what they do, `view.rs` how they look | One program is simplest |
| `storage` PD | eMMC and the filesystem; answers the GUI, one request at a time | The GUI never sees the disk |
| `usb` PD | USB debugging: a serial port that sends all texts, passes on commands, and takes updates | Off until the user turns it on |
| `power` PD | charger limits, battery values | Safe charging does not depend on the GUI |
| `maps` PD | gets map tiles from the internet and draws them | What comes from the internet ends here: no files, screen or hardware |
| `button` PD | power button, restart, switch off | Only this one touches its registers |
| `wifi` PD | Wi-Fi card, WPA2, WPA3, address, time | Lowest priority, can not reach files or screen |
| `clock` PD | wakes the GUI every second and answers with the time of the clock chip | Reaches only its I2C bus and a timer. In QEMU: `qemu_clock` |

## Boot chain
**From an SD card:** eMMC U-Boot (already on the phone) -> hold **Vol-** at power on -> USB card reader
-> `boot.scr` on the FAT partition -> load `loader.img` at 0x41000000 -> `go` -> seL4 -> PDs.

**From the phone's storage** (`flash.sh`): Purism's first stage -> ATF -> `src/bin/boot.rs` -> `loader.img` -> seL4.

- The SoC cannot boot from SD itself: the reader is behind a USB2642 hub, which needs U-Boot.
- Purism's boot area (eMMC hardware partition boot0, from sector 0x42): first stage with closed memory
  setup, then at sector 0x300 a FIT container with ATF and U-Boot. `tools/bootarea.py` replaces only
  U-Boot in it. It works on the owner's own copy of that area, so nothing is downloaded.
- `boot.rs` starts at 0x40200000 in EL2, maps memory, reads the place, size and CRC32 of `loader.img` from
  the first block of the disk (`layout` in `src/emmc.rs`), checks it and jumps.
- `flash.sh` installs only our loader (owner, 2026-12-24). U-Boot still runs from memory while flashing, because
  it writes the storage. Back to U-Boot: Purism's own flash script.
- U-Boot looks for its settings at 0x3FE000 of the storage. The image has nothing there.
- The SD image is a raw disk `.img`, not an ISO 9660 file. U-Boot here reads FAT/ext4.

- Purism's U-Boot (2022.10, `upstream/librem5` at source.puri.sm/Librem5/uboot-imx): Vol- sets
  `boot_targets` to `usb0 dhcp mmc1 mmc0`, so without a usable card it starts PureOS.
- Its first stage switches the **green LED on** and buzzes for 50 ms at every start. Green alone
  therefore says nothing about our system. A crash in U-Boot resets the CPU: second buzz.
- `boot.cmd` must not use `dcache off`: the seL4 loader turns off caches and MMU itself.

## Hardware facts (from Linux `imx8mq-librem5*.dts*`)
| Thing | Where |
|---|---|
| Panel | 720x1440, 4-lane DSI. r4 (Evergreen): `ys57pss36bh5gq`. r2/r3: `mlaf057we51`. Only vertical blanking and clock differ |
| LCD 1.8 V enable | GPIO1_5, also powers I2C3 pull-ups |
| LCD bias enable | GPIO1_20, then TPS65132 on I2C2 @ 0x3e |
| Panel reset / touch reset | GPIO1_29 / GPIO1_24, both active low |
| Backlight | LM36922 on I2C3 @ 0x36, enable GPIO3_14 |
| Touch | FT5x06 family on I2C3 @ 0x38, IRQ GPIO1_27 |
| Clock | RV-4162 on I2C1 @ 0x68 (like M41T80), its interrupt GPIO1_9 is not used. The power chip is on the same bus @ 0x4b |
| Battery, charger | MAX17055 @ 0x36 (1.667 milliohms from r4 on, 5 before) and BQ25895 @ 0x6a, both on I2C4 |
| USB-C controller | TPS65982 on I2C1 @ 0x3f; register 0x3f says what the cable's other end allows. Only read |
| Power button | SNVS 0x30370000, interrupt 36, clock gate 71. User mode only gets in after bit 31 of register 4 is set (our boot loader does) |
| Owner's phone | board revision 5 (seen 2026-12-24), so everything for r4 applies |
| Tick | GPT1 (0x302d0000, interrupt 87) from the 32768 Hz clock |
| Volume keys | GPIO1_17 (down), GPIO1_16 (up), active low |
| Status LED | PWM2 blue, PWM4 green, PWM3 red |
| Console | UART1 0x30860000, 115200 |

## Actions
- [x] 1. Confirm boot chain and hardware
- [x] 2. Write this plan
- [x] 3. Fetch Microkit SDK, Rust target `aarch64-unknown-none`, QEMU
- [x] 4. Rust runtime with no crates; hello PD boots in QEMU
- [x] 5. GUI: framebuffer, font, widgets, touch events
- [x] 6. GUI tested in QEMU with a stand-in display and input
- [x] 7. i.MX8MQ drivers: GPIO/pinmux, I2C, clocks, power domain
- [x] 8. i.MX8MQ display: D-PHY, DSI host, panel, LCDIF, backlight
- [x] 9. Touch driver
- [x] 10. LED stage codes, so a failed boot can be diagnosed without a serial cable
- [x] 11. `make-image.sh` -> `build/librem5-sel4.img`
- [x] 12. **On the phone:** first boot, fix what fails
- [x] 13. Filesystem (`src/fs.rs`) and storage program: BFS at first, exFAT since action 38
- [x] 14. Storage on the phone: notes stay after a restart (owner, 2026-12-24)
- [x] 15. Apps in QEMU: clock, notes, phone (demo, no modem), contacts, calendar
- [x] 16. Clock on the phone: runs and kept its time (2026-12-24); without the battery not known
- [x] 17. Files and Disk apps; the keyboard is a part that any app can use (`keyboard.rs`)
- [x] 18. Settings app: Wi-Fi, date and time, about
- [x] 19. Wi-Fi: all stages (card, firmware, search, join, address, time) work on the phone (2026-12-24), see Wi-Fi
- [x] 20. Install on the phone's storage (`flash.sh`) and our boot loader: both work on the phone
- [x] 21. USB debugging: the texts work on the phone, see USB debugging
- [x] 22. List Wi-Fi networks in Settings (Wi-Fi stage 3): works on the phone
- [x] 23. Draw keeps many drawings; Counter removed
- [x] 24. Disk app: about the filesystem, and a partition editor (since 2026-12-27 a real one, see Storage). A new size worked on the phone (2026-12-29, 4.2 s)
- [ ] 25. Less heat, see Heat
- [x] 26. Safe charging, see Charging: the limits are active on the phone (2026-12-24), 0.94 A into the battery at 38 C
- [ ] 27. Brightness slider in Settings: tested in emulation, not confirmed on the phone
- [x] 28. Lock screen with swipe and passcode; power button and sleep, see Lock screen: sleeps and wakes on the phone (2026-12-24)
- [ ] 29. Five color themes (`src/theme.rs`): same as 27
- [ ] 30. Holding Del erases a field or the passcode; a long note only loses one letter, on purpose. On the phone, but not confirmed yet
- [ ] 31. Battery in the top bar and in Settings, with charge limit and slow charging. On the phone, but not confirmed yet
- [ ] 32. LEDs off in sleep. On the phone, but not confirmed yet
- [ ] 33. Hold the power button for a second: menu with Reboot and Shut down. On the phone, but not confirmed yet
- [ ] 34. Time from the internet, with a time zone in Date and time. On the phone, but not confirmed yet
- [ ] 35. Screen, its picture signal and the touch chip off in sleep (part of 25). On the phone, but not confirmed yet
- [x] 36. WPA3 and PMF, see Wi-Fi: stable on the phone at 5 GHz (2026-12-24). At 2.4 GHz the owner's router ended it after 31 s
- [x] 37. Update the system over the USB cable from a script (`./update.sh`), see USB debugging: works on the phone (2026-12-24)
- [x] 38. exFAT instead of BFS: 65551 files, names of 64 letters, see Storage. The phone has made it and reads it (2026-12-24)
- [ ] 39. Partition screen says what each part is for, with full sizes. On the phone, but not confirmed yet
- [ ] 40. The charger or the computer is at times not noticed: found (reversed roles) and corrected, see Charging. Not yet on the phone
- [ ] 41. Networks with WPA2 and WPA3 are joined with WPA3 (owner, 2026-12-24), see Wi-Fi. Not yet on the phone
- [ ] 42. Maps app: draft, see Maps. Tested in QEMU, also with OpenStreetMap's real tiles. Not yet on the phone
- [ ] 43. The time stays without Wi-Fi and after sleep (owner lost it, 2026-12-24), see Clock. Not yet on the phone
- [x] 44. Control over USB (`tools/phone.py`) and stronger logging (owner, 2026-12-27), see USB debugging: works on the phone (2026-12-29)
- [ ] 46. GPS driver and the own place in Maps (owner, 2026-12-29), see GPS. Tested in emulation, not yet on the phone
- [ ] 47. Photo app and viewer for both cameras (owner, 2026-12-29), see Cameras. Both answer on the phone; drivers, app and viewer work on the phone; late starts and the viewfinder's speed fixed in `b203f156`
- [ ] 48. Modem: calls, SMS, MMS, and a call wakes the suspended phone (owner, 2026-12-29), see Modem. Calls with sound, SMS and waking tested in emulation, not yet on the phone. MMS: only a note that one came
- [ ] 45. **Battery in sleep: a couple of percent per hour, too much for a day in a pocket** (owner, 2026-12-27). Next, together with the owner

Later: volume buttons, sleep by itself, deeper sleep, release kernel.

## Heat
The phone was very hot at idle (owner, 2026-12-24, with the system before the clock driver, Wi-Fi on, on the cable).
- The programs are not the reason: all wait for events, the kernel then stops the processor (`wfi`), and the emulated phone
  needs 0.1 % of a processor at idle.
- Fixed: the Wi-Fi card stayed on after a search. Now it only has power while it searches.
  But while it is connected it stays on (since the WPA2 step), also in sleep. That will cost battery and some heat; its
  power saving mode is switched on, how much it helps is not measured.
- Still a bit hot asleep (owner, 2026-12-24, on the cable with USB debugging). The phone's own text says: it **was** charging, 569
  to 614 mA with slow charging on, battery 40 C and steady, Wi-Fi off. And in sleep the panel, the touch chip and the picture
  signal went on, with 60 black pictures a second from memory. **Fixed in the code:** in sleep all three are off (`display.rs`).
- How much the phone itself uses can not be read on the cable. So with USB debugging on and at least 20 %, `power.rs` lets the
  battery feed the phone for 8 s every ten minutes and prints "power: the phone itself uses .. mA". Compare awake and asleep.
  **Awake, on the phone (2026-12-24): 941 to 965 mA, 3.4 to 3.5 W.** That is much. Asleep: not known yet.
- "display: clocks" on the phone: ffc3fc7e 9204701c f07ea3ff ffffff87 ffffffff 7fffffff: 147 of 191 are on. **That is not the reason:**
  of those that Linux would switch off, only three small ones are open.
- **Most likely reason (from the sources, not measured):** the memory ran at full speed, 800 MHz, also in sleep. Now `display.rs`
  slows it down in sleep through the firmware (`src/memory.rs`), as Linux does at idle. The USB hub and the GPS are switched off (since 2026-12-29 the GPS is on while Maps wants the place).
  Risk: if that firmware call hangs, the phone does not wake. Then hold the power button for ten seconds.
- **To measure:** Settings > Battery says "Asleep .. mA" after a sleep without a cable, and the USB text "power: the last sleep used .. mA".
- **Measured on the phone (2026-12-29, on the cable, Wi-Fi connected, USB debugging on, memory at 400 in sleep): awake 990 mA (3.6 W), asleep 634 mA
  (2.35 W).** That empties 4500 mAh in 7 hours. The processor is busy for 0.07 % of the sleep, so it is not our programs.
- **What helped, measured one after the other on the phone (2026-12-29, asleep, on the cable, values vary by 10 to 20 mA):**
  | Step | mA after it |
  |---|---|
  | before | 631 |
  | memory at its lowest speed instead of 400 | 629: not worth it |
  | processor at 0.9 V instead of 1.0 (Linux: 0.85 at our 1000 MHz) | 558 |
  | graphics part: powered down, then its supply (BUCK3) off | 556, 504 |
  | video part: powered down, then its supply (BUCK4) off | 493, 482 |
  | processor at 400 MHz (fresh start value 504) | 484; at 100 MHz 488 |
  | internal bus at 133 MHz | 481: not worth it |
  | clocks of the display (gates 63 and 93) off | 439 |
  Now fixed parts of the system: `switch_off_unused`, `processor` and `sleep` in `display.rs`, `supplies` in `clock.rs`.
  439 mA are 10 hours with 4500 mAh: better, but **not enough**.
- The fixed version runs on the phone (2026-12-29): awake 842 mA (before 1060), asleep **440 mA with the Wi-Fi and the cellular switch off**. With Wi-Fi
  connected it was 439 in the trial: so neither Wi-Fi nor the modem is the main cost.
- Tried after that, in sleep: video PLL off 433, processor PLL off too 431, audio and camera supply off too 427. Little; not built in.
- **Without the cable** (2026-12-29, Wi-Fi and cellular switch off): asleep with USB debugging on 394 mA (929 s), off and restarted 374 mA (758 s).
  At the same battery temperature (30 C) both use about 376: USB is not the reason either. 62 and 59 mAh in ten minutes: **about 8 % per hour**, 12 hours
  from full to empty. What is left is the processor chip and the memory being on at all, so a day needs the real suspend below.
- Turning USB debugging off now also powers the USB part down (`power_off` in `src/bin/usb.rs`), without a restart. **Not yet on the phone.**
- Red blinking light while asleep (owner, 2026-12-29): not ours. Probably the charger chip's own light, which blinks when charging stops because of
  a fault. The battery had 42 to 45 C and that chip stops when it is too hot. Not proved: no log of that time. Now "power: charger fault" says it.
- Slow wake (owner, 2026-12-29): with the old version 1 of 15 wakes took 2.99 s, the others 0.31 s, and the owner's first one too. A command to the panel got
  stuck ("FAILED at step 9"), and the driver blinked for 2.5 s before its second try. Now it tries again at once, up to five times. **On the phone:**
  56 wakes (14 and 42), of which 2 needed the second try: 0.43 s each, all others 0.31 s. One more got stuck while going to sleep.
  All three stuck commands (4c, 4c, 10) were the second of a quick pair, with the link still busy (status 1). So `command` now waits until the link is
  idle and 0.2 ms more. That is the likely cause, not proved: **not yet on the phone**. To check: many wakes, and no "is stuck" in the log.
- That is not enough for a day: see "Real suspend" below.
- Reading a clock address that does not exist (0x30388280) stopped the whole phone; `phone.py` now refuses those.
- The modem has no driver, and its power pin was found low on 2026-12-29, so it is off whatever the switch says. See Modem.
- Later: slow memory while awake too. USB debugging itself also keeps the USB part on.
- Measured on the cable (2026-12-24): battery 43 to 45 C, about 700 mA into it. Without the cable not yet: read the
  lines "power:" after some minutes unplugged, awake and asleep, before changing more.

## Real suspend (planned and begun 2026-12-29)
Goal: processor off and the memory keeping itself while the phone is in the pocket. Now: about 8 % per hour (375 mA).
Expected: 3 to 4 % per hour, a day to a day and a half. The best report found for PureOS on this phone is 3.2 % per hour with all switches
off (owner's forum, June 2025); a Purism developer says 24 h with the modem on. Not measured by us. So: a day, not several.

**What is there (read in the sources, not tried):**
- The phone's firmware is Purism's TF-A 2.0, `1fd3ff86` (text in `backup/boot0.img`; source.puri.sm, `plat/imx/imx8mq/imx8mq_psci.c`). It has
  SYSTEM_SUSPEND (0xC400000E: address to continue at, one value). It puts the memory in self refresh, stops the clocks and switches the processor off.
  The memory's settings are in the chip's own RAM (`dram_timing_saved`), so our system has not overwritten them.
- After it the processor starts empty, in EL2 without MMU, at the address given (0x40000000 or higher). The devices' registers should stay: Linux restores only
  the processor's part of the interrupt controller.
- It wakes only by interrupts told to the firmware before: call 0xC2000000 with 2, number, 1. The power button is number 4 (seL4 says 36).
- seL4 17 has nothing for this. Our kernel comes built in the Microkit SDK, so it has to be built by us. Programs in user mode cannot
  do it: they cannot save the kernel's registers, and cannot reach the power controller (GPC).
- Everything else of the kernel and the programs is in memory and stays.

**Steps, each with a stop:**
1. *Measure first, with the kernel as it is.* A trial command: sleep as now, tell the firmware to wake by the button, call SYSTEM_SUSPEND with the
   address of a few instructions that only restart the phone. Battery charge before and after comes from the gauge, which counts by itself. 30 minutes without
   the cable. Shows whether the firmware's suspend works, whether the button wakes it, and what it uses. No downloads. **Stop if it is not below 5 % per hour.**
   **Done, on the phone (2026-12-29):** a trial program (gone since step 5), asked for with `tools/phone.py suspend`; it suspends 20 s after the cable is out. The firmware's suspend
   works, the button wakes it, and the phone starts again by itself. 1404 s: 2123 to 2048 mAh, so **192 mA (182 to 203), 4.3 % per hour, about 23 hours**, half
   of the 374 mA of normal sleep. Restarting is in it. Both side switches off; the USB part was still powered, because debugging was on. Below the limit
   of 5 %, so the kernel work is worth it. For one trial only; to repeat for longer.
   To read a trial: `phone.py log saved` right after the restart (before the phone saves again, then it is `log before`) ends with "gui: suspends at LOCAL
   TIME, battery .. mAh"; `phone.py log` has "clock: ready, time kept: UTC" and the first "power: battery .. mAh".
   Still open: what the 192 mA are. To try with the same trial: the USB part off, the audio and camera supplies off.
2. *Build the unchanged kernel ourselves* and see that the phone behaves the same. **Done, also on the phone (2026-12-29, system `a7051d1c`):**
   `kernel/build.py` fetches the pinned versions, builds the kernels of the phone and of both test machines in 9 s and compares each with the official one.
   - Microkit 2.4.0 uses seL4 **17.0.0** (`62e345c`, its CHANGES.md); the manifest of tag 2.4.0 names an older one, which gives another kernel.
   - The official kernel was built with GCC 15.2 (its debug data), ours with Arm's 12.2, which Microkit's DEVELOPER.md names. So the machine code cannot be
     the same. The same are: compiler options, addresses, entry, all kinds of system instructions, and Microkit's five description files.
   - All of `tests/gui.py` (227) and `tests/imx.py` (106) pass with it. See step 4 for how it is used.
   - It names source files in its messages; the script takes this computer's folders out of them.
3. *A test firmware for QEMU* that can suspend. **Done (2026-12-29):** `tests/firmware.rs`, for the emulated i.MX8M; it never gets onto the phone.
   - It knows the calls that the phone's firmware gets from us: suspend, which interrupts may wake, restart, which processors are on. It comes back at the given
     address in EL2 without MMU, with every register overwritten that the phone would lose, most of them with nonsense.
   - `tests/firmware.py` checks it with a small program in place of seL4 (`tests/firmware_check.rs`, 9 checks). Without the overwriting that fails.
   - `tests/imx.py` now starts both phones with it, which made two workarounds unnecessary, and has a third phone: the trial of step 1, from the request over
     USB until it has restarted (109 checks, with the official kernel and with ours).
   - **It cannot show:** caches (QEMU has none), the memory keeping itself, clocks and supplies, that the time stands still in suspend, and use of power.
     Those need the phone.
4. *The kernel patch.* **Done; the phone suspended and woke with it once (2026-12-29, system `2bd15667`), without a restart.** Easy to move to a newer seL4 (owner, 2026-12-29):
   - `kernel/suspend.S` (155 lines) and `kernel/suspend.c` (71) are our own files, which seL4 does not have. `kernel/hooks.patch` changes 10 lines in two of its
     files: the call in `smc.c`, and the list of sources. It fits seL4 15, 16, 17 and the newest of 2026-12-21, not 14 (only the hooks were tried, not a build).
   - `kernel/build.py` has the versions in one place. It builds seL4 unchanged, compares that with the official kernel, adds the patch and builds again. It stops
     if a hook does not fit, or if seL4 writes a register that suspend.S does not save. To update: change the version, run it, run the tests.
   - The program asks the firmware for SYSTEM_SUSPEND as before. The kernel puts in its own address, saves 80 registers and those for floating point, and the call returns 0 after waking.
     The time in suspend is not counted as anybody's work. If the processor's counter came back lower than before, it restarts the phone.
   - To come back it needs a table of its own that maps 1 GB 1:1: seL4's window to physical memory is not executable. TCR_EL2 and MAIR_EL2 are from Microkit's loader.
   - Not saved: virtual machines. For one processor in EL2 with GICv3; with another interrupt controller (QEMU's virt machine) the answer is "not known".
   - `tests/kernel.py`: 5000 suspends in 10 s with all registers watched in two programs. It fails if the FPU is not restored. `tests/imx.py`: the whole
     phone suspends twice and goes on (111 checks).
   - It is what `build.sh` always uses (since 2026-12-29): `kernel/sdk` has our finished kernels, 290 kB each without debug data, and links to the Microkit SDK for the rest.
     `kernel/build.py` writes that folder, so only who changes the kernel needs the compiler.
   - Tried by the owner after a suspend: the screen, the button, USB and Wi-Fi come back. 100 short ones in a row were good. Not yet: long ones.
   - Only the phone can show: caches, whether the counter and the devices' registers really stay, and use of power.
5. *The programs.* **Written and tested in emulation; on the phone it suspended and woke by the cable once, with the way to wake that is now replaced (2026-12-29).** 30 s after the screen went off, without a cable, the phone suspends by itself.
   - `wait_to_suspend` in `src/bin/gui/lock.rs` decides, once a second: Wi-Fi leaves its network and loses its power first, then the memory goes back to full speed.
     With a cable it stays the sleep of before, because `power.rs` watches the charging.
   - Three things wake it (`suspend` in `button.rs`): the power button, the charger chip's signal when a cable comes (GPIO3 3), and the clock chip's alarm (GPIO1 9),
     which only the trial below uses. After a cable the screen stays off and charging is watched; 30 s after the cable is out it suspends again.
     It does not suspend right after news from the charger or within a second of the button.
   - Until `7fc908ad` the USB-C chip (GPIO1 10) was to wake it. On the phone (2026-12-29) that chip did not answer without a cable, also after 20 tries, and so
     the phone did not suspend for 134 s; the second time it did, for 80 s, and the cable woke it. The charger's signal needs no question to a sleeping chip.
     It does not come all the time (the 100 suspends of step 6). **To check on the phone:** that plugging in the cable wakes it.
   - After waking: the time comes from the clock chip, Wi-Fi joins again. The time in suspend is counted (`suspended` in `src/battery.rs`), so that "power: slept"
     and "Asleep .. mA" in Settings > Battery are right, the latter from ten minutes on.
   - A note, contact, event or drawing that is open is copied first, to "Unsaved note" or "Unsaved drawing"; the copy goes when the phone wakes.
   - Before each suspend the settings file counts one more failure, and after waking none. At three it stays with the normal sleep, and Settings > Battery has a
     button to try again. An empty battery or ten seconds on the power button in suspend count too.
   - A firmware that refuses is asked only once per start.
   - `tools/phone.py suspend` now only makes it sleep now, and forgets the failures.
   - Tests: the third phone in `tests/imx.py` (button, cable, by itself again), part "suspend" of `tests/gui.py`.
6. *Measure* 8 hours without the cable, and 100 suspends one after the other. **100 of 100 woke on the phone (2026-12-29, system `94a17e07`); 9.8 hours without the cable too (2026-12-30), but see the damaged file below.**
   - `tools/phone.py suspend 100`, with the cable in: the clock chip's alarm ends each suspend, about 10 s for one. The log has "gui: trial i of n, k woke".
     Result: 100 times by the alarm, 4 to 5 s each, no restart, USB back each time, and the charger's signal never came by itself. All short ones, with the cable in.
   - Without the cable, 2026-12-29 23:15 to 2026-12-30 09:03, one suspend of 35270 s, ended by the button: 78 to 37 %, 1880 mAh, so **192 mA, 4.2 % per hour,
     about 23 hours from full**. The same as in the short measurement. The modem had no power. No restart, no failed wake, and the log in memory is whole.
   - **Found then: the copy of the log on the storage, written after 100 suspends and just before the long one, is damaged:** about every fifth letter is wrong,
     in pieces of 4 bytes at multiples of 4, never shifted, and no driver reported an error. The log of the start before, whose last part was also written by the
     same program, is good, and so is the one in memory. So what is written after a suspend may be damaged: notes, settings, the directory. Reading the same bytes again gives the same.
   - Also after suspends, twice of twice at the end of the log: Wi-Fi does not start ("LoadFailed, step 7, error 4"). It worked before them.
     It gives up after 0.506 s and 2.013 s: these are the limits of `move_data` in `src/usdhc.rs` (0.5 and 2 s), not of `wait_clock` (3 s). So its data does not get through either.
   - **Where it happens:** the storage controller (uSDHC) loses words that the processor writes into its buffer of 512 bytes. All 1921 wrong words after the first
     block are the word that was written 512 bytes earlier (by chance it would be 1.4 %); the driver has no buffer of that size on the way, a file goes out in one piece from
     the shared memory. It is not the FPU or the kernel. Both controllers, storage and Wi-Fi, have it, and Wi-Fi's was reset in between, so it is something they share.
   - **Cause:** NXP's erratum ERR011232: the uSDHC's AHB_BUS and IPG_CLK must be in step, so both have to come from PLL 1. They do (`0x8900` = 0x11000000,
     266 MHz; `0x9000` = 0x11000000, 133 MHz, IPG half of it), but from two different dividers of it, which suspend stops and starts again. One suspend was fine on
     2026-12-29, so it probably depends on how they start. QEMU has no such clocks: only the phone can show it.
   - **Shown on the phone, 2026-12-30,** in the same state after the suspends: Wi-Fi off and on failed as before (0.506 s, error 4). Then only `0x30388900` = 0x14000000
     over USB, off and on: its firmware loaded, two times of two, each with all 743607 bytes read back and compared, and it connected. Not shown: files (nothing was compared
     there), and that it stays right after more suspends with this setting.
   - **Fix, in the code since 2026-12-30** (system `421e3d1b`, `build/keep/clock.img`): `clock_root(0x8900, 4, 1, 1)` in `Usdhc::main_storage`, the same 133 MHz output as AHB,
     which is enough for 25 MB/s. And `Emmc::write` reads back everything it wrote: what differs is an error ("Could not save"), never silent. Only tested in emulation, where
     the clock is seen but the fault cannot happen; `tests/emmc.rs` loses words on purpose. Files damaged before it stay damaged.
   - **It works on the phone, 2026-12-30** (`421e3d1b`, clock set by itself): 100 suspends of about 5 s, 100 woke. Then `log saved`, 33269 letters, was the same as `log` in
     every letter (before the fix about one of five was wrong), Wi-Fi's firmware loaded at the first try and it connected. The log of the start before, written when the clock
     was set over USB, is whole too. Not tried again yet: a suspend of hours.

**Risks:**
- The saving is smaller than hoped, because the rest of the board stays on. Step 1 tells before the large work.
- It does not wake: hold the power button for ten seconds. What was not saved is lost, so notes are written before suspending.
- Errors of the kernel patch are silent and rare ones are hard to find. After three failed wakes in a row the phone stops using it by itself.
- It is then no longer exactly the seL4 that others test. The patch must stay small, and only a program with the right to call the firmware reaches it.
- Whoever builds this project needs our kernel: put the patch and the built kernel in the repository (GPL-2.0, as ours).
- While suspended there is no Wi-Fi. Nothing uses it then today. Calls, one day, need the modem's interrupt as a second one that wakes.

**Other way, if step 4 fails:** keep step 1 as it is and start the system anew at each wake. No kernel change, but about 2 s per wake and open apps are lost.
**Not possible:** only stopping the clocks without switching the processor off, because only the firmware reaches the power controller and it has no such call.

## Charging
- Seen on the phone (2026-12-24): Purism's first stage switches the charger off, and 40 s later the chip went back to its own
  defaults, because nothing talked to it: up to 2048 mA into the battery, 4.208 V, slowing down only at 120 C. Current from
  the cable: 1500 mA, whatever that allows.
- Now `src/bin/power.rs` sets the limits (`src/charger.rs`) and checks them and the temperature every 10 s: 1472 mA, 4.192 V,
  the charger slows down at 60 C (all PureOS values, rounded down); 512 mA and 4.096 V from 45 C on or below 10 C; off from
  50 C on, below 1 C, or if a chip does not answer. The temperature steps are ours, after the usual JEITA rules.
- The chip's own 40 s timer is off, as in PureOS: it would bring the defaults back. If our program stops, the last limits stay.
- The cable's limit comes from the USB-C controller, over the clock program, which has that bus. No answer: 500 mA. The charger's
  own detection on the USB data lines stays off, as in PureOS. A new cable is noticed after at most 10 s.
- The user can stop charging at 80 or 90 % (it goes on 3 % below) and choose at most 512 mA. This only ever lowers the limits above.
- Percent comes from the MAX17055. After the battery was out it knows nothing, so `power.rs` gives it size and end current again.

- **Charger or computer not noticed: reversed roles (found 2026-12-24, corrected, not yet on the phone).** The phone and a laptop can both
  give power and be the computer; the USB-C chip decides when they are connected. The last six digits after "Details" in Settings > USB
  debugging were 41016d: works (41 = 'A'), 01 = connected but we give the power, 6d = plug, we give power (0x20), we are the computer
  (0x40). When all is well it is 410f0d. So no charging and no USB debugging, until the next connection or restart. The measurement of the
  phone's own use was not the reason: it was not due when it happened. PureOS leaves that choice to the chip too, which fits what the owner saw there.
- Now `clock.rs` sets PortInfo to 0 (register 0x28: only charged, only a device; the chip forgets it without power) and, if the
  roles are reversed, sends `DISC` with one second, which connects again (once per start at most). Source: TI SLVUAN1A. Not in the manual: whether changing PortInfo
  interrupts a connection that is there. The phone can not power or read USB sticks and keyboards then; we have no driver for that anyway.

- **The USB-C chip did not start: no charger, no computer, until a restart with the cable in (found 2026-12-29, corrected; since then it comes back on the phone).** Seen after the
  first suspend with our kernel, but not caused by it: it began when the cable was pulled, 20 s before, and also happened in a start without any suspend. The log
  says "USB-C chip 420000": 0x42 = 'B', mode BOOT.
  - After a start with the cable the chip runs on the cable's power (register 0x2d has 1d, bit 2). Without the cable it starts anew, and reads its firmware from
    the flash chip that also has the Wi-Fi firmware. The processor holds those wires (pins 0x303301f4 to 0x200 had route 0, which our programs had not set in that start), so it
    cannot. It can only while the processor is off. That this is the reason is concluded from these facts, not proven.
  - Now: `clock.rs` frees the wires at the start, and `nor.rs` after each use. The chip is told `DBfg` once, to take the phone's power, as Linux does for a sister chip.
    If it is in BOOT it gets `GAID`, a restart, every ten seconds. Nothing is ever written to the flash chip.

## Clock
- The owner lost the time after sleep and with Wi-Fi off (2026-12-24). **The cause is not proved.** The chip itself kept its time over all 14
  restarts that we have logs of. Weak in our code: when one reading of the chip failed, there was no time; when a chip held the bus
  (interrupted while sending), that lasted until the next restart; and the internet's time was only a correction in the settings file.
- Now the internet's time goes into the chip itself (in UTC; the settings only keep the zone). If the chip does not answer, the processor counts on
  and the bus is freed with clock pulses (`src/rtc.rs`, `free_i2c1`). The mark "was without power" no longer throws away a time that can be right.
- If it happens again, the USB text says why: "clock: the chip does not answer", "had stopped", "was .. s wrong", "was lost", "after a dip".
- Without the battery the chip may lose the time. Then it starts at 24 December 2026, until Wi-Fi or the user sets it.

## Maps
A draft. Vector tiles (Shortbread, up to zoom 14) from OpenStreetMap, drawn by the processor, no GPU.
- `maps` PD: gets tiles and places, draws. It reaches no files, no screen, no hardware and no password; it only sees packets, wishes, its two pictures.
  `wifi` passes its packets on (`src/packets.rs`), only for ports 0x8000 to 0xbfff.
- Own TLS 1.3 and 1.2 (AES-128-GCM, P-256; Photon only has 1.2). `src/tls.rs`, `src/cert.rs`; `tcp.rs`, `http.rs` (gzip), `map.rs` (tiles and
  drawing), `places.rs`. Not in it: 1.2 without "extended master secret", and going down from 1.3 to 1.2 because somebody on the way wants it.
- Whom we trust: Mozilla's list, in `src/roots/mozilla.bin` (48 KB; `mozilla.txt` says who). `tools/roots.py` updates it; a build never downloads
  anything, so that it stays the same and a change of the list is seen. 111 of 113 roots: RSA, P-256 and P-384 (`src/ecdsa.rs`, `src/sha384.rs`).
  Left out: one root on P-521 and one with an unusual RSA exponent. A server whose own certificate is on P-384 works only with TLS 1.3.
  Limits that browsers set for single roots are not in this list.
- Fast answer to fingers: the GUI moves and scales the last picture at once, which is larger than the screen; the sharp one follows.
- On the computer a tile picture takes 5 to 22 ms, in QEMU 60 to 750 ms. **On the phone: not measured** ("maps: drawn in .. ms").
- Address search: Photon, `photon.komoot.io` (owner's decision, 2026-12-24; GNOME Maps uses it too). Free, without a promise that it stays;
  heavy use is slowed down or refused. At most one question a second, only when the user asks. A server that answers like Nominatim works too:
  the kind of question depends on the name ("photon.") or on the path after it, the kind of answer is recognized.
- **Never let several test machines ask Photon.** On 2026-12-24 a trial script by mistake started 18 at once: 6 were answered, 12 got "503", and minutes
  later the server refused all further connections (probably a block for some time). Trials with the real servers: one machine, one search.
- OpenStreetMap's tile policy: https://operations.osmfoundation.org/policies/vector/. Its name is on the map, no tiles are fetched ahead, we send
  our own User-Agent (without a contact address). Open: it asks for a cache of up to seven days; ours is only in memory, until the restart.
- Missing: swipe that glides on, routes, letters outside Latin (English name, or none), files for offline use.
- QEMU: the middle mouse button is a second finger. `tests/gui.py` uses its own server and root (`tests/https.py`), never OpenStreetMap's.

## GPS
`src/bin/gps.rs` (the chip, UART 2, 9600 baud, GPIO3 12 is its power) and `src/gps.rs` (reads its text, NMEA; shared memory with the GUI).
- It has power only while the map is open and after "GPS" was pressed; leaving the map or sleep ends that. Nothing is sent to the chip.
- The map goes to the place when it is first known, then only the dot moves. "within .. m" is an estimate: 5 m times the chip's HDOP.
- The place is never written to the log, only that it is known. It reaches the GUI only, not `maps`; but the map's server sees which tiles are fetched.
- Each start is a cold one: outdoors it can take some minutes. Assistance data from the internet would help; not planned.
- The driver takes 16 letters per interrupt, so the last few lie until the next second. The UART's "ageing" interrupt would avoid that, but QEMU's never ends.
- QEMU: `qemu_clock.rs` plays a place after three seconds. `tests/imx.py` sends real lines to the real driver (on UART 3 there).

## Cameras
Found on the phone (2026-12-29), with the camera switch on (GPIO4 1 reads 1): the rear one says 30c6 (Samsung S5K3L6XX, 13 MP, I2C4 0x2d), its focus motor
answers (DW9714, I2C4 0x0c), and the front one answers (Hynix HI846, 8 MP, I2C3 0x20).
- `src/bin/camera.rs` (power, sensor, MIPI receiver, CSI bridge), `src/camera.rs` (settings of the sensors, shared memory), `src/photo.rs` (raw picture to
  colors, light, white balance, the file), `src/bin/gui/camera.rs` (the app and the viewer).
- Power for both: GPIO1 0. Reset, low: GPIO1 25 front, GPIO1 26 rear. The front one also needs GPIO5 4 high. Clock: 25 MHz, CLKO2 on GPIO1 15 (mux 6).
  Two lanes each: front on CSI1, rear on CSI2. The sensors are on the buses of `touch` and `power`, which pass on only what is for them (`Bridge`).
- The sensors give half of their size: rear 2104x1560, front 1632x1224. Photos are saved as QOI (owner, 2026-12-29: simpler than JPEG).
- The cameras have power only while the app is open.
- **To check on the phone:** that pictures come at all, colors, which side is up, how many pictures a second, focus. In the log: "camera: Rear is on",
  "off after .. pictures, .. times too late".

**First try on the phone, 2026-12-30** (`421e3d1b`, camera switch on): neither camera gives a picture yet.
- Rear: the sensor answers and takes its settings ("Rear is on"), but nothing comes over the lines: receiver 0x10c = 8, all others 0, writer 0x80014000 and similar.
- "Turn" to the front camera stopped the **whole phone**: not even the USB program answers since, and it did not come back by itself. The front one was
  never seen. The last log lines are lost with the memory. It happens while the rear one goes off or the front one on. To look at first: the firmware's loop that waits for a power
  domain (`imx_gpc_pm_domain_enable` in TF-A, no time limit), and accesses to a receiver without clock or power (`picture` reads STATUS before it knows that its camera is on).
- **Cause of the freeze, found on the phone:** the writer's register CR18 has 0x2d000 after a reset. Linux keeps these bits, we wrote zeros over them. Bits 12 to 15 (HPROT) tell the bus
  what kind of access a write is. With zeros the first pixels on their way to memory stopped the bus, also with all interrupts off. With the bits put back over USB the rear camera wrote
  65 pictures and went off without trouble. Both cameras had this fault.
- **Cause of "no pictures", rear:** its pixel clock was 200 MHz, the front one's value. The sensor sends 269 million pixels a second; Linux uses 333 MHz. With it, 30 pictures a second arrive.
- Also changed: `picture` no longer reads from a receiver that is off, the sensor stops before its receiver, the rear one's line length is set. `tests/imx.py` checks both causes.
- Not the cause, but seen: the bus to memory (NOC, `0x30388d00` = 0x11000001) runs at 400 MHz, 800 in Linux. Reading the watchdog's registers without its clock (gate 83) stops a program.
- **With the fix on the phone** (system `5668c354`, `build/keep/camera.img`), about 45 starts and changes between both cameras: no freeze. The front one gives a sharp, upright picture at each of its few
  starts, a bit too green when a bright window is in it. The rear one gives a good, upright picture in natural colors, **but at about half of its starts an empty one**, dark green and exactly the same each
  time, until it is started again.
- **Cause of the empty picture:** the pins of both reset lines had function 0 (network) instead of 5 (GPIO), so the resets never reached a sensor. On the phone the rear one still answered "in reset", and
  its registers kept values from before; with function 5 it stops answering in reset. So how it started was chance. Fixed in `5d984c73` (`build/keep/camera2.img`), on the phone since 2026-12-30.
  All other pins in the drivers were compared with Linux's table: only these two were wrong. `tests/imx.py` checks them now.
- Seen on the phone: focus is sharp, a photo is saved and opens in the viewer.
- With `5d984c73`: 24 of 26 starts of the rear one from Home showed a picture within 2 s, and 6 of 6 after turning. The dark green picture did not come back.
- **Late start of the rear one: not seen again with `b203f156`** (`build/keep/camera3.img`, on the phone since 2026-12-30). Right after a restart by the updater: 15 plain starts, first picture after 59 ms or
  126 ms in turn; then 12 of 12 starts with pauses, 3 of 3 of the front one, 3 of 3 after turning. With `5d984c73` after such a restart: up to 29 lost pictures in a row, nothing after 2 s in 2 of 26.
  - Changed: the bits for the change of places and the skipped picture (CR18 4, 5, 9, 18, 19) are set together with RUN, not after it as in Linux. On a running camera that took about 89 ms instead of 197.
  - Not shown that this was the cause: after a power-off `5d984c73` was as good as this one. If it comes back, the log has the error ("too late, 0x..").
  - Every second start still loses one picture (67 ms): 0x90014001, the place changed before the picture was complete (bit 28). Harmless, the driver starts the writer again.
  - Not the cause: the moment within a picture, the order of the pixels in a word, the settle time of the lines (few bad starts seen).
- **Two tests over USB stopped the whole phone:** one of these on a running writer: other mask options in CR18 (0, 1, 3), no change of places, REFRESH after RUN or twice, FRMCNT_RST again, DMA requests off
  during REFRESH; and reading 0x30388280, by a script that went around the check in `phone.py`. Scripts must use the verb `peek` of `phone.py`, not ask a program directly.
- **Viewfinder:** 17 pictures a second with both cameras, it was 6. It works out half as many pixels each way and draws each as four, and what runs for each pixel is inlined. Photos keep all pixels.
  About 37 ms of work for each picture (was 140), the camera program is 65 to 74 % busy. In a dark room the sensor sets the pace: it collects light for 60 ms. In bright light 25 a second should be possible, not measured.
  If more is needed: `opt-level` 3, then NEON. A GPU driver is much more work.

## Modem
BroadMobi BM818, USB 2020:2060, behind a USB hub (0424:2640, power GPIO1 14) on the second USB controller (0x38200000, irq 73).
Off as it comes: Settings > Mobile network. Without that the modem has no power, as before.
- `src/host.rs`: USB host for one hub and one device on it. It accepts only this modem. `src/bin/modem.rs`: power, and the letters from and to it.
  `src/modem.rs`: the commands (3GPP TS 27.007 and 27.005) and what the GUI sees. `src/sms.rs`: messages. `src/bin/gui/phone.rs`: calls and Messages.
- Pins: power GPIO3 18, reset GPIO3 1, GPIO3 16 and 13 switch the radio off; it wakes the phone with GPIO3 15, low. Switch: GPIO4 0.
- Sleep: the modem stays on by itself, USB and the hub are off. Its line ends a suspend (`button.rs`), the GUI connects to it, and a call shows over the lock
  screen. If nobody answers the phone sleeps again. If the line is low all the time, the phone can not suspend: "no suspend now, because of the modem".
- Messages stay in the modem until the GUI has saved them, so none is lost by a restart. Long ones are joined.
- The log has neither numbers nor texts nor the card's PIN. Messages on the phone are not encrypted.
- Ports 1 and 2 of the modem are used for commands, as Linux's `option.c` names them. No manual of the BM818's own commands was found.
- **Power:** all measurements until 2026-12-30, also the 192 mA in suspend, are without the modem. To measure: Mobile network on and off, in suspend.

### Sound of calls
`src/bin/sound.rs` carries it between the chip (WM8962, SAI2) and the modem (SAI6), without DMA: an interrupt each 0.7 ms and only in a call. So it has the highest
priority, 35, and does nothing before a call. `src/sound.rs`: the chip's settings, and a store of 3 ms between the two clocks, which leaves out or repeats
single moments, because both give their own clock. The modem program sets the chip up, over the bus of `touch`.
- Ringing: a tone on the loudspeaker, and the vibrator (PWM 1) every other second, also if the sound chip fails.
- In a call: the speaker at the ear and the microphone, both 48 kHz; "Loud" changes to the loudspeaker. Headphones and volume buttons: not yet.
- The chip keeps its power after the first call, as in Linux, but is reset and has no clock.
- After each call the log has "sound: .. ms of the chip, loudest .., .. ms of the modem, loudest .., .. moments changed, .. times late". 0 ms: that side gives
  no clock. Loudest 0: it gives silence.
- **To check on the phone:** all of it. Whether the modem needs a command to give sound is not known. No echo is removed, so "Loud" may echo for the other end.

### MMS, not written
An MMS arrives as a message that says where to get it. That needs mobile data (another protocol with the modem, QMI, and our own address on that network), the
operator's access point and server, and to read the pictures: mostly JPEG, for which we have no reader. Until then Messages says that one came.

## Home screen
A finger that stays 0.6 s on a tile lifts it (`src/bin/gui/home.rs`); the others make room while it moves, and the order is saved when it is let go. It is in the file "Settings", one byte for each
app, its place in `APPS` from 1 on. New apps go to the end of `APPS`. An older system does not know the longer file and starts with the usual settings, also without the passcode.

## Lock screen
- `src/bin/gui/lock.rs`. Three more pictures in memory: the app behind, the lock screen and the passcode screen. Swiping copies
  lines of two of them to the screen. An open note or drawing stays as it was.
- The passcode is four digits in the Settings file, not encrypted: it keeps curious people out, not someone with tools.
  Forgotten: `./flash.sh` and "erase files". Deleting Settings in Files also removes it, but only once unlocked.
- Sleep: backlight and touch chip off, the GUI ignores the clock. Panel and picture signal off too; waking starts them again
  like at boot (steps 3 to 9 of `display.rs`). The clock still ticks, for the charging checks. No sleep by itself yet.
- At first the button put the phone to sleep, but it did not wake up. **Fixed, confirmed on the phone (2026-12-24).** Two weak places: the button's program gave up for good if the contact bounced at the wrong moment
  (`src/press.rs`, shown by `tests/press.rs`), and waking only switched the LEDs on; now it sets the backlight chip up completely.
  If it happens again, connect USB **before a restart**: "button: pressed" missing = the button; "touch: awake, backlight [7, brightness,
  errors]" there but dark = the backlight chip.
- The button is a program of its own (`src/bin/button.rs`): if its registers refuse access, only that program stops.
  "button: ready" in the USB text says that it works.
- It counts a press when the button comes up again. After a second it is a long one: the GUI shows the menu, also from sleep. The
  button's program then asks the phone's firmware (PSCI) to restart or switch off; settings are saved first, and the menu says
  if a text or drawing is not saved. No passcode is needed for the menu: holding the button for 5 s switches off anyway.

## Wi-Fi
- The card is an M.2 module on SDIO, controller USDHC2 (0x30b50000). The internal storage is on USDHC1
  (0x30b40000), which only the storage program gets.
- Purism built in the Redpine RS9116 (SDIO ID 041b:9116) until December 2022, then the SparkLAN
  WNFB-266AXI(BT) with Broadcom BCM43752 (02d0:aae8). They need completely different drivers.
- Power: 3.3 V GPIO3_10. Enable pins GPIO3_25 (Bluetooth) and GPIO4_29 (Wi-Fi): Linux holds them high
  during power on and then low. The driver tries that, then high. Slot pin GPIO2_12, low = card there.
- Stages: 1 identify the card; 2 wake the chip and load the firmware (both work on
  the phone); 3 scan and list networks; 4 join a WPA2 network; 5 address (DHCP), names (DNS), time (NTP).
- Seen on the phone (2026-12-24): 02d0:aae8, chip rev. 2, 1280 KB memory, details 0000. So enable pins low
  is right. The slot pin said "empty" although the card works: do not rely on it.
- Only the Broadcom card gets a driver. A Redpine card would only be named.
- Firmware: closed, 0.8 MB, not in this project and not in the image. Purism's package source.puri.sm/Librem5/fw/firmware-brcm43752-nonfree has no licence
  file (looked 2026-12-24), so do not add it.
- The phone also has a 2 MB NOR flash chip (SPI, ecspi1), apart from the eMMC. Purism's "firmware
  jail" is a squashfs from 0x30000 on, and its build includes this card's files. PureOS mounts it over
  /lib/firmware at boot and sends the firmware to the card. We read it from there too:
  `src/nor.rs` (knows only the read command) and `src/squash.rs` (squashfs with zlib). At 1 MHz this
  takes roughly 5 to 10 seconds. The first 0x30000 bytes belong to the USB-C controller; never write to
  this chip.
- Files: brcmfmac43752-sdio.bin (code), .txt (settings of this card), .clm_blob (radio rules of each
  country, sent to the firmware before the first search; without them it goes on with fewer channels).
- Stage 3 (`src/scan.rs`): messages go through function 2 of the card, polled, one command at a time. Order: no
  bundled messages, radio rules, only the events that we need, radio on, `scan_ver`, then `escan` in the
  old or the new form. Only names, strength, channel and open/locked are kept, never sent anywhere; the
  USB text has only the number of networks.
- Driver: `src/sdio.rs` (card protocol), `src/brcm.rs` (chip), `src/bin/wifi.rs` (controller, power),
  `src/wifi.rs` (shared page). Off until the user turns it on. Priority 5, below the GUI.
- Stage 4 (`src/join.rs`, `src/wpa.rs`): we do the WPA2 handshake ourselves, because it is not known whether this firmware can. The
  firmware gets the finished keys and encrypts. With AES only; older networks are refused. A network with the
  same name as the saved one but less protection (open, or WPA2 instead of WPA3) is not joined.
- WPA3: the firmware on the phone says "sae" and "extsae", but not "idsup", and refuses the command `sup_wpa` (-23, 2026-12-24):
  it can not log in by itself, which is the only way that Linux's brcmfmac knows. So we do it as bcmdhd in Android does: the
  firmware sends event 36 or 194 (below), we tell it to wait (`assoc_mgr_cmd`), our messages go out with the same command and the answers come
  as event 3, then it goes on, and the usual handshake follows with newer ciphers.
- **"join" has two forms.** Newer firmware wants a version before the name and before the address; in the wrong form it finds no
  network. It says which with `join_ver`, or `wlc_ver` is 14.2, 14.4, 16.1 or later (list from Linux and bcmdhd). The phone has
  12.1, so the old form, which we always sent: this was **not** the reason for "NotFound".
- **Two events can mean "begin the login"**: 194 (`AUTH_START`), or 36 (`JOIN_START`) in the bcmdhd that knows this chip. We only had 194
  switched on. In the second try with that version nothing at all came for 12 seconds, as if the firmware was waiting for us. Now both are
  on, and the second one is ignored if both come. **Confirmed on the phone**: event 36 came, and the login worked.
- **On the phone with WPA3 (2026-12-24):** try 1: login done, then event 0 status 2 (timeout). Try 2: joined, address, time from the
  internet; after 31 s event 12 (the access point ends it). Try 3: login done, then event 0 status 1. Try 4: event 3 status 1, the
  login itself refused. Try 5: joined, ended after 31 s again. Then refused twice as try 4. All at 2.4 GHz with a strong signal. The two
  connections lasted 30.985 and 30.998 s: **a fixed time of about 30 s**, so not the signal. The reasons were not in the text; now they are ("wifi: at N ms event E, status S,
  reason R"; event 7 is the answer to our wish to join). **At 5 GHz with the next version: joined at the first try, still there after 326 s**,
  when watching ended. Same network, same login. So the router probably pushes us from 2.4 to 5 GHz ("band steering"); not proved, since
  no refusal has come since the reasons are in the text. Not tried: hours, asleep, walking away until 5 GHz is weak.
- Several access points with one name: 5 GHz counts 15 dB more, and the one where it failed last comes last (`rank` in `scan.rs`).
- PureOS could not join this network with WPA3 either, WPA2 on a hotspot worked (owner). That fits: Linux's driver knows no other WPA3
  login than the one by the firmware, which this firmware refuses.
- As Linux and Android we now also give the channel on which we heard the network, with longer times, and say `wpa_auth` again after
  `mfp`. The first try ended with "no such network" (event 0, status 3) with a strong signal; not seen again since.
- "events" in the USB text: the first events while joining, each with its status. 0 = joined or not (3: no such network), 3 = login message,
  16 = link, 36 or 194 = the firmware wants the login. An empty list: the firmware said nothing at all.
- `src/sae.rs` is the login itself: P-256, "hunting and pecking". Not there: the newer way to the point (H2E), which access points on 6 GHz
  demand. Refused with status 126 or 1 = perhaps that. "login" in the USB text: 1 our message is sent, 2 theirs was good, 3 done.
- Random numbers come from what the radio receives and when, mixed with SHA-256. The chip's own generator (CAAM) would be better.
- Networks with both (`Both` in `wpa.rs`) are saved and joined with WPA3. One that is saved with WPA2 stays with WPA2 until it is forgotten and
  chosen again: only a key was saved, and WPA3 needs the password. Saved with WPA3, a network with only WPA2 is never joined, so if
  WPA3 fails somewhere there is no way back to WPA2 by itself, on purpose: someone could force that. Networks that have WPA3 but no PMF, or old
  ciphers, count as WPA2. In a network with both, an access point that has only WPA2 is not used either.
- We join exactly the access point that we heard (as Linux): another one with the same name may be protected in another way, and
  then the handshake would stop and look like a wrong password.
- PMF: for WPA3 always, for WPA2 if the network has it and the firmware knows `mfp`. With WPA2 we pass on the key (number 4 or 5),
  and message 3 of the handshake must say the same about PMF as the search did. Only the usual cipher (AES-CMAC).
- One network is saved, in the Settings file: its name, and the key made from the password for WPA2, or **the password itself** for
  WPA3. The file is not encrypted. Its old block is overwritten with zeros each time (`src/fs.rs`), but the storage chip may
  keep a copy that a laboratory could read.
- It tries again by itself: at once after a loss, then after 30 s and up to 5 min. After three wrong passwords it stops, unless the
  password was right before.
- Stage 5 (`src/net.rs`): only what the clock needs. Server from the router (option 42) or pool.ntp.org, every 6 hours. NTP is not
  signed: somebody in the network can set a wrong time.
- The driver works when the clock program wakes it once a second, without the card's interrupt.
- Isolation: the Wi-Fi program is alone in its address space, with the lowest priority, and shares one page with the GUI. It can not
  reach files, screen or touch. Weak: it can also write the clock and pin registers of the whole chip (CCM, IOMUXC), and WPA2 and
  network code are in the same program as the driver. Better later: a small program that owns those registers.
- Data goes word by word through the controller at 25 MHz, without DMA and interrupts. Simple, and
  enough for loading; look again when networks work.

## USB debugging
Goal (owner, 2026-12-24): the owner no longer has to describe or type what the phone shows.
- [x] a. The `usb` program makes the phone a USB serial port (`src/usb.rs`). Works on the phone with macOS.
- [x] b. `println!` also writes to shared memory (`src/log.rs`, 256 KB since 2026-12-27, each line with its time), which `usb` sends.
  What the kernel prints (a crashed program) goes only to the UART; a Rust panic message does get there.
- [x] c. A switch in Settings, off by default. For commands see f.
- [x] d. Update over the cable (owner, 2026-12-24): `./update.sh`, `tools/update.py`, `src/update.rs`. A magic text, size and CRC-32, then
  the system, which `usb` puts into 16 MB of memory shared only with `storage`. `replace` in `src/emmc.rs` writes it to one of two places
  (33 and 49 MB from the start, 16 MB each; the original at 4 MB stays), reads it back, and then changes the first block, which says what
  the boot loader starts. Answers are lines from `storage`. Works on the phone. The FAT partition then still has the
  original, which only matters for U-Boot. Going back by itself after a bad start would need a change of the boot loader.
- [ ] e. Start a new system over USB into memory, without SD card and without writing anything: `uuu` starts
  Purism's U-Boot from `backup/boot0.img`, then sends `loader.img`. Needs that copy. Not tried.
- [ ] f. Control (owner, 2026-12-27): `src/control.rs` on the phone, `tools/phone.py` on the computer. A line `ID verb ..` comes in;
  the answer is frames (`1, length, ID, kind, bytes`) between the log's text. `usb` itself does touches, picture, log and
  work; `ask PROGRAM ..` goes over shared memory to that program and wakes it. Each program answers `peek` and `poke` for
  its own registers and `i2c` for reading. On purpose not possible: reading files, a way around the passcode, writing to an I2C chip
  (charger!), and names of the user's things in `state`.
- [ ] g. Log on the storage: "System log" and "System log before" in Config. The GUI asks `storage` to write it before sleep, restart and
  shutdown, after 32 KB of news and every ten minutes. A crash of the whole system loses what came after that.
- [ ] h. For the battery: `rt.rs` counts the exact processor time and wakes of each program (`phone.py work`); after a sleep `power` prints
  "slept .. s, battery a to b %, .. mAh, processor busy ..", and every ten minutes "asleep for ..".
- Hardware: USB-C is on the DWC3 controller at 0x38100000, PHY 0x381f0040, power domain `pgc_otg1`, role
  chip TPS6598x on I2C @ 0x3f. USB 2 is enough. The second controller (0x38200000) has the hub with the SD reader.
- Interrupt SPI 40, power domain 2 in the firmware call. USB 2 only, one transfer at a time, polled commands.
- The TPS6598x has its own firmware and is not touched. The processor's flash mode works as a USB device
  through it, so ours should too.
- QEMU has the DWC3 only as a host, so the driver is tested with a simulated controller (`tests/usb.rs`).

## Storage
- What is where on the chip (29820 MB on the owner's phone):
  | From | Size | What |
  |---|---|---|
  | 0 | 4 MB | first block: partition table, and which system to start; Purism's first stage and our boot loader are in the chip's own boot area |
  | 4 MB | 61 MB | for the system: the one from `flash.sh` (about 3 MB) at 4 MB, places for updates at 33 and 49 MB |
  | 65 MB | 1 GB | files |
  | 1089 MB | 28.7 GB | free, for Disk > Partitions |
- Format: **exFAT** (owner wanted more and longer names, 2026-12-24; before: BFS from UnixWare with 254 files and 14 letters).
  Chosen because files can be contiguous without a table, names can be long, and macOS can check and read what we write
  (`tests/exfat.sh`). ext2 would need more code, Minix v3 has names of 60 letters.
- One directory. Each file has a slot of 256 bytes: file, stream, up to five parts of the name, and an entry of our own with the
  folder's number, which the format allows and others skip. A slot never crosses a block, so **every change is one block**.
- A replaced file is written to free space first, then its slot switches to it. So a power cut leaves the old or the new
  file. This relies on 512 byte writes being atomic. The bitmap may then have clusters that nobody uses; starting corrects it.
- Limits: 65551 files (the directory has 16 MB from the start), 64 letters, 4 GB per file, a file needs one free gap. A file fills
  whole blocks of 4 KB. "tea" and "Tea" are the same name, and " * / : < > ? \ | are not allowed; `file_name` in the GUI replaces them.
- Computers may read such a volume but not write to it: we refuse slots that are not ours ("Corrupt").
- `storage` keeps the list of all files, sorted, in 6 MB of memory that the GUI can only read.
- Folders are fixed (owner: no Unix tree): Documents, Pictures, Personal, Archive, Config, and
  Applications, which only shows the apps. A folder is only a number, so moving changes one block. A name
  exists only once on the whole disk.
- Files named Contacts, Calendar and Settings belong to those apps, in any folder. They cannot be renamed, and
  nothing else can get these names. Of the others, a file of exactly 363600 bytes is a drawing (the canvas, two
  pixels per byte) and the rest are notes. Draw lists the drawings in Pictures, Notes the notes in Documents.
- Partition editor (`src/parts.rs`): the files' part and up to two spare ones (type 0x07), at least 64 MB each. Change the size (files stay), erase,
  make, delete, copy my files there, use the files there. The system's part can not be changed. Everything that loses
  files asks twice. Each change is valid with one block, the partition table.
  A new size copies all files (`copy_to` in `src/fs.rs`, compared after writing) to free space at the end and then to the right place, so the power may
  go at any time. If there is no room for that, it refuses. Contents of small files at the old place are overwritten (Wi-Fi password).
- `flash.sh` writes the first table again: spare parts are forgotten, and files are looked for at 65 MB only. If they are there and
  larger than 1 GB, `repair` gives them their size back. `update.sh` keeps all.
- In QEMU the disk may be the files alone, which is never formatted, or a whole chip from `tools/sdimage.py`. `tools/mkexfat.rs` makes an empty volume, or one with many notes.
- On the phone (`src/bin/storage.rs`): a disk is ours only if its first block has our marks, which only our image
  writes. Then files are in its second partition (type 0x7f, 1 GB from 65 MB on, not part of the image, so a
  new image keeps it). It is formatted if it has no exFAT. **So the first start
  of this version erases the files of older ones** (owner agreed, 2026-12-24), settings and saved Wi-Fi network too. On any other disk nothing
  is written (updates refuse it too), and files are in 4 MB of memory, gone at power off.
- eMMC: four data lines, 25 MHz, polled, at most 64 KB per command, 1.8 V signals.
- The SD reader is on USB (controller, hub and card reader drivers needed). The internal eMMC
  is a plain controller, USDHC1 at 0x30b40000, so its driver is much smaller.
- The copy of the boot area can not be made in flash mode: the processor's own program only takes programs into
  memory, and the program to send would be the very U-Boot that is in the copy. So it is made in PureOS.
- Purism's flash script writes the **whole** eMMC, so flash mode erases PureOS and all data.
  Its U-Boot can also run commands sent over USB (`ucmd`), which may allow loading our
  system into memory without writing anything. Not tried.

## Next step
1. Files and Wi-Fi after a suspend: cured in `421e3d1b`, which the phone has (step 6 of Real suspend). At the next long suspend: compare `log saved` with `log` again.
2. Cameras: the rear one gives no picture, and "Turn" stops the whole phone (see Cameras); both found and fixed on 2026-12-30. The rear picture was empty at about half of its starts: fixed in `5d984c73`, seen on the phone. Late starts and the slow viewfinder: better with `b203f156`, seen on the phone. The home screen with movable tiles is in `b90ca67d` (`build/keep/tiles.img`), not on the phone yet; it has the same camera fault.
3. Modem, with a SIM card and the cellular switch on: Settings > Mobile network > Turn on. Log lines "modem:"; "2020:2060 is there" means that USB works, "Ready"
   that it has a network. Then a message, a call in each direction, the line "sound:" after it, and a call while the phone is suspended.
4. The same suspend with Mobile network on and off: what the modem costs. If "no suspend now, because of the modem" comes all the time, its line needs work.
5. Then: MMS, headphones, volume buttons in calls.
6. Wi-Fi that ends: read "wifi:" lines; the status and reason numbers are those of 802.11 (4 idle, 12 pushed to another access point, 17 full, 30 try again later).

No answer from the Wi-Fi card means: look at the switch on the side first (it must be off for flash mode). Since 2026-12-29 the driver looks for the card every 15 s while the screen is on, so the switch can go on later. The slot's own pin is no help: it says "empty" with a card too.
The phone starts from its own storage with our loader, not from SD cards.

## What is tested, and what is not
| | |
|---|---|
| Filesystem: power loss at every write, damaged disks, 65551 files, 1 and 29 GB | On the computer (`tests/fs.rs`), checked by a second reader written from the specification, and by macOS (`tests/exfat.sh`). **The phone made one and reads it** (2026-12-24); many files and power loss only on the computer |
| Names of 64 letters, 65500 files in the apps | Tested in QEMU (`tests/gui.py`). **Not on the phone** |
| Update over USB | Receiver and chip simulated (`tests/update.rs`, `tests/emmc.rs`), the script with pretend phones (`tests/update.py`), a whole update with restart on an emulated i.MX8M Mini (`tests/imx.py`). **Works on the phone** (2026-12-24) |
| Control over USB, log on the storage | The real program `tools/phone.py` against QEMU (`tests/gui.py "usb debugging"`), lines and updates mixed (`tests/update.rs`). **On the phone** (2026-12-29): state, log, work, measure, sleep, peek, i2c. Not tried there: poke, try |
| Partition editor | Simulated chip without power near every change of the table and at samples between (`tests/parts.rs`), a chip of 29820 MB in QEMU (`tests/gui.py partitions`). **A new size worked on the phone** (2026-12-29), the rest not tried there |
| Files across a power cut, no disk, foreign disk | Tested in QEMU (`tests/gui.py`) |
| Wi-Fi: card protocol, waking the chip, loading firmware | Tested with a simulated card and chip (`tests/sdio.rs`, `tests/brcm.rs`), built from what Linux's driver says. **Works on the phone** with the real firmware (2026-12-24) |
| Wi-Fi: messages, search, list of networks | Simulated firmware that accepts only what Linux would send (`tests/brcm.rs`); the screen in QEMU. **Works on the phone** (2026-12-24) |
| Wi-Fi: WPA3 and PMF | The example in the standard (`tests/sae.rs`), a second implementation with OpenSSL (`tests/wpa.py`), a simulated access point behind the simulated chip (`tests/brcm.rs`); login screen in QEMU. **Works on the phone**, 326 s at 5 GHz without a break; at 2.4 GHz the router ended it after 31 s (2026-12-24) |
| Screen and touch chip off in sleep, own use of the phone | Register values and order on an emulated i.MX8M Mini. **Not on the phone** |
| Wi-Fi: joining, WPA2 handshake, keys | Published test vectors, a second implementation in Python with OpenSSL (`tests/wpa.py`, `tests/wpa.rs`), a simulated access point behind the simulated chip (`tests/brcm.rs`); login screen in QEMU. **On the phone only with WPA3** (2026-12-24) |
| Address, names, time | A strict simulated router, damaged packets, and the real internet through QEMU's network (`tests/net.rs`). **Works on the phone** (2026-12-24) |
| Wi-Fi controller: commands, blocks and words both ways, a missing card is noticed | Tested on an emulated i.MX8M Mini with a memory card in the slot. **Works on the phone** (2026-12-24) |
| Reading and unpacking the Wi-Fi firmware from the flash chip | **Works on the phone** (2026-12-24) |
| eMMC driver, which disks are ours; unpacking squashfs | Tested with a strict simulated chip (`tests/emmc.rs`) and volumes from the real mksquashfs (`tests/squash.rs`). **Works on the phone** (2026-12-24) |
| Files on the eMMC: kept over a restart, nothing written outside our partition or on a foreign disk | Tested on an emulated i.MX8M Mini. **Kept on the phone** (2026-12-24, still with BFS) |
| Our boot loader: starts the system from the eMMC in EL2, refuses a damaged one | Tested on an emulated i.MX8M Mini. **Works on the phone** behind Purism's first stage (2026-12-24); refusing a damaged system only in emulation |
| USB debugging | Serial port with a strict simulated controller (`tests/usb.rs`), shared text on an emulated i.MX8M Mini. **Works on the phone** with a Mac (2026-12-24) |
| `flash.sh`, `tools/bootarea.py` | Tested with a made-up boot area and a fake uuu. **Work on the phone** with our loader (2026-12-24) |
| Clock chip and tick on the phone | A real clock chip and one that lost its time, on an emulated i.MX8M Mini. **Works on the phone** (2026-12-24) |
| Charging limits | Any register contents and temperatures (`tests/charger.rs`), an emulated charger, battery and USB-C controller (`tests/imx.py`). **Limits active on the phone** (2026-12-24); warm and cold only in emulation |
| Power button, sleep, brightness | Commands on the bus and the interrupt on an emulated i.MX8M Mini, a simulated bouncing contact (`tests/press.rs`). **Works on the phone** (2026-12-24) |
| Long press, menu, reboot, shut down, LEDs in sleep, battery screen, charge limit, holding Del | QEMU (`tests/gui.py`, `tests/press.rs`), LEDs and battery values on an emulated i.MX8M Mini. **Not on the phone** |
| Memory slowed down in sleep | Order of the firmware calls (`tests/memory.rs`), an emulated i.MX8M Mini without that firmware. **Not on the phone** |
| Time without the chip, freeing the bus, setting the chip | Computer (`tests/rtc.rs`), setting it in QEMU. **Not on the phone**; writing to the real chip only at a first start |
| Maps | Signatures against a second implementation (`tests/ecdsa.py`), TLS against OpenSSL (`tests/tls.sh`), TCP with loss (`tests/tcp.rs`), tiles (`tests/map.rs`), the app in QEMU (`tests/gui.py`), its packets through the phone's Wi-Fi driver with a simulated chip (`tests/brcm.rs`). **Not on the phone** |
| GPS | Its text, also damaged (`tests/gps.rs`), the driver with a real UART in emulation (`tests/imx.py`), the map in QEMU (`tests/gui.py maps`). **Not on the phone** |
| Cameras | Settings of sensors and receivers (`tests/imx.py`), pictures (`tests/photo.rs`, `tests/qoi.py`), app and viewer in QEMU (`tests/gui.py camera`). On the phone: both cameras, focus, a photo, the viewer |
| Modem: calls and SMS | Known messages and damaged ones (`tests/modem.rs`), a pretend phone network with its own code for messages (`tests/network.py`) behind an emulated USB hub (`tests/imx.py`) and in QEMU (`tests/gui.py phone`). **Not on the phone** |
| Sound of calls | Two clocks that differ (`tests/sound.rs`), registers and what the chip is told (`tests/imx.py`). No sound was ever heard. **Not on the phone** |
| Lock screen, passcode, themes | Tested in QEMU (`tests/gui.py`, `tests/theme.rs`). **Not on the phone** |
| Clock app, draw, notes, phone, contacts, calendar, files, disk, settings | Tested in QEMU only (`tests/gui.py`, `tests/date.rs`) |
| seL4 boot, runtime, GUI, touch handling | Tested in QEMU (`tests/gui.py`) |
| I2C, touch report decoding, backlight commands, failure codes | Tested on an emulated i.MX8M Mini (`tests/imx.py`) |
| DSI, PHY and LCDIF register values | Match the Linux formulas (`tests/imx.py`) |
| Power domain, DSI PHY lock, backlight, touch controller found | **Works on the phone** (2026-12-24) |
| Home screen, buttons, drawing | **Work on the phone** (2026-12-24) |
| Panel answers over DSI, 60 frames per second | **Works on the phone** (2026-12-24) |
| Touch interrupt on GPIO1_27 | **Works on the phone** (2026-12-24) |
| U-Boot starting the card with Vol-, seL4 booting | **Works on the phone** (2026-12-24) |

## Notes for later
- Each note is a file, named after its first line. Contacts and events are one file each: up to 32
  texts, a 0 byte after each one. A contact is name and number on two lines, an event starts with its
  date. Limits: 480 letters per text, ASCII only, and the cursor stays at the end.
- Text fields: an app sets `self.form = Some(Form::new([...]))` and gets fields and keyboard.
- Crates: `sel4-sys` alone brings about 60 packages (bindgen, pest), so `src/rt.rs` replaces it.
- The video PLL runs at 8x the pixel clock and also feeds the DSI PHY (1/26).
- DSI link, seen on the phone. Spare capacity for one line with sync and blanking bytes, and the result
  with sync events: -3.7 % static, +0.8 % sometimes static, +19 % (600 Mbit/s) clean.
- Sync pulses (what Linux uses) never gave a clean picture: black or vertical stripes, also at 600 and
  725 Mbit/s. The reason is not known. Panel commands still use it, because they always got through
  that way; at 487 Mbit/s they failed half the time with sync events. Not tried at 600.
- Burst mode faded to black (at 487 Mbit/s).
- In the second run all four self-test answers were green: pixels leave the LCDIF, no memory errors,
  panel voltage on, no receive errors.
- The display memory path clock (RTRM, CCM 0x8b00) must be set, it seems: before that the screen
  stayed empty with every check green. Mode 0 was used then, so this was not tested separately.
- The panel is chosen from the board revision fuses (4 or higher: YS, otherwise Mantix).
- Data enable is active low between LCDIF and DSI (`nwl_dsi_timings` in Linux).
- GPC faults when a program in user mode reads it, although the firmware opens all access filters
  (CSU, AIPSTZ). Probably the block itself only takes privileged accesses. GPIO, IOMUXC, CCM and
  OCOTP work from user mode. Purism's TF-A: source.puri.sm/Librem5/arm-trusted-firmware, `librem5`.
- U-Boot already switches on the PMIC rails LDO5 to LDO7, so there is no PMIC driver.
- The console uses the debug kernel's print call; a release kernel does not have it.
- Image size stays at 65 MB (owner's decision, 2026-12-24). About 3 MB is real data; the rest is free space
  in the FAT16 partition, set by `SECTORS` in `tools/sdimage.py`, and now also the two places for updates.

## Log
- 2026-12-24: Hardware and boot chain researched. Runtime, GUI, drivers, tests and
  image script written. All QEMU tests pass. First image built, not yet flashed.
- 2026-12-24: Filesystem and storage program added, drawings and counter are saved (QEMU only).
- 2026-12-24: First try on the phone: green LED, then PureOS. Stage colors added to `boot.cmd`.
- 2026-12-24: Second try on the phone: seL4 boots, display setup stops. Step blinks added.
- 2026-12-24: Third try on the phone: crash at the power controller. Now done by a firmware call.
- 2026-12-24: Fourth try on the phone: all steps pass, touch found, screen lit but empty. PLL load fixed, self-test added.
- 2026-12-24: Fifth try on the phone: stopped at the clocks by the PLL change. Change undone, self-test extended.
- 2026-12-24: Sixth try on the phone: frames, panel answer and panel state are good, no picture. RTRM clock set, five settings to try.
- 2026-12-24: Seventh try on the phone: **first picture**. Stripes perfect with sync events. Self-test and boot pauses removed.
- 2026-12-24: Self-test run again on the phone: rounds 2 and 3 good, all four answers green.
- 2026-12-24: Eighth try on the phone: **GUI and touch work**, but only in half of the starts. Command order restored, retry added.
- 2026-12-24: Ninth try on the phone: every start works, sometimes heavy static. Linux clocks, comparison test added.
- 2026-12-24: Tenth try on the phone: clock ratio idea disproved, the DSI link is too slow. Now 600 Mbit/s.
- 2026-12-24: Eleventh try on the phone: **clean picture** at 600 Mbit/s with sync events. Self-test removed.
- 2026-12-24: Owner confirms that the phone works well with the final image: action 12 done.
- 2026-12-24: Clock, notes, phone, contacts and calendar added and tested in QEMU.
- 2026-12-24: Files and Disk apps, folders, one file per note, shared text fields. Tested in QEMU.
- 2026-12-24: Settings app. Wi-Fi driver stage 1 (identify the card), not yet on the phone.
- 2026-12-24: Wi-Fi stage 2: chip driver and firmware loader for the BCM43752, without the firmware.
- 2026-12-24: Firmware read from the flash chip, eMMC storage, one image for card and phone, `flash.sh`, our
  own boot loader. All tested in emulation only.
- 2026-12-24: Twelfth try on the phone, from the SD card: **the Wi-Fi firmware runs**, read from the flash chip.
- 2026-12-24: The owner's copy of boot0 is empty; the boot loader must be in the main storage. `flash.sh` stopped by itself.
- 2026-12-24: USB debugging written: serial port, shared text, switch in Settings.
- 2026-12-24: New copy from the start of the main storage: Purism's U-Boot 2022.10 is there, all parts complete.
- 2026-12-24: Wi-Fi stage 3 written: messages to the firmware, search, list in Settings.
- 2026-12-24: First try of `flash.sh` on the phone: macOS refused access (-3) at the first step, nothing was
  written. It now starts `uuu` with `sudo`.
- 2026-12-24: **The system runs from the phone's own storage**, first with U-Boot, then with our Rust boot loader.
- 2026-12-24: **USB debugging works** with the owner's Mac at the first try. All drivers start; the storage chip has
  29820 MB and is recognized as ours, 0 files at that start.
- 2026-12-24: **The Wi-Fi search works on the phone** at the first try, started by our own boot loader: 34 access
  points heard, 10 networks shown.
- 2026-12-24: Clock driver for the phone (`src/bin/clock.rs`). In emulation device interrupts did not arrive because ATF is
  missing there; the test now does ATF's part. `flash.sh` installs only our loader. Counter removed, many drawings,
  filesystem screen, placeholder partition editor. The test "in memory" had used an old program; now the real one.
- 2026-12-24: Phone very hot at idle. Wi-Fi card now off after each search; power is reported over USB (`power.rs`).
- 2026-12-24: On the phone: notes stay, the clock runs, the power report works. Charger found at its own defaults; safe limits added.
  Brightness, lock screen, passcode, power button with sleep and themes added.
- 2026-12-24: On the phone: charging limits active, the power button sleeps but did not wake. Button and backlight made robust, both report over USB.
- 2026-12-24: Owner confirms that the phone wakes up. Added: WPA2 with a saved network, address, time from the internet, battery
  in the top bar and in Settings, charge limits, hold Del, LEDs off in sleep, power menu. All in emulation only.
- 2026-12-24: Warm in sleep: the phone was charging, and the panel and picture signal went on. Both off in sleep now, and the
  phone measures its own use. WPA3 (by the firmware) and PMF written. In emulation only.
- 2026-12-24: First try to join on the phone: the firmware refuses to do WPA3 by itself. Written: the login (`sae.rs`), as Android
  does it. A time limit was too strict when other programs were busy (the first read of the flash chip failed once).
- 2026-12-24: Second try on the phone: the firmware takes all settings, but finds no network. "join" now has the form that the firmware wants,
  and a login message that comes very quickly is not lost any more. WPA2 has used the same command, so it could not work either.
- 2026-12-24: Update over USB debugging, tested with a complete update and restart in `tests/imx.py`.
- 2026-12-24: exFAT instead of BFS, for more files and longer names. The list of files is shared memory now, sorted by `storage`.
  Partition screen reworded. This plan brought up to date.
- 2026-12-24: exFAT works on the phone. Third try to join: "join" already had the right form (firmware 12.1), so that was not the reason. The
  firmware now may begin the login with event 36 too, gets the channel, and `wpa_auth` after `mfp`. All tests pass in emulation; not on the phone yet.
- 2026-12-24: First update over USB on the phone: works, but the script did not see it: opening the port dropped the first texts. Fixed.
- 2026-12-24: **WPA3 works on the phone**, with address and time from the internet, but the router ended it after 31 s. Reasons are in the
  USB text now, 5 GHz is preferred, and another access point is tried after a failure.
- 2026-12-24: With 5 GHz preferred, WPA3 joined at the first try and stayed (watched for 326 s). The second update over USB went through.
- 2026-12-24: Networks with WPA2 and WPA3 are joined with WPA3. Found why the charger and the computer were at times not noticed: reversed
  USB-C roles. The phone is always the charged side and the device now. In emulation only.
- 2026-12-24: Networks with WPA2 and WPA3 are joined with WPA3. Reversed USB-C roles found and corrected. Memory slowed down in sleep.
- 2026-12-24: Maps app drafted: TCP, TLS, vector tiles, search, two fingers. The clock no longer depends on Wi-Fi. All in emulation only.
- 2026-12-24: Address search with Photon (default), TLS 1.2 for it, and Mozilla's list instead of one root.
- 2026-12-24: Certificates on P-256 and P-384, and SHA-384: 111 of Mozilla's 113 roots can be used.
- 2026-12-24: Seen on the phone after a restart: WPA3's login works, then the access point answers "30, not now" (it still thinks that the phone
  is connected), and we went to the other access point, which declined (37, cause not known), with 30 and 60 seconds of waiting. Now "30" means the same
  access point again after a second, and the first three refusals are tried again after a second. The settings say "joining" until then. Not yet tried on the phone.
- 2026-12-24: Maps, pinching: when the first of two fingers was lifted first, the touch driver gave the old finger's place for the one that is left, so
  the map jumped by the distance between them. Fixed and confirmed on the phone (`Fingers` in `src/input.rs`, `tests/touch.rs`). Changing the level of the tiles moves nothing
  (`tests/map.rs`, and `tests/gui.py maps` measures a pinch). Names of places do get new places when the picture is drawn again.
- 2026-12-24: The owner says that the Wi-Fi connects and the map no longer jumps.
- 2026-12-24: Wi-Fi settings: the list no longer closes while the card is started again, keeps its order until the user searches again, and is drawn
  without flashing (`draw_again`). Details of the connection (signal and speed measured each second while they are shown). DNS server: the network's,
  Cloudflare, Quad9, Google or any other; it is used by the clock and by Maps. Address (MAC): made up for each network (the default), new each time,
  or the card's own. It is set before the radio is on. The made-up ones come from a random number (`mark`) in the Settings file, so the card's own can
  not be found out from them. Searches without a chosen network use a random one. Not yet tried on the phone: whether the firmware takes another address
  (if not, it keeps its own, and the details show that).
  Limits: one DNS server, not encrypted, for all networks.
- Open: on 2026-12-24 `tests/imx.py` failed once in 11 runs: after an update the emulated phone did not come back within 60 seconds. Ten more runs, also
  under the same load, were good. Cause not known; if it happens again the test prints the log.
- 2026-12-27: Control over USB, 256 KB log with times, log on the storage, processor time per program, and a real partition editor. The storage program's
  stack was too small for the editor (it crashed at the start in QEMU): now 1 MB.
- 2026-12-29: The phone woke by the cable, but at times did not suspend: replaced the USB-C chip's signal by the charger's. Trial of many suspends with the clock
  chip's alarm. GPS and the place in Maps. In emulation the first GPS driver stopped all programs of lower priority: an interrupt that never ended.
  Version `94a17e07` (on the phone since the same evening; GPS not tried there): `tests/imx.py` 122, `tests/gui.py` 237, `tests/kernel.py` 6, `tests/firmware.py` 9 checks good.
- 2026-12-30: Cameras with app and viewer, modem with calls, SMS and waking, sound of calls. All in emulation only. Version `f3d83c57`: `tests/imx.py` 160,
  `tests/gui.py` 282 checks good. The phone still has `94a17e07`; its 9.8 hours are done, see step 6 of Real suspend.
- 2026-12-30: 9.8 hours of suspend: 192 mA. Damaged files and no Wi-Fi after suspends: cause found (bus clock of the uSDHC), shown over USB, fix and read-back in `421e3d1b`. All tests in emulation ok.
- 2026-12-30: Tiles of the home screen can be moved. `tests/gui.py home` is new; all parts and `tests/imx.py` ok. Cameras tried on the phone: no picture, and turning stops it.
- 2026-12-30: Camera fault found on the phone with a test version: wrong pixel clock for the rear one, and lost access bits that froze the phone. Rear pictures reach memory. Fixed in `5668c354`.
- 2026-12-30: Empty rear picture: the reset pins had the wrong function. Fixed in `5d984c73`; `tests/imx.py` 166, `tests/gui.py camera` 23, photo and QOI tests ok.
- 2026-12-30: Viewfinder at half resolution: `tests/imx.py` 166, `tests/gui.py camera` 23, photo and QOI tests ok. The receiver's start is changed against late pictures. `b203f156` is on the phone: 17 pictures a second, 33 of 33 starts good.
