#!/usr/bin/env python3
"""Run the phone's own drivers on QEMU's i.MX8M Mini, the closest model there is.

- Blocks QEMU lacks (LCDIF, DSI, fuses, video PLL) become plain memory. Afterwards they are
  compared with values computed here from the formulas in the Linux drivers.
- I2C EEPROMs play the backlight and touch chips, so the I2C driver, touch
  decoding and the GUI reaction are tested for real.
This does NOT prove that the panel lights up; only the phone can show that."""
import base64, calendar, json, os, re, socket, struct, subprocess, sys, tempfile, time, zlib, functools
from concurrent.futures import ThreadPoolExecutor

os.chdir(os.path.dirname(os.path.abspath(__file__)) + "/..")
sys.path.insert(0, "tools")
import bootarea, firmware, update
sys.path.insert(0, "tests")
from network import Network
SDK, BIN = "third_party/microkit-sdk-2.4.0", "build/emulated"
os.environ["MICROKIT_SDK"] = os.path.abspath("kernel/sdk")  # that SDK with our kernel
FAKE = {"lcdif": 0x92000000, "dsi": 0x92001000, "ocotp": 0x92002000, "anatop": 0x92003000, "mipi1": 0x92004000, "csi1": 0x92005000, "mipi2": 0x92006000, "csi2": 0x92007000,
        "sai2": 0x92008000, "sai6": 0x92009000, "pwm1": 0x9200a000, "iomuxc": 0x9200b000}
HD, HFP, HSYNC, HBP, VD = 720, 45, 14, 25, 1440
PANELS = {0: ("mantix", 81237, 130, 8, 106), 4: ("ys", 80706, 175, 8, 50)}


def expected(khz, vfp, vsync, vbp):
    """The Linux formulas: nwl-dsi.c, phy-core-mipi-dphy.c, mxsfb_kms.c. Only the bit
    rate is our own: 600 Mbit/s, because the panel's rate leaves no room for blanking."""
    hs_rate = 600000000
    mhz = hs_rate // 1000000
    ps2bc = lambda ps: -(-ps * hs_rate // (8 * 10**12))
    clamp = lambda v, hi=255: max(1, min(v, hi))
    trail = clamp((103 * mhz + 10000) // 10000, 15)
    lp_period = 10**12 // 20000000
    ui = -(-10**12 // hs_rate)
    assert 40000 + 4 * ui < lp_period and 38000 < lp_period  # both "prepare" are 0
    dsi = {0x00: 3, 0x04: 0, 0x08: 1, 0x0c: ps2bc(50000 + 38000 + 262000) + 1,
           0x10: ps2bc(100000), 0x14: 0, 0x18: 1, 0x28: 1000 * 20,
           0x200: HD, 0x204: HD, 0x208: 5, 0x20c: 3, 0x210: 1, 0x214: 1,
           0x218: 1,  # sync events; with 0 as in Linux the phone's panel stays black
           0x21c: HFP, 0x220: HBP, 0x224: HSYNC, 0x22c: vbp, 0x230: vfp, 0x234: 1, 0x23c: VD - 1}
    phy = {0x00: 0, 0x04: 0, 0x08: 0, 0x0c: clamp((144 * mhz - 47500) // 10000),
           0x10: clamp((34 * mhz - 2500) // 1000), 0x14: trail, 0x18: trail, 0x1c: 0, 0x20: 0x25,
           0x34: 0, 0x38: 1, 0x3c: 0, 0x40: 2, 0x44: 2, 0x48: 7}
    lcdif = {0x00: 1 << 19 | 3 << 10 | 3 << 8 | 1 << 5, 0x20: 4 << 21, 0x30: VD << 16 | HD,
             0x40: 0x90000000, 0x50: 0x90000000,
             0x70: 1 << 28 | 1 << 27 | 1 << 26 | 1 << 21 | 1 << 20 | vsync,  # bit 24 off: DE low
             0x80: VD + vfp + vsync + vbp, 0x90: HSYNC << 18 | (HD + HFP + HSYNC + HBP),
             0xa0: (HSYNC + HBP) << 16 | (vsync + vbp), 0xb0: 1 << 18 | HD}
    return dsi, phy, lcdif, hs_rate


# The backlight chip's setup, register and value: errors are read, then leds-lm3692x.c's lm3692x_leds_enable()
# and lm3692x_brightness_set(128).
LIGHT = [(0x1f,), (0x1f,), (0x11, 0), (0x10, 1), (0x19, 0), (0x18, 0), (0x12, 0x81), (0x13, 1 << 5 | 1 << 6 | 3 | 1 << 3),
         (0x15, 0), (0x16, 0), (0x17, 0), (0x11, 0x11), (0x10, 7), (0x19, 128), (0x18, 128 >> 5)]

CONTROL = 0x916001a8  # in src/log.rs, `Shared`: where USB debugging puts a request
FIRST, COUNT = 65 * 2048, 1024 * 2048  # our partition for files, in blocks


def disk(path, start):
    """A 4 GB eMMC chip: `start` at its beginning, the rest as another system left it."""
    with open(path, "wb") as f:
        f.truncate(4 << 30)
        for at in range(0, 80 << 20, 1 << 20): f.seek(at); f.write(b"old data" * 512)
        f.seek(FIRST * 512); f.write(b"old data" * 8192)
        f.seek(0); f.write(start)


def build(tmp, rev):
    """The system for QEMU's machine: tmp/s.img."""
    fuses = bytearray(4096); struct.pack_into("<I", fuses, 0x640, rev)
    open(tmp + "/fuses", "wb").write(fuses)
    text = open("system/librem5.system").read()
    # QEMU puts both chips on the last controller of their kind.
    text = text.replace("0x30b40000", "0x30b60000").replace('phys_addr="0x30820000"', 'phys_addr="0x30840000"')
    # The kernel prints on UART 2 of this board, so the GPS gets UART 3.
    text = text.replace('phys_addr="0x30890000"', 'phys_addr="0x30880000"').replace('irq="59"', 'irq="60"')
    # The modem is at the second USB controller here too.
    text = text.replace('phys_addr="0x38200000"', 'phys_addr="0x32e50000"')
    for mr, addr in FAKE.items():
        fill = f' prefill_path="{tmp}/fuses"' if mr == "ocotp" else ""
        text, n = re.subn(rf'(name="{mr}" size="0x1000") phys_addr="[^"]+"', rf'\1 phys_addr="{addr:#x}"{fill}', text)
        assert n == 1
        if fill:
            text = re.sub(r'(<map mr="ocotp"[^>]*) cached="false"', r"\1", text)
    open(tmp + "/s.system", "w").write(text)
    subprocess.run([SDK + "/bin/microkit", tmp + "/s.system", "--board", "imx8mm_evk", "--config", "debug",
        "--search-path", BIN + "/aarch64-unknown-none/release", "-o", tmp + "/s.img", "-r", tmp + "/r"],
        check=True, capture_output=True)


def run(rev):
    name, khz, *vertical = PANELS[rev]
    tmp = tempfile.mkdtemp()
    build(tmp, rev)
    # One phone still has another system, started from an SD card by U-Boot. The other one
    # has ours on its own storage, started by our boot loader.
    ours = rev == 4
    subprocess.run([sys.executable, "tools/sdimage.py", tmp + "/disk", tmp + "/s.img", "boot.cmd"], check=True)
    disk(tmp + "/emmc", open(tmp + "/disk", "rb").read() if ours else (b"\xeb" + bytes(439) + struct.pack("<I", 0x1234)).ljust(510, b"\0") + b"\x55\xaa")
    sectors = lambda at, count: (lambda f: (f.seek(at * 512), f.read(count * 512))[1])(open(tmp + "/emmc", "rb"))
    before = sectors(0, FIRST), sectors(FIRST, 100000)
    kernel = tmp + "/s.img"
    if ours:
        kernel = tmp + "/boot"; open(kernel, "wb").write(bootarea.flat(open(BIN + "/boot/aarch64-unknown-none/release/boot", "rb").read()))
    flash = bytes((i * 73 + i // 251) & 255 for i in range(2 << 20)); open(tmp + "/flash", "wb").write(flash)
    # One finger down at (450, 1300), on the lock screen: event 0, x 0x1c2, id 0, y 0x514.
    touch = bytearray(512); touch[:7] = bytes([0, 0, 1, 0x01, 0xc2, 0x05, 0x14]); touch[0xa3] = 0x54
    open(tmp + "/touch", "wb").write(touch); open(tmp + "/light", "wb").write(bytes(512))
    args = ["qemu-system-aarch64", "-M", "imx8mm-evk", "-m", "2G", "-display", "none", *FIRMWARE, "-device", f"loader,file={kernel},addr={firmware.SYSTEM:#x},force-raw=on",
        "-serial", "null", "-serial", f"file:{tmp}/log", "-qmp", f"unix:{tmp}/q,server,nowait",
        "-accel", "tcg", "-qtest", f"unix:{tmp}/t,server,nowait", "-qtest-log", "none"]
    for dev, addr in (("touch", "0x38"), ("light", "0x36")):
        args += ["-drive", f"if=none,id={dev},format=raw,file={tmp}/{dev}",
                 "-device", f"at24c-eeprom,drive={dev},rom-size=512,address-size=1,bus=i2c-bus.2,address={addr}"]
    # The clock: one phone's chip runs, the other one's was without power (flag 4) and has nonsense.
    if ours: args += ["-rtc", "base=2027-08-19T23:48:50", "-device", "m41t80,bus=i2c-bus.0,address=0x68"]
    else:
        open(tmp + "/clock", "wb").write((b"\xff" * 8 + bytes(7) + b"\x14").ljust(512, b"\0"))
        args += ["-drive", f"if=none,id=clock,format=raw,file={tmp}/clock",
                 "-device", "at24c-eeprom,drive=clock,rom-size=512,address-size=1,bus=i2c-bus.0,address=0x68"]
    # Battery: 81 % full, and from register 8 on the words 0x1900, 0xc819 and 0xfcc8: 25 C, 4001 mV and the battery gives power.
    # The real chip has a word in each register, this memory only a byte, so they overlap. The other
    # phone has 50 C. The charger as it was on the owner's phone, at the start and after 40 seconds.
    warm = 0x19 if ours else 0x32
    chips = {0x36: bytes(7) + bytes([81, 0, warm, 0xc8, 0xfc]), 0x6a: bytes.fromhex("5c05202e19135a9d03449346" if ours else "5c05203e20135e9d03449356")}
    # Files smaller than 512 bytes are not possible, so these two chips are filled before the start.
    for addr in chips: args += ["-device", f"at24c-eeprom,rom-size=256,address-size=1,bus=i2c-bus.3,address={addr}"]
    # The USB-C chip: only one phone has it, with an agreement for 5 V and 900 mA.
    if ours:
        usb_c = bytearray(256); usb_c[0x34:0x39] = b"\x06" + struct.pack("<I", 100 << 10 | 90); usb_c[0x3f:0x42] = b"\x02\x0d\0"
        # It works, may have both parts (3), and has the wrong one. (0x28 has 17 bytes: 0x34 is among them, and must stay.)
        usb_c[0x03:0x08] = b"\x04APP "; usb_c[0x1a:0x1f] = b"\x04\x6d\0\0\0"; usb_c[0x28:0x2a] = b"\x11\x0b"
        open(tmp + "/usb_c", "wb").write(usb_c * 2)
        args += ["-drive", f"if=none,id=usb_c,format=raw,file={tmp}/usb_c", "-device", "at24c-eeprom,drive=usb_c,rom-size=512,address-size=1,bus=i2c-bus.0,address=0x3f"]
    else:  # this one has not started its firmware
        open(tmp + "/usb_c", "wb").write((b"\0" * 3 + b"\x04BOOT").ljust(512, b"\0"))
        args += ["-drive", f"if=none,id=usb_c,format=raw,file={tmp}/usb_c", "-device", "at24c-eeprom,drive=usb_c,rom-size=512,address-size=1,bus=i2c-bus.0,address=0x3f"]
    # The sensors of the cameras know who they are.
    for name_, addr, bus, at, who in ("front", 0x20, 2, 0x0f16, b"\x46\x08"), ("rear", 0x2d, 3, 0, b"\x30\xc6"), ("lens", 0x0c, 3, 0, b""), ("codec", 0x1a, 2, 4, b"\x02".ljust(11, b"\0") + b"\x62"):
        open(f"{tmp}/{name_}", "wb").write((bytes(at) + who).ljust(65536, b"\0"))
        args += ["-drive", f"if=none,id={name_},format=raw,file={tmp}/{name_}", "-device", f"at24c-eeprom,drive={name_},rom-size=65536,address-size=2,bus=i2c-bus.{bus},address={addr:#x}"]
    # The modem: a serial port behind a hub, which also has something else.
    args += ["-chardev", f"socket,id=modem,path={tmp}/modem,server=on,wait=off", "-device", "usb-hub,bus=usb-bus.1,port=1", "-device", "usb-tablet,bus=usb-bus.1,port=1.1",
             "-device", "usb-serial,bus=usb-bus.1,port=1.3,chardev=modem,always-plugged=on"]
    open(tmp + "/sd", "wb").write(bytes(8 << 20))  # a memory card in the Wi-Fi slot
    args += ["-drive", f"if=sd,bus=1,unit=0,format=raw,file={tmp}/sd"]
    args += ["-drive", f"if=none,id=emmc,format=raw,file={tmp}/emmc", "-device", "emmc,drive=emmc,bus=sd-bus"]
    args += ["-drive", f"if=none,id=flash,format=raw,file={tmp}/flash", "-device", "mx25l1606e,drive=flash,bus=spi"]
    args += ["--trace", "i2c_send", "--trace", "sdhci_send_command", "-D", tmp + "/i2c", "-S"]
    vm = subprocess.Popen(args, stderr=subprocess.PIPE, text=True)
    log = lambda: open(tmp + "/log", errors="replace").read() if os.path.exists(tmp + "/log") else ""
    out, ok = [], True

    def check(what, got, want):
        nonlocal ok
        ok &= got == want
        out.append(("ok   " if got == want else "FAIL ") + f"{name}: {what}" + ("" if got == want else f": got {str(got)[:600]}, want {str(want)[:600]}"))

    try:
        while not (os.path.exists(tmp + "/q") and os.path.exists(tmp + "/t")):
            if vm.poll() is not None: return False, [f"FAIL {name}: did not start", vm.stderr.read()]
            time.sleep(0.05)
        s = socket.socket(socket.AF_UNIX); s.connect(tmp + "/q"); f = s.makefile("rw")
        def qmp(cmd, **a):
            f.write(json.dumps({"execute": cmd, "arguments": a}) + "\n"); f.flush()
            while "return" not in (r := json.loads(f.readline())):
                assert "error" not in r, r
        f.readline(); qmp("qmp_capabilities")
        t = socket.socket(socket.AF_UNIX); t.connect(tmp + "/t")
        def poke(size, addr, value): t.sendall(f"{size} {addr:#x} {value:#x}\n".encode()); assert t.recv(9) == b"OK\n"
        for addr, data in chips.items():
            poke("writew", 0x30a50008, 0x80); poke("writew", 0x30a50008, 0xb0)  # on, start
            for byte in bytes([addr << 1, 0]) + data: poke("writew", 0x30a50010, byte)
            poke("writew", 0x30a50008, 0x80); poke("writew", 0x30a50008, 0)
        qmp("cont")
        end = time.time() + 40
        while "gui: ready" not in log() and "MON|ERROR" not in log() and time.time() < end and vm.poll() is None:
            time.sleep(0.1)
        if "gui: ready" not in log():
            return False, [f"FAIL {name}: did not start", log()[-1500:], vm.stderr.read() if vm.poll() else ""]
        time.sleep(0.5)
        def memory(addr, size):
            qmp("pmemsave", val=addr, size=size, filename=tmp + "/m"); return open(tmp + "/m", "rb").read()
        def regs(addr, offsets):
            d = memory(addr, 4096); return {o: struct.unpack_from("<I", d, o)[0] for o in offsets}
        pixel = memory(0x90000000 + (1396 * 720 + 400) * 4, 4)[:3][::-1].hex()
        check("touch read over I2C lights the handle of the lock screen", pixel, "3a7bd5")
        network = Network(tmp + "/modem"); end = time.time() + 25
        while "modem: Ready" not in log() and time.time() < end: time.sleep(0.2)
        check("modem: behind the hub, and in the network", re.findall(r"modem: (.*)", log()), ["power on", "Starting", "0403:6001 is there", "Searching", "Ready"])
        levels, outputs = struct.unpack("<II", memory(0x30200000, 8))
        check("modem: the hub inside the phone has power", (levels >> 14 & 1, outputs >> 14 & 1), (1, 1))
        levels, = struct.unpack("<I", memory(0x30220000, 4))
        check("modem: power, not in reset, not silent", [levels >> bit & 1 for bit in (18, 1, 16, 13)], [1, 1, 0, 0])
        network.message("+33612345678", "hello"); time.sleep(1.5)
        check("modem: a message, and a call", ("a message has arrived" in log(), log().count("modem: call")), (True, 0))
        network.ring("+33612345678"); shakes, end = set(), time.time() + 4
        while time.time() < end: shakes.add(tuple(regs(FAKE["pwm1"], (0, 12, 16)).values())); time.sleep(0.1)
        check("sound: the vibrator, on and off", shakes >= {(2 << 16 | 1, 2000, 1000), (0, 2000, 1000)}, True)
        # fsl_sai.c: the chip and the modem give the clocks (I2S), and the modem's frames begin high.
        def port(leader, begins):
            way = lambda at, leads, out: {at + 0x0c: 63, at + 0x10: 1 << 25 | (0 if leads else 1 << 30), at + 0x14: 1 << 16, at + 0x18: 1 << 28 | 1 << 16 | 15 << 8 | 3 << 3 | begins << 1 | out << 5, at + 0x1c: 0x0f0f0f00, at + 0x60: 0xfffffffc}
            return {0x08: 1 << 31, 0x88: 1 << 31 | 1 << 8, **way(0, leader == 0, 1), **way(0x80, leader == 0x80, 0)}
        check("sound: it rings, without the modem", (regs(FAKE["sai2"], port(0, 1)), regs(FAKE["sai6"], (8, 0x88))), (port(0, 1), {8: 0, 0x88: 0}))
        network.call[1] = 0; time.sleep(3)
        check("sound: a call goes both ways", (regs(FAKE["sai2"], port(0, 1)), regs(FAKE["sai6"], port(0x80, 0))), (port(0, 1), port(0x80, 0)))
        clock, more = regs(FAKE["anatop"], (0, 4)).values()
        check("sound: its clock is 32 times 24.576 MHz", (clock, abs(20e6 * ((more & 0x7f) + 1 + (more >> 7) / 2**24) - 32 * 24576000) < 10), (1 << 21 | 1 << 15 | 4 << 5, True))
        network.hang_up(); time.sleep(2.5)
        check("modem: the call is noticed, and its end", re.findall(r"modem: call (.*)", log()), ["Incoming", "Active", "None"])
        check("sound: it ends with the call", (re.findall(r"sound: (rings|a call|off|no clock)", log()), regs(FAKE["sai2"], (8, 0x88)), regs(FAKE["sai6"], (8, 0x88)), regs(FAKE["anatop"], (0,))[0] >> 19 & 1), (["rings", "a call", "off"], {8: 0, 0x88: 0}, {8: 0, 0x88: 0}, 1))
        # What the chip was told, from the numbers in wm8962.c and alsa-ucm-conf: register and value.
        told = [int(v, 16) for v in re.findall(r"i2c_send.*addr:0x1a\) data:0x(\w\w)", open(tmp + "/i2c").read())]
        words = [told[i] << 8 | told[i + 1] for i in range(0, len(told) - 1, 2)]
        way = lambda loud: [0x31, 0x13, 7, 0x142 | (0 if loud else 0x20), 0x33, 6 if loud else 2, 0x19, 0xc0 if loud else 0x4cc, 0x1a, 0x190 if loud else 0x188, 0x28 if loud else 0x29, 0x176 if loud else 0x173, 5, 0x10, 0x31, 0x41 if loud else 0x82]
        at = words.index(4) if 4 in words else 0
        check("sound: the chip is asked who it is, and gets its clocks", (words[:5], words[at - 2:at + 3]), ([15, 15, 0x6243, 0x7f, 0], [8, 0x9e4, 4, 8, 0x9e7]))
        check("sound: loud when it rings, then at the ear with the microphone, then off", words[at + 3:], way(True) + way(False) + [0x31, 0x13, 15, 0x6243, 8, 0x9c4])
        # More than the rings have room for.
        heard = len(network.heard); [network.say("+CSQ: 9,99") or time.sleep(0.02) for _ in range(120)]; time.sleep(11); check("modem: it goes on after many transfers", (len(network.heard) - heard > 3, "modem: lost" in log()), (True, False))
        dsi, phy, lcdif, hs_rate = expected(khz, *vertical)
        check("DSI host registers", regs(FAKE["dsi"], dsi), dsi)
        got = memory(FAKE["dsi"], 4096)
        check("DSI PHY registers", {o: struct.unpack_from("<I", got, 0x300 + o)[0] for o in phy}, phy)
        check("LCDIF registers", regs(FAKE["lcdif"], lcdif), lcdif)

        check("storage and Wi-Fi: their bus clock is the 133 MHz of AHB", regs(0x30388900, (0,))[0], 0x14000000)
        cm, cn, co = struct.unpack_from("<I", got, 0x328)[0], *(struct.unpack_from("<I", got, o)[0] for o in (0x324, 0x32c))
        check("PHY PLL codes for 48 / 1 / 2", (cm, cn, co), (0xc0 | (48 - 32), 0x1f, 1))
        cfg0, cfg1 = regs(FAKE["anatop"], (0x10, 0x14)).values()
        check("video PLL is on, not bypassed, no load pending", cfg0, 1 << 21 | 1 << 15 | 4 << 5)
        real = 25000000 / 5 * 8 / 2 * ((cfg1 & 0x7f) + 1 + (cfg1 >> 7) / 2**24)  # clk-frac-pll.c
        check("video PLL = 8 x pixel clock", abs(real - khz * 8000) < 100, True)
        bits = real / 26 * 48 / 2
        check("DSI bit rate within 1 % of 600 Mbit/s", abs(bits / hs_rate - 1) < 0.01, True)
        # Bytes per line in sync pulse mode: short packets are 4 bytes, long ones add 6.
        line = 4 + 6 + 3 * HSYNC + 4 + 6 + 3 * HBP + 6 + 3 * HD + 6 + 3 * HFP
        room = (HD + HFP + HSYNC + HBP) / (khz * 1000) * bits / 8 * 4
        check("a line fits on the link with 10 % to spare", room > line * 1.1, True)
        # CPU 0 is on (0), CPU 1 is off (1), and level 1, the whole cluster, is on (0).
        check("firmware calls get through", "firmware says 0 1 0" in log(), True)
        check("a failed step is tried again", log().count("FAILED at step 9"), 1)
        check("storage is ready", "storage: ready, 0 files" in log(), True)
        check("the chip is seen as ours only if it is", re.findall(r"storage: chip with (.*)", log()), [f"4096 MB, ours, system {zlib.crc32(open(tmp + '/s.img', 'rb').read()):08x}" if ours else "4096 MB, not ours"])
        check("touch chip found", "touch: ready, chip 0x54" in log(), True)
        end = time.time() + 15
        while "wifi: flash" not in log() and time.time() < end: time.sleep(0.1)
        check("Wi-Fi: no card is noticed, with both pin settings", re.findall(r"wifi: enable pins (.*)", log()), ["0: Err(NoAnswer)", "1: Err(NoAnswer)"])
        check("Wi-Fi: blocks and words can be written and read", re.findall(r"wifi: memory card (.*)", log()), ['Ok("works")'])
        total = 0
        for byte in flash[0x30005:0x30005 + 0x10001]: total = (total * 31 + byte) & (1 << 64) - 1
        check("flash chip: the right bytes arrive", re.findall(r"wifi: flash (.*)", log()), [f"Ok(()) {total:x}"])
        check("USB-C: its chip can use the wires to the flash chip", struct.unpack("<I", memory(0x30240004, 4))[0] >> 6 & 15, 0)
        (kept, seconds), = re.findall(r"clock: ready, time (.*): (\d+)", log())
        start = calendar.timegm((2027, 8, 19, 23, 48, 50) if ours else (2026, 12, 24, 0, 0, 0))
        check("clock: the right time", (kept, 0 <= int(seconds) - start < (40 if ours else 1)), ("kept" if ours else "was lost", True))
        asked = lambda: len(re.findall(r"addr:0x68\) data:0x00", open(tmp + "/i2c").read()))
        before_wait = asked(); time.sleep(5)
        check("clock: the GUI asks once a second", 4 <= asked() - before_wait <= 6, True)
        volts = int((0xc800 | warm) * 78.125 / 1000); flows = int((0xfcc8 - 65536) * 1.5625 / (1.667 if ours else 5))
        check("power: the right numbers", re.findall(r"power: (battery .*), \[", log())[:1], [f"battery 81 %, 0 mAh, {volts} mV, {flows} mA, {warm} C, {'Paused' if ours else 'Charging'}, allowed {'Full' if ours else 'Off'}, cable {900 if ours else 500} mA"])
        if ours:  # before any sleep: afterwards Wi-Fi is as in the settings, which is off
            commands = lambda: re.findall(r"sdhci_send_command CMD(\d+) ARG\[0x(\w+)\]", open(tmp + "/i2c").read())
            searches = lambda: len([1 for a, b in zip(commands(), commands()[1:]) if (a[0], b) == ("00", ("05", "00000000"))])
            end = time.time() + 20
            while searches() < 3 and time.time() < end: time.sleep(0.3)
            check("Wi-Fi: without a card it looks again", searches() >= 3, True)
        # The cameras: first the rear one was on, now it is the front one. The numbers are from the Linux drivers.
        end = time.time() + 20
        while "camera: Front is on" not in log() and time.time() < end: time.sleep(0.2)
        check("cameras: each sensor answers", re.findall(r"camera: (.*)", log()), ["Rear is on", "off after 0 pictures, 0 times too late", "Front is on"])
        def sensor(which, *numbers): d = open(f"{tmp}/{which}", "rb").read(); return {f"{at:04x}": d[at:at + size].hex() for at, size in numbers}
        two = lambda *numbers: [(at, 2) for at in numbers]
        check("cameras: the front sensor's settings", sensor("front", *two(0x0a12, 0x0a14, 0x0006, 0x0008, 0x0074, 0x0f2a, 0x2000, 0x3316, 0x004c), (0x0077, 1), (0x0a00, 1)),
            {"0a12": "0660", "0a14": "04c8", "0006": "09de", "0008": "0ed8", "0074": "03e8", "0f2a": "4124", "2000": "100a", "3316": "c3d8", "004c": "0100", "0077": "10", "0a00": "01"})
        check("cameras: the rear sensor's settings, and it has stopped", sensor("rear", *two(0x034c, 0x034e, 0x0112, 0x030e, 0x0202, 0x0204, 0x3c38), (0x0114, 1), (0x3403, 1), (0x3c1e, 1), (0x0100, 1)),
            {"034c": "0838", "034e": "0618", "0112": "0808", "030e": "0056", "0202": "03e8", "0204": "0040", "3c38": "0028", "0114": "01", "3403": "47", "3c1e": "00", "0100": "00"})
        receiver = {0x100: 1, 0x104: 0xc, 0x110: 0x1ff, 0x180: 1, 0x188: 64}
        check("cameras: the receivers, one works and one has stopped", (regs(FAKE["mipi1"], receiver), regs(FAKE["mipi2"], receiver)), (receiver, {**receiver, 0x104: 0xf}))
        places, normal = [0x95000000, 0x95400000], 0x2d000  # with zeros there the first pixels stop the whole phone
        front = {0: 1 << 24 | 3 << 19 | 1 << 17 | 1 << 12 | 1 << 11 | 7 << 8 & 0x300 | 2, 4: 3 << 30, 8: 1 << 15 | 1 << 14 | 1 << 12 | 1 << 7 | 2 << 4 | 1 << 3,
                 0x14: 1632 * 1224 // 4, 0x28: places[0], 0x2c: places[1], 0x30: 0, 0x34: 1632 << 16 | 1224, 0x48: normal | 1 << 31 | 0x2b << 25 | 1 << 22 | 2 << 18 | 1 << 9 | 3 << 4}
        rear = {0: front[0] & ~(1 << 24 | 3 << 19), 4: 3 << 30, 8: 1 << 15 | 1 << 14 | 2 << 4, 0x14: 2104 * 1560 // 4, 0x28: places[0], 0x2c: places[1], 0x30: 0, 0x34: 2104 << 16 | 1560, 0x48: normal | 0x2a << 25 | 1 << 22 | 2 << 18 | 1 << 9 | 3 << 4}
        check("cameras: what writes the pictures to memory", (regs(FAKE["csi1"], front), regs(FAKE["csi2"], rear)), (front, rear))
        check("cameras: their reset pins are GPIOs, or a sensor is never reset", regs(FAKE["iomuxc"], (0x8c, 0x90)), {0x8c: 5, 0x90: 5})
        check("cameras: the clocks for their pixels, 200 and 333 MHz, the second is off again", (regs(0x3038bd80, (0,))[0], regs(0x3038bf00, (0,))[0]), (0x14040000, 0x04000002))
        levels = struct.unpack("<I", memory(0x30200000, 4))[0]
        check("cameras: power, and only the front one out of reset", [levels >> bit & 1 for bit in (0, 25, 26)], [1, 1, 0])
        # The power button: its interrupt, at the interrupt controller.
        check("the power button's driver runs", "button: ready" in log(), True)
        def press():
            count = os.path.getsize(tmp + "/i2c")
            for level in 1, 0: t.sendall(f"set_irq_in /machine/soc/gic unnamed-gpio-in 4 {level}\n".encode()); assert t.recv(9) == b"OK\n"; time.sleep(0.05)
            time.sleep(1.5)
            new = open(tmp + "/i2c").read()[count:]
            return [int(v, 16) for v in re.findall(r"i2c_send.*addr:0x36\) data:0x(\w\w)", new) if int(v, 16) not in (5, 6, 8, 9, 10)]
        state = [0x10, 0x19, 0x1f]  # read for the log
        def lights():
            found = []
            for port, bit in (0x30240000, 2), (0x30200000, 13):  # green, blue
                t.sendall(f"readl {port:#x}\n".encode()); found.append(int(t.recv(64).split()[1], 16) >> bit & 1)
            return found
        check("both lights are on", lights(), [1, 1])
        check("power button: the light goes off", press(), [0x10, 0] + state)
        check("power button: no light in sleep", lights(), [0, 0])
        def picture():
            """Panel supply, touch chip and panel out of reset; the link's PLL and power off."""
            t.sendall(b"readl 0x30200000\n"); port = int(t.recv(64).split()[1], 16)
            return [port >> bit & 1 for bit in (20, 24, 29)] + [struct.unpack("<I", memory(FAKE["dsi"] + at, 4))[0] for at in (0x31c, 0x300)]
        check("power button: panel, touch chip and link are off", (picture(), log().count("display: off")), ([0, 0, 0, 1, 1], 1))
        dark = memory(0x90000000, 720 * 1440 * 4); check("power button: and the picture", any(dark), False)
        levels = struct.unpack("<I", memory(0x30200000, 4))[0]
        check("power button: and the camera", ([levels >> bit & 1 for bit in (0, 25, 26)], "camera: off" in log().split("Front is on")[1]), ([0, 0, 0], True))
        check("power button: the light comes back", press(), [v for pair in LIGHT for v in pair] + state)
        check("power button: and the small lights", lights(), [1, 1])
        check("power button: panel, touch chip and link are on", picture(), [1, 1, 1, 0, 0])
        got = memory(FAKE["dsi"], 4096)
        check("power button: with the same settings as before", (regs(FAKE["dsi"], dsi), {o: struct.unpack_from("<I", got, 0x300 + o)[0] for o in phy}, regs(FAKE["lcdif"], lcdif)), (dsi, phy, lcdif))
        check("power button: and the lock screen", memory(0x90000000 + (1000 * 720 + 10) * 4, 3)[::-1].hex(), "10151c")
        press(); check("power button: again and again", press()[-5:], [0x18, 128 >> 5] + state)
        check("power button: each press is in the log", re.findall(r"(button: pressed.*|touch: a.*), \d+ ignored|(touch: a\w+)", log()), [("button: pressed, Short", ""), ("", "touch: asleep"), ("button: pressed, Short", ""), ("", "touch: awake")] * 2)
        if ours:
            # What the phone itself uses is only measured for USB debugging.
            quiet = "itself uses" not in log()
            poke("writel", 0x91600008, 1); end = time.time() + 75
            while "itself uses" not in log() and time.time() < end: time.sleep(0.2)
            poke("writel", 0x91600008, 0); time.sleep(1.5)
            check("power: the phone's own use, only when it is wanted", (quiet, re.findall(r"itself uses (.*)", log())), (True, [f"{-flows} mA, {-flows * volts // 1000} mW, 6 values"]))
        length, done, wanted = struct.unpack("<3I", memory(0x91600000, 12))
        kept = memory(0x91608000, length).decode()
        check("USB debugging: off, and nothing half written", (wanted, done), (0, length))
        qmp("quit"); vm.wait(10)
        # What the programs print, as USB debugging would send it. The rest is from the kernel.
        printed = lambda text: sorted(line for line in text.splitlines() if re.match(r"\[ *[\d.]+\] (display|touch|storage|clock|power|button|gui|wifi|gps|camera|modem|sound): ", line))
        check("USB debugging: all lines are in the shared memory", printed(kept), printed(log()))
        check("USB debugging: no program is missing", {line.split("] ")[1].split(":")[0] for line in printed(kept)}, {"display", "touch", "storage", "clock", "power", "button", "gui", "wifi", "gps", "camera", "modem", "sound"})
        if ours:
            told = set(re.findall(r"addr:0x68\) data:0x(\w\w)", open(tmp + "/i2c").read()))
            check("clock: a running chip is only read", told, {"00", "0f"})
        else:
            check("clock: the other one is set to the first day", open(tmp + "/clock", "rb").read(16).hex(), "0000000004241226" + "00" * 7 + "10")
        sdio = re.findall(r"sdhci_send_command CMD(\d+) ARG\[0x(\w+)\]", open(tmp + "/i2c").read())
        # Every write to the chip comes right after "so many blocks" (CMD23).
        writes = [(int(b[1], 16), int(a[1], 16)) for a, b in zip(sdio, sdio[1:]) if b[0] == "25" and a[0] == "23"]
        inside = all(FIRST <= at and at + count <= FIRST + COUNT for at, count in writes)
        check("storage: only our own partition is written", (inside, len(writes) > 0, sectors(0, FIRST) == before[0]), (True, ours, True))
        check("storage: a new partition gets a filesystem", sectors(FIRST, 1)[3:11] == b"EXFAT   ", ours)
        check("storage: the rest stays as it was", sectors(FIRST + 36000, 64000) == before[1][36000 * 512:] and (ours or sectors(FIRST, 36000) == before[1][:36000 * 512]), True)
        sdio = sdio[next(i for i, c in enumerate(sdio) if c == ("05", "00000000")) - 1:]
        check("Wi-Fi: CMD0, then CMD5, reach the bus", [(int(c), int(a, 16)) for c, a in sdio][:44], ([(0, 0)] + [(5, 0)] * 21) * 2)
        pattern = bytes((i * 7 + i // 256) & 255 for i in range(1536))
        card = open(tmp + "/sd", "rb").read()
        check("Wi-Fi: the right bytes arrived, and no others", card, (bytes(512) + pattern).ljust(4096, b"\0") + pattern[:509] + bytes((8 << 20) - 4096 - 509))
        if ours:
            to_usb_c = "".join(re.findall(r"addr:0x3f\) data:0x(\w\w)", open(tmp + "/i2c").read()))
            check("USB-C: from now on only the device", (to_usb_c.count("281108"), log().count("USB-C roles were 3")), (1, 1))
            check("USB-C: reversed parts end with one new connection", (to_usb_c.count("0901010804" + b"DISC".hex()), log().count("connecting again")), (1, 1))
            check("USB-C: what else is set stays", open(tmp + "/usb_c", "rb").read()[0x2a:0x39], bytes(10) + b"\x06" + struct.pack("<I", 100 << 10 | 90))
        else:
            check("USB-C: a chip that did not start is started again", ("0804" + b"GAID".hex() in "".join(re.findall(r"addr:0x3f\) data:0x(\w\w)", open(tmp + "/i2c").read())), log().count("gets GAID")), (True, 1))
        sent = [int(v, 16) for v in re.findall(r"addr:0x36\) data:0x(\w\w)", open(tmp + "/i2c").read())]
        # leds-lm3692x.c: lm3692x_leds_enable() and then lm3692x_brightness_set(128)
        # The battery chip has the same address on another bus, and later.
        filled, light, bright, later = sent[:13], sent[13:41], sent[41:45], sent[45:]
        later = [v for v in later if v not in {n for pair in LIGHT for n in pair} | {0x1f}]  # and what the power button did, above
        check("the GUI sets the brightness", bright, [0x19, 128, 0x18, 128 >> 5])
        check("power: the battery's chip is only read", set(later) <= {5, 6, 8, 9, 10}, True)
        # 1472 mA and 4192 mV, or off for the battery that is too warm. The program reads it back.
        check("power: the charger has our limits", ["".join(x.split(", "))[:24] for x in re.findall(r"power: battery .* \[(.*)\]", log())[:1]], ["5005601e17115a8d00449346" if ours else "4805600e0811428d00449356"])
        check("power: no trouble", (log().count("charger had"), "does not answer" in log()), (1, False))
        check("backlight commands on the I2C bus", light, [v for pair in LIGHT for v in pair])
        if ours:
            # A second start, as after an update: files that are there must stay.
            after = sectors(FIRST, 100000); os.remove(tmp + "/log")
            vm = subprocess.Popen(args[:args.index("--trace")], stderr=subprocess.PIPE, text=True); end = time.time() + 40
            while "gui: ready" not in log() and time.time() < end: time.sleep(0.1)
            check("storage: the next start keeps everything", ("storage: ready" in log(), sectors(FIRST, 100000) == after), (True, True))
            # A new system, put into memory as USB debugging does it (tests/update.rs), and its interrupt.
            new = open(tmp + "/s.img", "rb").read() + b"a little longer"; name = f"system {zlib.crc32(new):08x}"
            t = socket.socket(socket.AF_UNIX); t.connect(tmp + "/t")
            def put(addr, data): t.sendall(f"b64write {addr:#x} {len(data):#x} {base64.b64encode(data).decode()}\n".encode()); assert t.recv(9) == b"OK\n"
            def go(state):
                poke("writel", 0x94000000, state)
                for level in 1, 0: t.sendall(f"set_irq_in /machine/soc/gic unnamed-gpio-in 40 {level}\n".encode()); assert t.recv(9) == b"OK\n"
            def said(count=1):
                end = time.time() + 30
                while len(found := re.findall(r"new (system \w+: .*)", log())) < count and time.time() < end: time.sleep(0.1)
                return found
            announced, answers = update.announcement(new)[16:], []
            put(0x94000004, announced[:4] + b"\1\2\3\4"); go(1); said(1); put(0x94001000, new); go(3); said(2)  # damaged
            put(0x94000004, struct.pack("<2I", 17 << 20, 0)); go(1); said(3)
            check("update: a bad one is refused", said(3), ["system 04030201: send it", "system 04030201: no, it was damaged on the way", "system 00000000: no, it is too large"])
            check("update: and the old one stays", sectors(0, FIRST) == before[0], True)
            os.truncate(tmp + "/log", 0)
            put(0x94000004, announced); go(1); said(1); go(3)
            end = time.time() + 60
            while log().count("gui: ready") < 1 and time.time() < end: time.sleep(0.1)
            text = log().replace("\0", "")
            if "gui: ready" not in text: print("the log after the update, alive:", vm.poll() is None, repr(text[-3000:]))
            check("update: the phone restarts with the new one", (said(2), re.findall(r"storage: chip with .*(system \w+)", text), "gui: ready" in text), ([f"{name}: send it", f"{name}: installed"], [name], True))
            check("update: it is beside the old one, and the files stay", (sectors(65536 + 2048, len(new) // 512) == new[:len(new) // 512 * 512], sectors(1, 60000) == before[0][512:60001 * 512], sectors(FIRST, 100000) == after), (True, True, True))
            vm.kill(); vm.wait()
            # One wrong bit in the system: the loader must refuse it.
            with open(tmp + "/emmc", "r+b") as f: f.seek(35 << 20); c = f.read(1); f.seek(35 << 20); f.write(bytes([c[0] ^ 4]))
            os.remove(tmp + "/log")
            vm = subprocess.Popen(args[:args.index("--trace")] + ["--trace", "imx_gpio_write", "-D", tmp + "/leds"], stderr=subprocess.PIPE, text=True)
            # Count how often the red LED goes on, until it stays off for a second.
            blinks, since, end = 0, time.time(), time.time() + 30
            while time.time() < end and (blinks == 0 or time.time() - since < 1):
                time.sleep(0.05)
                values = [int(v, 16) for v in re.findall(r"gpio5:\[DR\] <- 0x(\w+)$", open(tmp + "/leds").read(), re.M)] if os.path.exists(tmp + "/leds") else []
                now = sum(b & 8 > a & 8 for a, b in zip([0] + values, values))
                if now != blinks: blinks, since = now, time.time()
            check("boot loader: a damaged system is not started, 3 red blinks", (blinks, log()), (3, ""))
    finally:
        if vm.poll() is None: vm.kill()
    return ok, out


def suspend():
    """A phone without a cable really suspends by itself, until the button or a cable wakes it."""
    tmp = tempfile.mkdtemp(); build(tmp, 0); out = []
    args = ["qemu-system-aarch64", "-M", "imx8mm-evk", "-m", "2G", "-display", "none", *FIRMWARE, "-device", f"loader,file={tmp}/s.img,addr={firmware.SYSTEM:#x},force-raw=on",
        "-serial", "null", "-serial", f"file:{tmp}/log", "-serial", f"unix:{tmp}/gps,server,nowait", "-monitor", "none", "-accel", "tcg", "-qtest", f"unix:{tmp}/t,server,nowait", "-qtest-log", "none", "-device", "m41t80,bus=i2c-bus.0,address=0x68"]
    for bus, addr in (2, 0x38), (2, 0x36), (3, 0x36), (3, 0x6a): args += ["-device", f"at24c-eeprom,rom-size=256,address-size=1,bus=i2c-bus.{bus},address={addr}"]
    # Its USB-C chip started from the cable's power. Twice the same, because QEMU takes one bit of the address from the last access.
    open(tmp + "/usb_c", "wb").write(((bytes(3) + b"\x04APP ").ljust(0x2d, b"\0") + b"\x0c\x1d" + bytes(256 - 0x2f)) * 2)
    args += ["-drive", f"if=none,id=usb_c,format=raw,file={tmp}/usb_c", "-device", "at24c-eeprom,drive=usb_c,rom-size=512,address-size=1,bus=i2c-bus.0,address=0x3f"]
    log = lambda: open(tmp + "/log", errors="replace").read() if os.path.exists(tmp + "/log") else ""
    def wait(done, seconds):
        end = time.time() + seconds
        while not done() and time.time() < end: time.sleep(0.05)
    def check(what, got, want): out.append((got == want, ("ok   " if got == want else "FAIL ") + f"suspend: {what}" + ("" if got == want else f": got {got}, want {want}; the log ends {log()[-1500:]!r}")))
    vm = subprocess.Popen(args, stderr=subprocess.PIPE, text=True)
    try:
        wait(lambda: os.path.exists(tmp + "/t"), 5); chip = firmware.Chip(tmp + "/t")
        wait(lambda: "gui: ready" in log(), 40); time.sleep(1.5)
        def line(port, number, level): chip.ask(f"set_irq_in /machine/soc/{port} unnamed-gpio-in {number} {level}")
        def cable(): line("gpio3", 3, 0); line("gpio3", 3, 1)  # the charger's line, low for a moment when there is news
        line("gpio3", 3, 1); line("gpio1", 9, 1); line("gpio3", 15, 1)  # nor an alarm, nor the modem
        def ask(number, request=b"gui suspend"):
            # as in src/control.rs: the text, its number and length, and then that it is there
            chip.ask(f"write {CONTROL + 20:#x} {len(request):#x} 0x{request.hex()}")
            for at, value in (4, number), (8, len(request)), (0, 1): chip.ask(f"writel {CONTROL + at:#x} {value:#x}")
            chip.ask("writel 0x9160000c 2")  # not USB's real state: its program notices with the next interrupt, and tells the GUI
            for level in 1, 0: chip.interrupt(40, level); time.sleep(0.05)
            wait(lambda: chip.news()[0] == number, 50)
        def press(): chip.interrupt(4, 1); time.sleep(0.1); chip.interrupt(4, 0)
        # The GPS chip: its lines come in pieces, and one is damaged.
        gps = socket.socket(socket.AF_UNIX); gps.connect(tmp + "/gps")
        nmea = lambda text: f"${text}*{functools.reduce(lambda a, b: a ^ b, text.encode()):02X}\r\n"
        said = nmea("GPGSV,1,1,02,01,40,083,46,02,17,308,33") + nmea("GPGGA,1,,,,,0,00,99,,,,,,") + nmea("GPGGA,2,4807.038,N,01131.000,E,1,08,0.9,5,M,4,M,,").replace("4807", "4907")
        said += nmea("GLGSV,1,1,01,65,40,083,21") + nmea("GPGGA,3,4807.038,N,01131.000,E,1,08,0.9,5,M,4,M,,")
        for i in range(0, len(said), 23): gps.sendall(said[i:i + 23].encode()); time.sleep(0.03)
        gps.sendall(b"." * 16); wait(lambda: "gps: the place" in log(), 5); place = [struct.unpack("<d", bytes.fromhex(chip.ask(f"read {0x91004000 + at:#x} 8")[0].decode()[2:]))[0] for at in (16, 24)]
        check("GPS: the place is understood, and a damaged line is not", (re.findall("gps: (.*)", log().replace("\r", "")), [round(p, 6) for p in place]), (["on", "the chip talks", "the place is known, 1 satellites heard"], [48.1173, 11.516667]))
        check("GPS: 9600 baud, as far as QEMU keeps it", int(chip.ask("readl 0x308800a8")[0], 16) + 1, 25_000_000 // 16 * 96 // 9600)
        ask(1)
        check("the USB-C chip has been told once to take the phone's power", log().count("gets DBfg"), 1)
        check("the firmware is asked once, and it stays suspended", (chip.news(), "gui: suspends at" in log(), "does not suspend" in log()), ([1, 0, 0], True, False))
        length = len(log()); chip.interrupt(5, 1); time.sleep(3)
        check("nothing runs, and another interrupt does not wake it", (chip.news(), len(log())), ([1, 0, 0], length))
        chip.interrupt(5, 0); press()
        def state(): return chip.news(), log().count("s of suspend"), log().count("gui: awake\n"), log().count("display: on")
        wait(lambda: "gui: awake\n" in log().replace("\r", ""), 10); time.sleep(1.5)
        log = (lambda old: lambda: old().replace("\r", ""))(log)
        check("the button wakes it, and the screen goes on", state(), ([1, 1, 0], 1, 1, 2))
        ask(2); cable(); wait(lambda: log().count("s of suspend") == 2, 10); time.sleep(1.5)
        check("the charger wakes it too, and the screen stays off", state(), ([2, 2, 0], 2, 1, 2))
        wait(lambda: "no suspend now, because of the charger" in log(), 50); check("not right after news from the charger", state(), ([2, 2, 0], 2, 1, 2))
        wait(lambda: chip.news()[0] == 3, 50); time.sleep(1); check("it suspends again by itself", state(), ([3, 2, 0], 2, 1, 2))
        press(); wait(lambda: log().count("gui: awake\n") == 2, 10); time.sleep(1.5)
        check("and wakes again", state(), ([3, 3, 0], 3, 2, 3))
        chip.ask("writel 0x91600008 0"); length = len(log()); ask(4, b"gui suspend 3")
        for i in range(3): wait(lambda: chip.news()[0] == 4 + i, 20); line("gpio1", 9, 0); wait(lambda: f"trial {i + 1} of 3" in log(), 10); line("gpio1", 9, 1)
        check("a trial: three times until the clock chip's alarm", (re.findall("trial .*", log()[length:]), log()[length:].count("ended by the alarm")), ([f"trial {i} of 3, {i} woke" for i in (1, 2, 3)], 3))
        check("no program or seL4 started again or failed", (log().count("gui: ready"), log().count("Booting all finished"), re.findall("FAULT|MON\\|ERROR|panicked", log())), (1, 1, []))
    finally:
        vm.kill(); vm.wait()
    return all(good for good, _ in out), [line for _, line in out]


subprocess.run(["cargo", "build", "-q", "--release", "--bins", "--features", "emulated", "--target-dir", BIN], check=True)
subprocess.run(["cargo", "rustc", "-q", "--release", "--bin", "boot", "--target-dir", BIN + "/boot", "--features", "emulated", "--", "-Clink-arg=--defsym=BASE=0x40200000"], check=True)
FIRMWARE = firmware.options()  # like the phone's: it starts the system, and can suspend
with ThreadPoolExecutor() as pool:
    third = pool.submit(suspend)
    results = [*pool.map(run, PANELS), third.result()]
for _, lines in results: print("\n".join(lines))
sys.exit(not all(ok for ok, _ in results))
