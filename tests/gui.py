#!/usr/bin/env python3
"""Boot the system in QEMU, tap through every screen and check the pixels.
Then cut the power, start again and check that the saved files are back.
Uses only the Python standard library. Screenshots go to build/qemu/."""
import json, os, re, socket, struct, subprocess, sys, tempfile, time

os.chdir(os.path.dirname(os.path.abspath(__file__)) + "/..")
OUT = os.path.abspath("build/qemu")
W, H = 720, 1440
PARTS = ["main", "home", "partitions", "usb debugging", "lock", "passcode", "themes", "notes", "contacts and calendar", "files", "files and apps", "65500 files", "in memory", "settings", "wifi", "maps", "maps: search", "maps: trust", "camera", "phone", "power", "suspend", "no disk", "a disk with other data"]
if len(sys.argv) < 2:  # each part has its own virtual machine: run them together
    runs = [subprocess.Popen([sys.executable, __file__, part], stdout=subprocess.PIPE, text=True) for part in PARTS]
    for run in runs: print(run.communicate()[0], end="")
    sys.exit(any(run.returncode for run in runs))
part = sys.argv[1]
tmp = tempfile.mkdtemp()
serial, qmp_path, disk = tmp + "/serial.log", tmp + "/qmp", tmp + "/disk.img"
subprocess.run(["rustc", "--edition", "2021", "-O", "tools/mkexfat.rs", "-o", tmp + "/mkexfat"], check=True)
subprocess.run([tmp + "/mkexfat", disk, "32"], check=True)

def start(disk, loader="build/qemu/loader.img", locked=False, more=()):
    """Switch on, with a disk or without, wait for the GUI and unlock it."""
    global vm, qf
    for old in (serial, qmp_path):
        if os.path.exists(old): os.remove(old)
    drive = ["-drive", "if=none,id=disk,format=raw,file=" + disk, "-device", "virtio-blk-device,drive=disk"] if disk else []
    vm = subprocess.Popen(["qemu-system-aarch64", "-machine", "virt,virtualization=on",
        "-cpu", "cortex-a53", "-m", "size=2G", "-rtc", "base=2026-12-24T13:05:00", "-display", "none",
        "-device", f"loader,file={loader},addr=0x70000000,cpu-num=0",
        "-global", "virtio-mmio.force-legacy=false", "-device", "virtio-tablet-device", *drive,
        "-device", "ramfb", "-serial", "file:" + serial, "-qmp", f"unix:{qmp_path},server,nowait", *more, *([] if "-serial" in more else ["-serial", "null"])])
    end = time.time() + 40
    while not all(s in log() for s in ("gui: ready", "qemu_touch: ready", "ramfb on")):
        if time.time() > end or vm.poll() is not None: raise SystemExit("did not boot:\n" + log())
        time.sleep(0.2)
    s = socket.socket(socket.AF_UNIX); s.connect(qmp_path); qf = s.makefile("rw")
    qf.readline(); qmp("qmp_capabilities"); time.sleep(0.5)
    if not locked: swipe()

def swipe(start=1400, end=700, wait=0.7):
    send(360, start, True)
    for i in range(1, 9): send(360, start + (end - start) * i // 8)
    send(360, end, False); time.sleep(wait)

def power(hold=0):
    for down in True, False:
        qmp("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": "right"}}])
        if down: time.sleep(hold)
    time.sleep(0.6)

def cut_power():
    vm.kill(); vm.wait()

folders = {}
def files(path):
    """The files on an exFAT disk, read without using the driver."""
    d = open(path, "rb").read(); found = {}; folders.clear()
    heap, root, size = struct.unpack_from("<I", d, 88)[0] * 512, struct.unpack_from("<I", d, 96)[0], 512 << d[109]
    e = at = heap + (root - 2) * size
    while d[e]:
        more = d[e + 1] if d[e] == 0x85 else 0
        if more:
            letters = b"".join(d[e + n * 32 + 2:e + n * 32 + 32] for n in range(2, more)).decode("utf-16-le")
            name = letters[:d[e + 35]]; first, length = struct.unpack_from("<IQ", d, e + 52)
            folders[name] = d[e + more * 32 + 18]; start = heap + (first - 2) * size
            found[name] = d[start:start + length] if length else b""
        e += 32 * (more + 1)
    return {name: data for name, data in found.items() if not name.startswith("System log")}  # saved by itself, see "usb debugging"

def log():
    return open(serial, errors="replace").read() if os.path.exists(serial) else ""

def qmp(cmd, **args):
    qf.write(json.dumps({"execute": cmd, "arguments": args}) + "\n"); qf.flush()
    while True:
        r = json.loads(qf.readline())
        if "error" in r: raise RuntimeError(r)
        if "return" in r: return

def send(x=None, y=None, down=None):
    ev = []
    if x is not None:
        ev += [{"type": "abs", "data": {"axis": a, "value": (v * 32768 + n // 2) // n}}
               for a, v, n in (("x", x, W), ("y", y, H))]
    if down is not None:
        ev.append({"type": "btn", "data": {"down": down, "button": "left"}})
    qmp("input-send-event", events=ev); time.sleep(0.05)

def tap(x, y):
    send(x, y, True); send(x, y, False); time.sleep(0.4)

APPS = ["Clock", "Notes", "Phone", "Contacts", "Calendar", "Files", "Disk", "Draw", "Settings", "Maps", "Camera", "Messages"]
HOME = (360, 1390)  # on the home screen there is nothing

def app(name, back=1):
    """Go to the home screen and open an app. Some screens are `back` steps away."""
    for _ in range(back): tap(*HOME)
    i = APPS.index(name); tap(130 + i % 3 * 230, 305 + i // 3 * 310)

def write(s):
    """Type on the screen's keyboard, which has to show small letters."""
    for c in s:
        if c.isupper(): key("shift")
        key(c.lower())

def key(c, wait=0.12):
    rows = ["qwertyuiop", "asdfghjkl", "zxcvbnm"] if c.isalpha() else ["1234567890", "-/:;()&@\""]
    if c in "{}": key("123"); key("shift"); send(360 - 5 * 72 + "[]{}".index(c) * 72 + 36, 907, True); send(down=False); time.sleep(wait); return key("shift"), key("123")
    named = {"shift": (50, 2), "del": (668, 2), "123": (70, 3), ",": (180, 3), " ": (360, 3), ".": (540, 3), "\n": (648, 3)}
    x, row = named.get(c) or next((360 - len(r) * 36 + r.index(c) * 72 + 36, n) for n, r in enumerate(rows) if c in r)
    send(x, 907 + row * 105, True); send(x, 907 + row * 105, False); time.sleep(wait)

SAVE, CANCEL, DELETE, NEW = (140, 1340), (360, 1340), (580, 1340), (360, 190)
def line_across(y=1100):
    """Draw a line on the open canvas, from (100, 400) to (600, y)."""
    send(100, 400, True); send(600, y); send(600, y, False); time.sleep(0.3)

def row(n): return 360, 310 + n * 112

def shot(name):
    path = f"{tmp if name == 'tmp' else OUT}/{name}"
    qmp("screendump", filename=path + ".png", format="png")
    qmp("screendump", filename=path + ".ppm")
    d = open(path + ".ppm", "rb").read(); os.remove(path + ".ppm")
    head = f"P6\n{W} {H}\n255\n".encode()
    assert d.startswith(head), d[:20]
    d = d[len(head):]
    return lambda x, y: d[(y * W + x) * 3:(y * W + x) * 3 + 3].hex()

def check(what, got, want):
    print(("ok   " if got == want else "FAIL ") + what + ("" if got == want else f": {str(got)[:900]} != {str(want)[:900]}"))
    return got == want

ok = True
try:
    if part == "main":
        start(disk)
        p = shot("1-home");    ok &= check("home tile", p(60, 850), "1e2733")
        send(400, 850, True); time.sleep(0.3)
        p = shot("2-pressed"); ok &= check("button lights up when pressed", p(400, 850), "3a7bd5")
        send(100, 1200); send(100, 1200, False); time.sleep(0.3)
        p = shot("tmp");       ok &= check("sliding off cancels the tap", p(400, 850), "1e2733")
        app("Draw"); shot("3-drawings"); tap(*NEW)
        p = shot("tmp");       ok &= check("draw opens", p(180, 135), "e4572e")
        tap(180, 150); line_across()
        p = shot("3-draw");    ok &= check("line drawn in chosen color", p(350, 750), "e4572e")
        tap(600, 180)
        p = shot("tmp");       ok &= check("clear", p(350, 750), "000000")
        tap(*SAVE); ok &= check("an empty new drawing is not kept", files(disk), {})
        app("Settings"); tap(360, 1086); shot("5-about"); tap(*HOME)
        tap(*HOME)
        p = shot("tmp");       ok &= check("home again, without the Counter app", (p(400, 850), p(60, 1200), p(245, 1200)), ("1e2733", "1e2733", "10151c"))

        def red(p): return p(350, 750) == "e4572e"
        canvas = [(x, y) for y in range(250, 1260, 3) for x in range(0, W, 3)]
        app("Draw"); tap(*NEW); line_across(); before = shot("tmp"); tap(*SAVE)
        tap(*NEW); tap(420, 150); line_across(500); tap(*SAVE); shot("4-two-drawings")
        saved = files(disk)
        ok &= check("two drawings are in Pictures", ({n: len(d) for n, d in saved.items()}, dict(folders)), ({"Drawing": 363600, "Drawing 2": 363600}, {"Drawing": 1, "Drawing 2": 1}))
        cut_power(); start(disk); app("Draw"); tap(*row(0))
        after = shot("6-draw-restored")
        ok &= check("drawing is back after a power cut", [after(*c) for c in canvas] == [before(*c) for c in canvas], True)
        ok &= check("it is not just empty", red(after), True)
        line_across(400); tap(*CANCEL)
        ok &= check("cancel changes nothing", files(disk) == saved, True)
        tap(*row(1)); p = shot("tmp"); ok &= check("the second one is another picture", red(p), False)
        line_across(1100); tap(*DELETE); p = shot("7-drawing-sure")
        ok &= check("the question keeps what was just drawn", p(350, 750), "f2f5f8")
        line_across(600); tap(*DELETE); ok &= check("drawing takes the question back", "Drawing 2" in files(disk), True)
        tap(*SAVE); f = files(disk)
        ok &= check("a drawing goes on under its name", (f.keys() == saved.keys(), f["Drawing"] == saved["Drawing"], f["Drawing 2"] == saved["Drawing 2"]), (True, True, False))
        tap(*row(1)); tap(*DELETE); tap(*DELETE); ok &= check("delete in Draw", files(disk) == {"Drawing": saved["Drawing"]}, True)

        app("Disk"); shot("32-disk-buttons"); tap(190, 1220); shot("48-filesystem"); tap(*HOME)
        tap(520, 1220); p = shot("49-no-partitions"); ok &= check("a disk that is not divided has nothing to change", p(360, 520), "10151c")
        tap(*HOME); cut_power(); ok &= check("no faults", "FAULT" in log().upper(), False)
    elif part == "partitions":
        # A chip as large as the phone's, as tools/sdimage.py makes it. The tests in parts.rs try the difficult cases.
        chip, MB = tmp + "/chip", 2048
        subprocess.run([sys.executable, "tools/sdimage.py", chip, "build/qemu/loader.img", "boot.cmd"], check=True)
        os.truncate(chip, 29820 << 20)
        def sectors(at, count): f = open(chip, "rb"); f.seek(at * 512); return f.read(count * 512)
        def table(): return [struct.unpack_from("<II", sectors(0, 1), 446 + 16 * i + 8) for i in range(1, 4)]
        def named(first):
            """What is in a filesystem that is somewhere on the chip. All our files are near its start."""
            open(tmp + "/part", "wb").write(sectors(first, 40 * MB)); return files(tmp + "/part")
        def line(n): return 360, 520 + n * 112
        def button(n): return 360, 480 + n * 140
        def said(): p = shot("tmp"); return any(p(x, y) == "f3c13a" for x in range(40, 500) for y in range(94, 120))
        SMALLEST, LARGEST, MORE, DO = (190, 695), (520, 695), (520, 545), (360, 865)
        start(chip); system = sectors(1, 65 * MB - 1)
        app("Draw"); tap(*NEW); line_across(); tap(*SAVE); app("Notes"); tap(*NEW); key("h"); write("allo"); tap(*SAVE)
        kept = named(65 * MB); ok &= check("partitions: there are files", {n: len(d) for n, d in kept.items()}, {"Drawing": 363600, "Hallo": 5})
        app("Disk"); tap(520, 1220); shot("49-partitions"); tap(*line(0)); shot("50-partition"); tap(*button(0)); tap(*LARGEST); shot("51-size"); before = table(); tap(*DO)
        ok &= check("partitions: it asks first", table(), before)
        tap(*DO); time.sleep(1); ok &= check("partitions: files get all of the chip", (table(), said()), ([(65 * MB, 29755 * MB), (0, 0), (0, 0)], True))
        ok &= check("partitions: and they are the same files", named(65 * MB) == kept, True)
        tap(*line(0)); tap(*button(0)); tap(*SMALLEST); tap(*MORE); tap(*DO); tap(*DO); time.sleep(1)
        ok &= check("partitions: smaller again", (table(), named(65 * MB) == kept), ([(65 * MB, 1088 * MB), (0, 0), (0, 0)], True))
        tap(*line(1)); tap(*SMALLEST); tap(*DO); time.sleep(1); ok &= check("partitions: a new one", table(), [(65 * MB, 1088 * MB), (1153 * MB, 64 * MB), (0, 0)])
        tap(*line(1)); shot("52-spare"); tap(*button(3)); tap(*button(3)); time.sleep(1); ok &= check("partitions: a copy", named(1153 * MB) == kept, True)
        tap(*line(0)); tap(*button(1)); ok &= check("partitions: erasing asks first", named(65 * MB) == kept, True)
        tap(*button(1)); time.sleep(1); ok &= check("partitions: all erased", (named(65 * MB), said()), ({}, True))
        tap(*line(1)); tap(*button(2)); tap(*button(2)); time.sleep(1); ok &= check("partitions: the copy is used", table()[:2], [(1153 * MB, 64 * MB), (65 * MB, 1088 * MB)])
        cut_power(); start(chip); app("Notes"); tap(*NEW); key("b"); tap(*SAVE); now = named(1153 * MB); ok &= check("partitions: also after a restart", ({n: len(d) for n, d in now.items()}, now["Hallo"] == kept["Hallo"]), ({"Drawing": 363600, "Hallo": 5, "B": 1}, True))
        app("Disk"); tap(520, 1220); tap(*line(1)); tap(*button(4)); tap(*button(4)); time.sleep(1); shot("53-one-left"); ok &= check("partitions: deleted", table(), [(1153 * MB, 64 * MB), (0, 0), (0, 0)])
        ok &= check("partitions: the system was never touched", sectors(1, 65 * MB - 1) == system, True)
        ok &= check("partitions: no faults", "FAULT" in log().upper(), False)
    elif part == "usb debugging":
        usb = tmp + "/usb"
        line = ["-device", "virtio-serial-device,bus=virtio-mmio-bus.20", "-chardev", f"socket,id=usb,path={usb},server=on,wait=off", "-device", "virtconsole,chardev=usb"]
        def phone(*words):
            """The same program that controls the real phone."""
            done = subprocess.run([sys.executable, "tools/phone.py", "--port", usb, *words], capture_output=True, text=True, timeout=60)
            return done.stdout + done.stderr
        start(disk, locked=True, more=line)
        ok &= check("usb debugging: what the phone shows", "locked true" in phone("state"), True)
        ok &= check("usb debugging: no such log yet", phone("log", "before"), "There is no such log on the phone.\n")
        said = phone("unlock", ",", "tap", "Notes", ",", "tap", "+ New", ",", "type", "Hello 1", ",", "tap", "Save"); ok &= check("usb debugging: a note is written", (said, files(disk)), ("", {"Hello 1": b"Hello 1"}))
        said = phone("state"); ok &= check("usb debugging: names of the user's files are not told", ("+ New" in said, "Hello" in said), (True, False))
        said = phone("tap", "Nothing"); ok &= check("usb debugging: a button that is not there", said, "There is no button Nothing. See: phone.py state\n")
        # Its picture has to be the one that the display has.
        now = shot("tmp"); phone("screen", tmp + "/a.png"); import zlib
        data = open(tmp + "/a.png", "rb").read(); at, packed = 8, b""
        while at < len(data): n, = struct.unpack_from(">I", data, at); packed += data[at + 8:at + 8 + n] if data[at + 4:at + 8] == b"IDAT" else b""; at += n + 12
        rows = zlib.decompress(packed); spots = [(x, y) for y in range(60, H, 7) for x in range(0, W, 5)]
        ok &= check("usb debugging: the picture is right", all(rows[y * (W * 3 + 1) + 1 + x * 3:][:3].hex() == now(x, y) for x, y in spots), True)
        lines = [l for l in phone("log").splitlines() if l]
        ok &= check("usb debugging: every line of the log has a time and is in the kernel's too", (len(lines) >= 3, [l for l in lines if l[0] != "[" or l not in log()]), (True, []))
        work = phone("work", "2"); ok &= check("usb debugging: work of each program", (work.startswith("In 2."), {"gui", "storage", "maps", "usb"} <= set(work.split())), (True, True))
        ok &= check("usb debugging: only registers that a program has", phone("peek", "gui", "0x30200000").startswith("gui has only"), True)
        # Rubbish on the line does no harm.
        s = socket.socket(socket.AF_UNIX); s.connect(usb); s.sendall(b"\0\xff\n1\n2 ask\n3 ask nobody x\n4 ask storage log 0 99999999999\n5 down 99999 -4\n6 up 1e3 x\n" + b"7 screen " * 400 + b"\n8 ask gui type \xe4\n"); time.sleep(1); s.close()
        ok &= check("usb debugging: rubbish does no harm", "locked false" in phone("state"), True)
        phone("button"); time.sleep(1); ok &= check("usb debugging: asleep", "asleep true" in phone("state"), True)
        saved = phone("log", "saved"); ok &= check("usb debugging: the log is saved before sleep", ("storage: ready" in saved, "gui: asleep" in saved), (True, True))
        # Real suspend: this firmware has none, so the phone has to go on with its normal sleep, and not try again.
        said = phone("suspend"); end = time.time() + 50
        while "does not suspend" not in log() and time.time() < end: time.sleep(0.2)
        time.sleep(1); tail = [l.split("] ")[-1] for l in log().splitlines() if "suspend" in l]
        ok &= check("usb debugging: a refused suspend", (said[:18], [re.sub(r"Some\(\d+\)", "TIME", l) for l in tail], "asleep true" in phone("state")),
            ("Take the cable out", ["gui: suspends at TIME, battery 85 %, 3825 mAh", "gui: the firmware does not suspend: -1"], True))
        phone("button"); phone("button"); time.sleep(34); ok &= check("usb debugging: it is not tried again", log().count("gui: suspends"), 1)
        phone("unlock"); count = log().count("gui: ready"); phone("restart"); end = time.time() + 30
        while log().count("gui: ready") <= count and time.time() < end: time.sleep(0.2)
        time.sleep(1); ok &= check("usb debugging: restarted", log().count("gui: ready"), count + 1)
        ok &= check("usb debugging: only this start is in memory", phone("log").count("gui: ready"), 1)
        phone("button"); time.sleep(1); before = phone("log", "before"); ok &= check("usb debugging: what was before the restart is still known", ("gui: asleep" in before, "gui: restarting" in before, before != phone("log", "saved")), (True, True, True))
        ok &= check("usb debugging: no faults", "FAULT" in log().upper(), False)
    elif part == "lock":
        start(disk, locked=True); time.sleep(1.5); home = [(60, 270), (60, 850), (400, 600)]
        lock = shot("60-lock"); ok &= check("starts locked", [lock(*c) for c in home], ["10151c"] * 3)
        tap(190, 270); tap(360, 1340); p = shot("tmp"); every = [(x, y) for y in range(0, H, 7) for x in range(0, W, 5)]
        ok &= check("taps do nothing", all(p(*c) == lock(*c) for c in every if c[1] < 1380), True)
        swipe(700, 100); p = shot("tmp"); ok &= check("it has to start in the lower half", all(p(*c) == lock(*c) for c in every if c[1] < 1380), True)
        send(360, 1400, True); time.sleep(0.1); held = shot("tmp"); send(360, 1100); time.sleep(0.2); p = shot("61-pushed-up")
        ok &= check("the lock screen follows the finger", any(all(p(x, y) == held(x, y + up) for x, y in every if y < H - 301) for up in (299, 300, 301)), True)
        ok &= check("the handle lights up", held(360, 1396), "3a7bd5")
        ok &= check("and the home screen is behind it", (p(60, 1200), p(245, 1200)), ("1e2733", "10151c"))
        time.sleep(0.4); send(360, 1100, False); time.sleep(0.8); p = shot("tmp")
        ok &= check("not far enough: it falls back", all(p(*c) == lock(*c) for c in every), True)
        swipe(); p = shot("62-unlocked"); ok &= check("far enough: it opens", [p(*c) for c in home], ["1e2733"] * 3)
        app("Settings"); power(); power(); send(360, 1400, True); send(360, 1250); send(360, 1250, False); time.sleep(0.7); p = shot("tmp"); ok &= check("so does a short but fast one, to the same screen", (p(42, 190), p(42, 1210), p(20, 1210)), ("1e2733", "1e2733", "10151c"))
        tap(*HOME); app("Notes"); tap(*NEW); key("h"); write("al"); tap(*DELETE)
        def brightness(): return [int(l.split()[-1]) for l in log().splitlines() if "brightness" in l]
        power(); p = shot("tmp"); ok &= check("the power button switches the light off", (brightness()[-1], any(p(*c) != "000000" for c in every)), (0, False))
        tap(*SAVE); swipe(); time.sleep(1.2); p = shot("tmp"); ok &= check("asleep, touches and the clock do nothing", (files(disk), any(p(*c) != "000000" for c in every)), ({}, False))
        power(); p = shot("63-awake"); ok &= check("it wakes up locked, as bright as before", (brightness()[-1], p(*home[0]), p(360, 1396)), (128, "10151c", "f2f5f8"))
        tap(*SAVE); ok &= check("the app behind takes no taps", files(disk), {})
        swipe(); shot("64-note-again"); write("lo"); tap(*SAVE); ok &= check("the open note goes on", files(disk), {"Hallo": b"Hallo"})
        app("Draw"); tap(*NEW); line_across(); before = shot("tmp"); power(); power(); swipe(); after = shot("tmp")
        ok &= check("a drawing that is not saved is still there", (all(before(*c) == after(*c) for c in every if 250 <= c[1] < 1260), after(350, 750)), (True, "f2f5f8"))
        tap(*SAVE); ok &= check("and can be saved", len(files(disk)["Drawing"]), 363600)
        send(400, 850, True); power(); send(400, 850, False); power(); swipe(); p = shot("tmp"); ok &= check("sleeping while a button is held", p(400, 1000), "10151c")
        ok &= check("lock: no faults", "FAULT" in log().upper(), False)
    elif part == "passcode":
        def line(n): return 360, 190 + n * 112
        def enter(code):
            for c in code: i = "123456789 0".index(c); tap(140 + i % 3 * 220, 525 + i // 3 * 190)
            time.sleep(0.6)
        def passcode(): return files(disk).get("Settings", bytes(18))[13:18]
        def is_pad(p): return p(60, 460) == "1e2733" and p(60, 1160) == "10151c" and p(500, 1160) == "1e2733"
        start(disk); app("Settings"); tap(*line(7)); shot("65-passcode-off"); tap(360, 205); shot("66-new-passcode")
        tap(*HOME); shot("tmp"); tap(360, 205); enter("1234"); enter("1235"); p = shot("67-not-the-same")
        ok &= check("a slip is noticed", (any(p(x, y) == "f3c13a" for x in range(40, 500) for y in range(98, 120)), passcode()), (True, bytes(5)))
        enter("1234"); enter("1234"); shot("68-passcode-on"); ok &= check("the passcode is on", passcode(), b"\x011234")
        power(); power(); swipe(); p = shot("69-passcode"); ok &= check("it is asked for", is_pad(p), True)
        tap(360, 1340); tap(190, 1340); ok &= check("there is no way around", is_pad(shot("tmp")), True)
        enter("12"); shot("70-two-digits"); tap(580, 1095); enter("234"); ok &= check("the right one opens, after a correction", shot("71-open")(60, 160), "1e2733")
        cut_power(); start(disk); ok &= check("asked for after a power cut", is_pad(shot("tmp")), True)
        power(); power(); swipe()
        for i in range(5): enter("999" + str(i))
        p = shot("72-wait"); at = time.time(); enter("1234"); ok &= check("after five wrong ones even the right one has to wait", is_pad(shot("tmp")), True)
        power(); power(); swipe(); enter("1234"); ok &= check("sleeping does not shorten that", is_pad(shot("tmp")), True)
        time.sleep(max(0, at + 32 - time.time())); enter("1234"); p = shot("73-home"); ok &= check("then it opens", (p(60, 270), p(245, 1200)), ("1e2733", "10151c"))
        app("Settings"); tap(*line(7)); tap(360, 355); enter("0000"); ok &= check("turning it off needs it", passcode(), b"\x011234"); tap(*HOME)
        tap(360, 205); enter("1234"); enter("7"); power(); power(); swipe(); enter("1234"); shot("74-half-changed")
        ok &= check("half a new passcode is none", passcode(), b"\x011234")
        tap(360, 205); enter("1234"); enter("0907"); enter("0907"); ok &= check("changed", passcode(), b"\x010907")
        tap(360, 355); enter("0907"); ok &= check("turned off", passcode(), bytes(5))
        power(); power(); swipe(); p = shot("tmp"); ok &= check("and no longer asked for", p(42, 205), "1e2733")
        ok &= check("the log does not have it", any(c in log() for c in ("1234", "0907")), False)
        ok &= check("passcode: no faults", "FAULT" in log().upper(), False)
    elif part == "home":
        def label(p, i): return [p(20 + i % 3 * 230 + x, 160 + i // 3 * 310 + y) for y in range(110, 180, 3) for x in range(6, 214, 3)]
        def middle(i): return 130 + i % 3 * 230, 305 + i // 3 * 310
        def order(): return [APPS[n - 1] for n in files(disk)["Settings"][-len(APPS):]]
        def drag(a, b, drop=True, hold=0.9):
            (x, y), (x2, y2) = middle(a), middle(b)
            send(x, y, True); time.sleep(hold)
            for i in range(1, 11): send(x + (x2 - x) * i // 10, y + (y2 - y) * i // 10); time.sleep(0.03)
            if drop: send(x2, y2, False); time.sleep(0.5)
        start(disk); first = shot("tmp"); names = [label(first, i) for i in range(12)]
        def shown(p): return [APPS[names.index(label(p, i))] if label(p, i) in names else None for i in range(12)]
        ok &= check("home: the usual order", shown(first), APPS)
        drag(7, 0, hold=0); ok &= check("home: a finger that does not wait moves nothing", (shown(shot("tmp")), files(disk)), (APPS, {}))
        send(*middle(4), True); time.sleep(1); send(440, 560); time.sleep(0.2); p = shot("home-lifted")
        ok &= check("home: the tile is under the finger, and its place is empty", (p(395, 420), p(255, 475), p(300, 730)), ("3a7bd5", "10151c", "10151c"))
        send(440, 560, False); time.sleep(0.5)
        ok &= check("home: let go at the same place, nothing opens or changes", (shown(shot("tmp")), files(disk)), (APPS, {}))
        drag(7, 0); new = ["Draw"] + [a for a in APPS if a != "Draw"]
        p = shot("home-moved"); ok &= check("home: the others make room", (shown(p), order()), (new, new))
        tap(*middle(0)); q = shot("tmp"); ok &= check("home: it opens the app that is shown", (q(60, 150), q(60, 850)), ("1e2733", "10151c")); tap(*HOME)
        drag(0, 11); new = new[1:] + new[:1]; ok &= check("home: from the first to the last", (shown(shot("tmp")), order()), (new, new))
        cut_power(); start(disk); ok &= check("home: the order stays after a power cut", shown(shot("tmp")), new)
        drag(3, 5, drop=False); power(1.3); shot("home-menu"); send(*middle(5), False); time.sleep(0.3)
        moved = new[:3] + new[4:6] + new[3:4] + new[6:]; ok &= check("home: the power menu puts the tile down", order(), moved)
        power(); power(); swipe(); ok &= check("home: and it stays there", shown(shot("tmp")), moved)
        ok &= check("home: no faults", "FAULT" in log().upper(), False)
    elif part == "themes":
        def line(n): return 360, 190 + n * 112
        THEMES = [("10151c", "1e2733"), ("f4f5f7", "dde2e8"), ("0e1a14", "1b2e24"), ("1e1320", "36233a"), ("000000", "241c0e")]
        start(disk); app("Settings"); tap(*line(6))
        for i in (1, 2, 3, 4, 0, 1):
            tap(500, 270 + i * 140 - 60 - 10); p = shot(f"8{i}-theme")
            ok &= check(f"theme {i}", (p(10, 1000), p(42, 1300), files(disk).get("Settings")), (*THEMES[i], None))
        ok &= check("each is shown in its own colors", [p(300, 150 + i * 140) for i in range(5)], [t[1] for t in THEMES])
        tap(*HOME); shot("85-settings-day"); ok &= check("the choice is kept", files(disk)["Settings"][12], 1)
        app("Notes"); tap(*NEW); key("a"); shot("86-note-day"); tap(*SAVE); app("Calendar"); shot("87-calendar-day"); app("Draw"); tap(*NEW); line_across(); p = shot("88-draw-day"); tap(*SAVE)
        cut_power(); start(disk, locked=True); q = shot("89-lock-day"); ok &= check("also on the lock screen after a power cut", q(10, 1000), "f4f5f7"); swipe()
        app("Draw"); tap(*row(0)); q = shot("tmp"); ok &= check("drawings do not change", (p(350, 750), q(350, 750), q(10, 1200)), ("f2f5f8", "f2f5f8", "000000"))
        app("Disk", 2); shot("90-disk-day"); ok &= check("themes: no faults", "FAULT" in log().upper(), False)
    elif part == "notes":
        start(disk)
        app("Clock"); p = shot("8-clock"); time.sleep(1.5); q = shot("tmp")
        area = [(x, y) for y in range(600, 680, 2) for x in range(200, 520, 2)]
        ok &= check("clock runs", [p(*c) for c in area] != [q(*c) for c in area], True)

        app("Notes"); tap(*NEW)
        key("h"); write("ello Librem."); key("\n"); key("s"); write("econd line")
        key("x"); key("del"); shot("9-note"); tap(*SAVE)
        for i in range(9): tap(*NEW); key("abcdefghi"[i]); tap(*SAVE)
        p = shot("10-notes"); ok &= check("ten notes need a second page", p(380, 1300), "1e2733")
        tap(520, 1340); tap(*row(0)); write(" changed"); tap(*SAVE)      # the tenth, "I"
        tap(*row(0)); tap(*DELETE)                                       # the first, "A": asks first
        shot("11-sure"); write("z"); tap(*DELETE); tap(*CANCEL)          # typing takes the question back
        tap(*row(0)); tap(*DELETE); tap(*DELETE)
        tap(*NEW); key("q"); tap(*CANCEL); tap(*NEW); tap(*SAVE)         # neither may leave a note
        tap(*NEW); key("b"); write(" or"); key("123"); key("/"); key("123"); write("not"); tap(*SAVE)                # a slash is not allowed in names
        tap(*NEW); key("b"); key("\n"); write("again"); tap(*SAVE)       # a name that is taken
        tap(*NEW); key("c"); write("ontacts"); tap(*SAVE)                # a name that belongs to an app
        notes = {"Hello Librem.": b"Hello Librem.\nSecond line", **{c: c.encode() for c in "BCDEFGH"}, "I": b"I changed",
                 "B or-not": b"B or/not", "B 2": b"B\nAgain", "Contacts 2": b"Contacts"}
        ok &= check("notes are files on the disk", files(disk), notes)
        ok &= check("in Documents", set(folders.values()), {0})
        cut_power()
        start(disk); app("Notes"); shot("22-notes-after-power-cut")
        tap(*row(0)); write("x"); tap(*SAVE); cut_power()
        ok &= check("a note goes on after a power cut", files(disk), {**notes, "B": b"Bx"})
        ok &= check("notes: no faults", "FAULT" in log().upper(), False)
    elif part == "files":
        def line(n): return 360, 190 + n * 112                          # rows of a list without "+ New"
        OPEN, MOVE, RENAME, REMOVE = (360, 575), (190, 745), (530, 745), (360, 905)
        start(disk)
        app("Notes"); tap(*NEW); key("m"); write("ilk and tea"); tap(*SAVE)
        app("Draw"); tap(*NEW); line_across(); tap(*SAVE)
        app("Contacts"); tap(*NEW); key("a"); key("\n"); key("1"); tap(*SAVE)
        app("Files"); shot("23-files")
        ok &= check("each app has its folder", (files(disk).keys(), dict(folders)),
                    ({"Milk and tea", "Drawing", "Contacts"}, {"Milk and tea": 0, "Drawing": 1, "Contacts": 2}))
        tap(*line(0)); shot("24-applications"); tap(*line(8)); p = shot("tmp")
        ok &= check("Settings opens from the Applications folder", (p(42, 1086), p(42, 1210), p(20, 1210)), ("1e2733", "1e2733", "10151c"))
        app("Files"); tap(*line(1)); shot("25-documents"); tap(*line(0)); shot("26-file")
        tap(*OPEN); write(" x"); tap(*SAVE)
        ok &= check("opened from Files and changed", files(disk)["Milk and tea"], b"Milk and tea x")
        tap(*line(0)); tap(*MOVE); shot("27-move"); tap(*line(2)); shot("28-moved")
        ok &= check("moved to Archive", (files(disk)["Milk and tea"], folders["Milk and tea"]), (b"Milk and tea x", 3))
        tap(*RENAME)
        for _ in range(12): key("del")
        write("contacts"); tap(*SAVE); shot("29-name-taken")             # small letters: the same name
        ok &= check("a name cannot be taken twice", (set(files(disk)), files(disk)["Contacts"]), ({"Milk and tea", "Drawing", "Contacts"}, b"A\n1\0"))
        for _ in range(8): key("del")
        long = "a file with a very long name that is sixty four letters long yes"
        assert len(long) == 64
        write(long + "no"); shot("29-long-name"); tap(*SAVE); shot("29-long-name-file")
        ok &= check("a name can have 64 letters, and no more", files(disk).get(long), b"Milk and tea x")
        tap(*HOME); shot("29-long-name-list"); tap(*line(0)); tap(*OPEN); shot("29-long-name-open"); tap(*CANCEL); tap(*line(0)); tap(*RENAME)
        send(668, 1117, True); time.sleep(1); send(668, 1117, False); time.sleep(0.2)
        write("tea"); key("\n"); shot("30-renamed")             # enter saves too
        f = files(disk); ok &= check("renamed", (f.get("tea"), long in f, folders["tea"]), (b"Milk and tea x", False, 3))
        app("Notes", 3); p = shot("tmp"); ok &= check("no longer in Notes, it is in Archive", p(60, 270), "10151c")
        app("Disk"); shot("32-disk"); cut_power()
        ok &= check("files: no faults", "FAULT" in log().upper(), False)
    elif part == "settings":
        def line(n): return 360, 190 + n * 112
        def saved(): return struct.unpack("<??q?B6x", files(disk).get("Settings", bytes(18))[:18])
        start(disk); app("Settings"); shot("37-settings"); tap(*line(0)); shot("38-wifi-off")
        ok &= check("Wi-Fi starts switched off", saved()[0], False)
        def bars(p, row): return sum(p(621 + bar * 15, 451 + row * 86) == "f2f5f8" for bar in range(4))
        send(200, 205, True); send(200, 205, False); time.sleep(0.25); shot("39-wifi-searching"); time.sleep(1.3)
        p = shot("40-wifi-networks"); ok &= check("networks are shown without a tap, strongest first", [bars(p, i) for i in range(4)], [4, 3, 2, 1])
        ok &= check("networks that are open or not possible say so", [any(p(x, 425 + i * 86 + dy) != "1e2733" for x in range(540, 610) for dy in range(20)) for i in range(3)], [False, True, True])
        tap(540, 335); time.sleep(0.8); p = shot("40-wifi-again")
        ok &= check("a new search finds the new network", [bars(p, i) for i in range(5)], [4, 4, 3, 2, 1])
        tap(*HOME); tap(*line(2)); p = shot("41-time")
        for y in (762, 904, 1046, 1046): tap(600, y)                      # a day, an hour and two minutes later
        tap(600, 620); tap(420, 620); tap(420, 1046); tap(360, 205); shot("42-time-changed"); app("Clock", 2); shot("43-clock-pm")
        ok &= check("settings are in Config on the disk", (saved(), folders["Settings"]), ((True, True, 86400 + 3600 + 60, False, 128), 4))
        app("Calendar"); p = shot("tmp"); ok &= check("the calendar follows the changed date", p(420, 790), "1f6b50")
        cut_power(); start(disk); tap(*HOME); shot("44-home-pm"); app("Settings"); tap(*line(0)); time.sleep(1.2)
        p = shot("tmp"); ok &= check("Wi-Fi is on again after a power cut", bars(p, 0) > 0, True)
        app("Files", 2); tap(*line(5)); tap(*line(0)); tap(360, 905); tap(360, 905)
        app("Settings", 2); tap(*line(0)); p = shot("tmp")
        ok &= check("deleting the file brings the defaults back", (saved(), bars(p, 0) > 0), ((False, False, 0, False, 0), False))
        tap(*HOME); tap(*line(4)); shot("45-usb-off"); tap(360, 205); shot("46-usb-on"); tap(*HOME); shot("47-settings-usb")
        ok &= check("USB debugging starts switched off, and is kept", saved()[3], True)
        def brightness(): return [int(l.split()[-1]) for l in log().splitlines() if "brightness" in l]
        ok &= check("the screen starts at half brightness", brightness()[-1], 128)
        tap(*line(5)); shot("53-brightness"); before = len(brightness())
        send(360, 450, True)
        for x in range(360, 60, -30): send(x, 700)                       # the finger may leave the slider
        send(0, 700); p = shot("54-darkest"); seen = brightness()[before + 1:]
        ok &= check("sliding makes it darker step by step, but never dark", (seen[-1], seen == sorted(seen, reverse=True), len(seen) > 8, p(62, 450)), (8, True, True, "f2f5f8"))
        send(719, 700); send(719, 700, False); shot("55-brightest"); send(300, 700)
        ok &= check("up to full brightness, and only while touched", brightness()[-1], 255)
        send(210, 450, True); send(210, 450, False); time.sleep(0.2); wanted = brightness()[-1]; tap(*HOME); shot("56-settings-brightness")
        ok &= check("a tap sets it, and it is kept", (60 < wanted < 80, saved()[4]), (True, wanted))
        cut_power(); start(disk); ok &= check("brightness is back after a power cut", brightness(), [wanted])
        ok &= check("settings: no faults", "FAULT" in log().upper(), False)
    elif part == "wifi":
        def line(n): return 360, 190 + n * 112
        def net(n): return 300, 435 + n * 86
        def warns(p): return any(p(x, y) == "f3c13a" for x in range(40, 700) for y in range(94, 120))
        def saved(): d = files(disk).get("Settings", bytes(118)); return d[21], d[22:54].rstrip(b"\0"), any(d[54:118])
        def zone(): d = files(disk)["Settings"]; return struct.unpack("<q", d[2:10])[0], d[20] - 100
        def symbol(p): return p(520, 8) == "f2f5f8"
        NAME = b"Test network"
        start(disk); app("Settings"); tap(*line(0)); tap(200, 205); time.sleep(1.5)
        tap(*net(1)); p = shot("100-not-possible"); ok &= check("a network without WPA2 is refused", (warns(p), saved()[0]), (True, 0))
        tap(*net(0)); shot("101-password"); write("wrong"); tap(*SAVE); p = shot("102-too-short")
        ok &= check("a password has at least 8 letters", (warns(p), saved()[0]), (True, 0))
        write("horse"); tap(*SAVE); time.sleep(1); p = shot("103-failed"); ok &= check("a wrong password: no connection", symbol(p), False)
        tap(*net(0)); shot("104-wrong-password"); tap(360, 1210); ok &= check("forgotten", saved(), (0, b"", False))
        tap(*net(0)); write("password"); shot("105-typed"); tap(*SAVE); time.sleep(1); p = shot("106-joined")
        ok &= check("joined, and the bar shows it", symbol(p), True)
        # Another address (MAC) joins again. Meanwhile the list must stay as it is, and nothing may flash.
        def options(): return d[118:122], d[122], d[123:139]
        tap(530, 205); shot("120-wifi-options"); d = files(disk)["Settings"]; mark = options()[2]
        ok &= check("addresses are made up from a kept random number", (options()[:2], mark != bytes(16)), ((bytes(4), 0), True))
        tap(200, 420); time.sleep(0.5)
        for x, y in (360, 930), HOME: send(x, y, True); send(x, y, False)
        seen = [shot("tmp")]; end = time.time() + 8
        while not symbol(seen[-1]) and time.time() < end: seen.append(shot("tmp"))
        rows = [(x, y) for y in range(400, 780, 3) for x in range(42, 500, 3)]; first = [seen[0](*at) for at in rows]
        ok &= check("the list stays while it joins again", all([p(*at) for at in rows] == first for p in seen), True)
        ok &= check("and it did join again", ({symbol(p) for p in seen} == {False, True}, symbol(seen[-1])), (True, True))
        tap(*net(0)); time.sleep(1.2); shot("121-network-details"); tap(*HOME); tap(530, 205); tap(360, 540); write("1.2.3"); tap(*SAVE); p = shot("122-dns-wrong"); ok &= check("a wrong DNS server is not taken", warns(p), True)
        write(".40"); tap(*SAVE); shot("123-dns-own"); d = files(disk)["Settings"]; ok &= check("DNS server and kind of address are kept", options(), (bytes([1, 2, 3, 40]), 1, mark))
        tap(200, 300); tap(360, 810); tap(*HOME); time.sleep(1); d = files(disk)["Settings"]; ok &= check("and back", (options(), symbol(shot("tmp"))), ((bytes(4), 0, mark), True))
        tap(*net(0)); shot("107-network"); tap(*HOME); tap(*HOME); tap(*line(2)); shot("108-time")
        ok &= check("the time comes from the internet", (abs(zone()[0]) <= 2, zone()[1]), (True, 0))
        tap(600, 1188); tap(600, 1188); tap(420, 904); shot("109-zone"); tap(*HOME)
        ok &= check("the time zone moves with the hours and by quarters", zone()[1], -2)
        ok &= check("the network is saved, but not the password", (saved(), b"password" in open(disk, "rb").read(), "password" in log()), ((1, NAME, True), False, False))
        adjust = zone()[0]; cut_power(); start(disk, locked=True); end = time.time() + 15
        while not symbol(shot("tmp")) and time.time() < end: time.sleep(0.3)
        p = shot("110-lock-joined"); ok &= check("joined again after a power cut, without unlocking", symbol(p), True)
        ok &= check("and the time zone stays", (zone()[1], abs(zone()[0] - adjust) < 60), (-2, True))
        swipe(); app("Settings"); tap(*line(0)); tap(540, 335); time.sleep(1); p = shot("111-search-joined"); ok &= check("a search does not end the connection", symbol(p), True)
        tap(200, 205); time.sleep(0.5); ok &= check("Wi-Fi off", symbol(shot("tmp")), False)
        tap(200, 205); time.sleep(1.5); ok &= check("and on: joined again", symbol(shot("tmp")), True)
        tap(*net(0)); time.sleep(0.3); shot("tmp"); tap(360, 1210); time.sleep(0.8); ok &= check("forget ends it", (symbol(shot("tmp")), saved()), (False, (0, b"", False)))
        tap(*net(2)); time.sleep(1); p = shot("112-open"); ok &= check("an open network needs no password", (symbol(p), saved()), (True, (2, b"Cafe", False)))
        # WPA3: the last one in the list after a second search. Its password itself must be kept.
        tap(*net(2)); tap(360, 1210); time.sleep(0.8); tap(540, 335); time.sleep(1); shot("113-wpa3-listed"); tap(*net(4)); write("passwort"); tap(*SAVE); time.sleep(1); p = shot("114-wpa3-failed")
        ok &= check("WPA3 with a wrong password: no connection", symbol(p), False)
        tap(*net(4)); tap(360, 1210); time.sleep(0.8); tap(*net(4)); write("password"); tap(*SAVE); time.sleep(1); shot("115-wpa3-joined"); tap(*net(4)); p = shot("116-wpa3-network")
        ok &= check("joined with WPA3", (symbol(p), saved()), (True, (3, b"Safe one", True)))
        tap(*HOME); tap(*HOME); cut_power(); start(disk); time.sleep(2); ok &= check("joined with WPA3 again after a power cut", symbol(shot("tmp")), True)
        app("Settings"); tap(*line(0)); tap(540, 335); time.sleep(1); tap(*net(4)); shot("117-before-forget"); tap(360, 1210); time.sleep(0.8); tap(*HOME); tap(*HOME); time.sleep(0.5)
        ok &= check("forgotten: the password is gone from the disk", (saved(), b"password" in open(disk, "rb").read()), ((0, b"", False), False))
        # A network with WPA2 and WPA3 is joined with WPA3, so its password itself is saved.
        app("Settings"); tap(*line(0)); tap(540, 335); time.sleep(1); shot("118-both-listed"); tap(*net(5)); write("password"); tap(*SAVE); time.sleep(1); shot("119-both-joined")
        ok &= check("a network with WPA2 and WPA3 is joined with WPA3", (symbol(shot("tmp")), saved()), (True, (3, b"Both kinds", True)))
        ok &= check("the password is not in the log", "password" in log() or "passwort" in log(), False)
        ok &= check("wifi: no faults", "FAULT" in log().upper(), False)
    elif part.startswith("maps"):
        import https
        WATER, LAND = "a6cfe6", "f4f1ea"
        def line(n): return 360, 190 + n * 112
        def warns(p): return any(p(x, y) == "f3c13a" for x in range(40, 700) for y in range(94, 120))
        def coast(p, y=700): return next((x for x in range(W - 2) if {p(x, y), p(x + 2, y)} == {WATER, LAND}), None)
        def saved(): return files(disk).get("Maps", b"").decode().split("\n")
        def wait(done, most=8):
            end = time.time() + most
            while not done() and time.time() < end: time.sleep(0.2)
        folder = tmp + "/https"; os.makedirs(folder)
        real, ours = https.certificates(folder)
        image = open("build/qemu/loader.img", "rb").read(); assert image.count(real) == 1
        open(tmp + "/loader.img", "wb").write(image.replace(real, ours))
        places = [{"lat": "0", "lon": "90", "display_name": "Test place, 5, Rue de l'\u00c9cole", "boundingbox": ["-5", "5", "80", "100"]}, {"lat": "1", "lon": "2", "display_name": "Second"}]
        server, port = https.serve(folder, "rue%205", places); net = ["-netdev", "user,id=net", "-device", "virtio-net-device,netdev=net"]
        try:
            start(disk, "build/qemu/loader.img" if part == "maps: trust" else tmp + "/loader.img", more=net); app("Maps"); time.sleep(0.5); p = shot("120-maps-no-wifi" if part == "maps" else "tmp")
            ok &= check("without Wi-Fi the map says so", (warns(p), p(360, 700)), (True, "dedbd5"))
            tap(105, 1340); app("Settings", 0); tap(*line(9)); p = shot("121-map-servers" if part == "maps" else "tmp"); tap(300, 210)
            for _ in range(24): key("del", 0.02)
            key("123")
            for c in f"{https.HOST}:{port}": key(c)
            key("\n")
            for _ in range(17): key("del", 0.02)
            key("123")
            for c in f"{https.HOST}:{port}": key(c)
            shot("122-servers-typed" if part == "maps" else "tmp"); tap(*SAVE)
            ok &= check("the servers are saved", saved()[:2], [f"{https.HOST}:{port}"] * 2)
            tap(*line(0)); tap(200, 205); time.sleep(2); tap(300, 435 + 2 * 86); time.sleep(3)   # the open network
            tap(*HOME); tap(*HOME); app("Maps")
            if part != "maps: trust":
                wait(lambda: coast(shot("tmp")) and not warns(shot("tmp"))); p = shot("123-map" if part == "maps" else "tmp")
                ok &= check("the map is there", (coast(p) is not None, warns(p)), (True, False)); at = coast(p)
            if part == "maps":
                send(500, 600, True); send(450, 600); send(400, 600); time.sleep(0.1); p = shot("124-moved")
                ok &= check("it follows the finger at once", abs(coast(p) - (at - 100)) < 3, True); send(400, 600, False)
                send(300, 600, True); send(400, 600); send(480, 600); send(480, 600, False); time.sleep(0.8)  # the coast near the middle
                qmp("input-send-event", events=[{"type": "btn", "data": {"down": True, "button": "middle"}}]); send(310, 580, True); time.sleep(0.8); at = coast(shot("tmp")); far = []
                def seen(v, all): return (v * 32768 + all // 2) // all * all // 32768  # what arrives of a place on the screen
                def apart(x, y): return ((720 - 2 * seen(x, W)) ** 2 + (1360 - 2 * seen(y, H)) ** 2) ** 0.5
                for i in range(1, 11):  # the middle between the fingers is the middle of the map: from there all grows
                    send(310 - 5 * i, 580 - 10 * i); want = 358.5 + (at - 358.5) * apart(310 - 5 * i, 580 - 10 * i) / apart(310, 580)  # `coast` finds it 1.5 too early
                    for wait_for in 0.03, 0.4: time.sleep(wait_for); now = coast(shot("tmp")); far.append(round(now - want, 1) if now else (None, want))
                print("     pinch from", at, "pixels beside the right place:", far)
                ok &= check("nothing jumps between two fingers, also when it is drawn again", all(type(n) is float and abs(n) <= 2 for n in far), True)
                shot("125-two-fingers"); send(260, 480, False)
                qmp("input-send-event", events=[{"type": "btn", "data": {"down": False, "button": "middle"}}])
                wait(lambda: not warns(shot("tmp"))); p = shot("126-larger")
                tap(540, 1340); time.sleep(1); shot("127-smaller"); tap(640, 1340); wait(lambda: not warns(shot("tmp"))); shot("128-larger-again")
                tap(105, 1340); size = int(saved()[2].split()[2]); ok &= check("two fingers make it twice as large", 17000 < size < 19000, True); app("Maps", 0); time.sleep(0.5)
                tap(430, 1340); wait(lambda: shot("tmp")(360, 680) == "1a73e8"); time.sleep(1.5); p = shot("126-here")
                ok &= check("GPS: the phone's place comes to the middle", (p(360, 680), p(360, 666)), ("1a73e8", "ffffff")); tap(540, 1340); time.sleep(0.5); send(300, 600, True); send(400, 600); send(500, 600); time.sleep(0.2); p = shot("tmp"); send(500, 600, False)
                ok &= check("GPS: it stays at its place on the map", (p(360, 680) == "1a73e8", any(p(x, 680) == "1a73e8" for x in range(530, 590))), (False, True))
                tap(105, 1340); size = int(saved()[2].split()[2]); ok &= check("the map is where the phone is", 9e6 < size < 11e6, True)
            if part == "maps: search":
                tap(335, 1340); shot("129-search"); tap(360, 210); write("rue "); key("123"); key("5"); tap(*SAVE)
                wait(lambda: shot("tmp")(60, 200) == "1e2733"); p = shot("130-places")
                ok &= check("two places are found", (p(60, 262), p(60, 402), p(60, 500)), ("1e2733", "1e2733", "10151c"))
                tap(360, 200); wait(lambda: not warns(shot("tmp"))); time.sleep(0.5); p = shot("131-place")
                ok &= check("the place has a pin in the middle", (p(360, 652), p(360, 632)), ("d0342c", "ffffff"))
                tap(105, 1340); x, y, size = (int(n) for n in saved()[2].split())
                ok &= check("and the map is where it is", (abs(x - 75e10) < 1e6, abs(y - 5e11) < 1e6, 9000 < size < 12000), (True, True, True))
                cut_power(); start(disk, tmp + "/loader.img", more=net); time.sleep(4); app("Maps", 0); wait(lambda: coast(shot("tmp")) and not warns(shot("tmp"))); p = shot("132-map-restored")
                ok &= check("the map opens where it was", coast(p) is not None and not warns(p), True)
            if part == "maps: trust":
                wait(lambda: "NotTrusted" in log()); time.sleep(0.5); p = shot("133-not-trusted")
                ok &= check("a server that only our test trusts is refused", (warns(p), coast(p), "NotTrusted" in log()), (True, None, True))
            ok &= check(part + ": no faults", "FAULT" in log().upper() or "panicked" in log(), False)
        finally:
            server.kill()
    elif part == "camera":                                              # qemu_camera.rs: a color in each corner
        import qoi
        def wait(done, most=20):
            end = time.time() + most
            while not done() and time.time() < end: time.sleep(0.2)
            return done()
        def kind(color):
            r, g, b = (int(color[i:i + 2], 16) for i in (0, 2, 4)); top = max(r, g, b)
            return "dark" if top < 60 else "gray" if top - min(r, g, b) < 40 else "rgb"[(r, g, b).index(top)]
        def corners(p): return "".join(kind(p(x, y))[0] for x, y in ((180, 370), (540, 370), (180, 850), (540, 850)))
        known = {}
        def photos():
            """Name, width and pixels of each."""
            now = {name: data for name, data in files(disk).items() if name.endswith(".qoi")}
            return {name: known.get(name) or known.setdefault(name, (int.from_bytes(data[4:8], "big"), qoi.read(data))) for name, data in now.items()}
        def quarters(photo): w, d = photo; h = len(d) // 3 // w; return "".join(kind(d[(h * y // 4 * w + w * x // 4) * 3:][:3].hex())[0] for x, y in ((1, 1), (3, 1), (1, 3), (3, 3)))
        TAKE, TURN, PHOTOS, BACK, OLDER, NEWER, REMOVE = (360, 1190), (360, 1340), (580, 1340), (195, 1340), (195, 1195), (525, 1195), (525, 1340)
        start(disk); app("Camera"); ok &= check("the rear camera, upright", wait(lambda: corners(shot("tmp")) == "rgbg" and "lens at 832" in log().splitlines()[-1]), True)
        time.sleep(1); p = shot("130-camera"); ok &= check("no message", any(p(x, y) == "f3c13a" for x in range(40, 700) for y in range(94, 125)), False)
        ok &= check("neither dark nor too bright", 90 < int(p(540, 850)[:2], 16) < 230, True)
        tap(*PHOTOS); p = shot("131-no-photos"); ok &= check("no photos yet", (any(p(x, y) == "f3c13a" for x in range(40, 700) for y in range(94, 125)), corners(p)), (True, "rgbg"))
        moves = log().count("lens at 0"); tap(360, 600); ok &= check("a tap focuses again", wait(lambda: log().count("lens at 0") > moves), True)
        time.sleep(3); tap(*TAKE); wait(lambda: photos()); time.sleep(0.5); shot("132-saved"); name, data = next(iter(photos().items()), ("", (1, b"")))
        ok &= check("a photo is a file that another program reads", (data[0], len(data[1]), quarters(data)), (1560, 1560 * 2104 * 3, "rgbg"))
        ok &= check("its name is the time, and its place the pictures", (bool(re.fullmatch(r"2026-12-24 13\.0\d\.\d\d\.qoi", name)), folders[name]), (True, 1))
        tap(*TURN); ok &= check("the front camera is a mirror", wait(lambda: "Front is on" in log() and corners(shot("tmp")) == "rgbg"[1::-1] + "rgbg"[:1:-1]), True); shot("133-front")
        time.sleep(1); tap(*TAKE); wait(lambda: len(photos()) == 2); second = photos(); time.sleep(0.5)
        ok &= check("but not its photo", [(photo[0], quarters(photo)) for photo in second.values()], [(1560, "rgbg"), (1224, "rgbg")])
        tap(*PHOTOS); time.sleep(1); p = shot("134-photo"); ok &= check("the photo is shown, and the camera is off", (corners(p), "camera: off" in log().splitlines()[-1]), ("rgbg", True))
        ok &= check("it is the newest one", (p(60, 1195), p(620, 1195)), ("1e2733", "10151c"))
        tap(180, 370); near = shot("135-close"); ok &= check("a tap shows a part of it", corners(near), "rrrr")
        send(600, 900, True); [send(600 - i * 50, 900 - i * 60) for i in range(1, 10)]; send(150, 360, False); time.sleep(0.5); moved = shot("136-moved")
        ok &= check("a finger moves it", corners(moved), "gggg")
        tap(300, 600); ok &= check("and another tap shows all of it", corners(shot("tmp")), "rgbg")
        tap(*OLDER); time.sleep(0.8); p = shot("137-older"); ok &= check("the one before", (corners(p), p(60, 1195), p(620, 1195)), ("rgbg", "10151c", "1e2733"))
        power(); power(); swipe(); ok &= check("still there after sleep", corners(shot("tmp")), "rgbg")
        tap(*REMOVE); tap(*REMOVE); time.sleep(0.8); left = photos(); ok &= check("deleted after two taps", list(left), [max(second)])
        ok &= check("then the camera is back", wait(lambda: corners(shot("tmp")) == "grgb"), True)
        power(); time.sleep(1); ok &= check("no camera in sleep", "camera: off" in [l for l in log().splitlines() if "camera" in l][-1], True)
        power(); swipe(); ok &= check("and again after it", wait(lambda: corners(shot("tmp")) == "grgb"), True)
        tap(140, 1340); time.sleep(0.5); ok &= check("home: the camera is off", "camera: off" in [l for l in log().splitlines() if "camera" in l][-1], True)
        app("Files"); tap(360, 190 + 2 * 112); tap(360, 190); tap(360, 575); time.sleep(0.8); ok &= check("Files opens it too", corners(shot("138-from-files")), "rgbg")
        ok &= check("camera: no faults", "FAULT" in log().upper(), False)
    elif part == "power":
        def line(n): return 360, 190 + n * 112
        def saved(): return tuple(files(disk).get("Settings", bytes(20))[18:20])
        def is_menu(p): return (p(145, 960), p(200, 510), p(200, 650), p(200, 790)) == ("10151c", "1e2733", "1e2733", "1e2733") and p(138, 600) == "3a7bd5"
        start(disk); app("Settings"); tap(*line(3)); time.sleep(1.2); p = shot("120-battery")
        def asleep(p): return any(p(x, y) == "f2f5f8" for x in range(40, 240) for y in range(690, 720))
        before = asleep(p); power(); time.sleep(2.5); power(); time.sleep(0.5); swipe(); time.sleep(1.2)
        ok &= check("the battery screen says what the last sleep used", (before, asleep(shot("120-slept"))), (False, True))
        tap(140, 850); time.sleep(1.3); shot("121-limit"); tap(195, 1080); time.sleep(1.3); shot("122-slow"); tap(*HOME)
        ok &= check("charge limit and slow charging are kept", saved(), (80, 1)); shot("123-settings")
        app("Notes", 2); tap(*NEW); key("h"); write("ello world"); send(668, 1117, True); time.sleep(1); p = shot("124-hold-del"); send(668, 1117, False); ok &= check("a long note is not erased by holding Del", p(60, 870) != "10151c", True)
        tap(*SAVE); ok &= check("only one letter is", files(disk).get("Hello worl"), b"Hello worl")
        app("Contacts"); tap(*NEW); key("a"); write("nna"); send(668, 1117, True); time.sleep(1); send(668, 1117, False); time.sleep(0.2); shot("125-field-erased"); key("b"); key("\n"); key("1"); tap(*SAVE)
        ok &= check("holding Del empties a field", files(disk).get("Contacts", b"").upper(), b"B\n1\0")
        tap(*HOME); before = shot("tmp"); power(1.2); p = shot("126-menu"); ok &= check("holding the power button opens the menu", is_menu(p), True)
        time.sleep(1.5); tap(60, 1200); ok &= check("nothing else takes taps, and the clock does not draw over it", is_menu(shot("tmp")), True)
        tap(360, 810); p = shot("127-cancelled"); every = [(x, y) for y in range(130, H, 7) for x in range(0, W, 5)]
        ok &= check("cancel brings the screen back", all(p(*c) == before(*c) for c in every), True)
        app("Notes", 1); tap(*NEW); key("x"); power(1.2); shot("128-menu-unsaved"); power(); power(); ok &= check("a short press closes it and sleeps", is_menu(shot("tmp")), False)
        power(); power(1.2); p = shot("129-menu-locked"); ok &= check("it opens from sleep, over the lock screen", (is_menu(p), p(10, 1000)), (True, "10151c"))
        tap(360, 670); end = time.time() + 10
        while vm.poll() is None and time.time() < end: time.sleep(0.1)
        ok &= check("shut down switches the computer off", (vm.poll(), "gui: switching off" in log()), (0, True))
        start(disk); power(1.2); count = log().count("gui: ready"); tap(360, 530); end = time.time() + 30
        while log().count("gui: ready") == count and time.time() < end: time.sleep(0.2)
        time.sleep(1); ok &= check("reboot starts the system again", (log().count("gui: ready"), "gui: restarting" in log()), (count + 1, True))
        ok &= check("files are still there", set(files(disk)), {"Settings", "Hello worl", "Contacts"}); ok &= check("power: no faults", "FAULT" in log().upper(), False)
    elif part == "suspend":                                             # this firmware refuses it, see tests/imx.py
        def suspended(count):
            end = time.time() + 45
            while log().count("does not suspend") < count and time.time() < end: time.sleep(0.2)
            time.sleep(1); return log().count("does not suspend")
        def on_disk(text): return text.encode("utf-16-le") in open(disk, "rb").read()
        start(disk); app("Notes"); tap(*NEW); key("h"); write("ello"); before = on_disk("Unsaved note"); power()
        ok &= check("suspend: by itself after a while, and an open note is copied before", (suspended(1), before, on_disk("Unsaved note")), (1, False, True))
        ok &= check("suspend: the copy is gone afterwards", [n for n in files(disk) if n != "Settings"], [])
        power(); swipe(); tap(*SAVE); ok &= check("suspend: the note itself is still open", files(disk).get("Hello"), b"Hello")
        cut_power(); kept = files(disk)["Settings"]; data = open(disk, "rb").read()
        ok &= check("suspend: one that came back does not count as failed", kept[-2 - len(APPS)], 0)
        open(disk, "wb").write(data.replace(kept, kept[:-2 - len(APPS)] + b"\3" + kept[-1 - len(APPS):]))
        start(disk); power(); time.sleep(36); ok &= check("suspend: not after three that did not wake", log().count("gui: suspends"), 0)
        power(); swipe(); app("Settings"); tap(360, 526); time.sleep(1); shot("127-deep-sleep-failed"); tap(360, 1255); time.sleep(0.5); tap(*HOME)
        ok &= check("suspend: until the user wants it again", files(disk)["Settings"][-2 - len(APPS)], 0); shot("128-after")
        ok &= check("suspend: no faults", "FAULT" in log().upper(), False)
    elif part == "in memory":                                           # the phone's storage program
        # Its controller is plain memory here, so no chip answers.
        devices = ("iomuxc", "0x30330000", "0x1000"), ("ccm", "0x30380000", "0x10000"), ("usdhc1", "0x30b40000", "0x1000")
        system = open("system/qemu.system").read()
        for a, b in (('name="disk_dma" size="0x11000" phys_addr="0x91300000"', 'name="disk_dma" size="0x400000" page_size="0x200000"'),
                     ('path="qemu_storage" />', 'path="storage" />' + "".join(f'<map mr="{n}" vaddr="{a}" perms="rw" cached="false" />' for n, a, _ in devices)),
                     ('mr="disk_dma" vaddr="0x91300000"', 'mr="disk_dma" vaddr="0xa0000000"'),
                     ("    <protection_domain name=\"display\"", "".join(f'<memory_region name="{n}" size="{size}" />' for n, _, size in devices) + "    <protection_domain name=\"display\"")):
            assert a in system; system = system.replace(a, b)
        open(tmp + "/memory.system", "w").write(system)
        subprocess.run(["third_party/microkit-sdk-2.4.0/bin/microkit", tmp + "/memory.system", "--board", "qemu_virt_aarch64", "--config", "debug",
                        "--search-path", "target/aarch64-unknown-none/release", "-o", tmp + "/loader.img", "-r", tmp + "/report"], check=True, capture_output=True)
        start(disk, tmp + "/loader.img")
        empty = open(disk, "rb").read()
        app("Notes"); tap(*NEW); key("a"); tap(*SAVE); p = shot("34-memory-note")
        ok &= check("in memory: note is in the list", p(60, 270), "1e2733")
        ok &= check("in memory: says that it will be lost", any(p(x, y) == "f3c13a" for x in range(40, 500) for y in range(98, 120)), True)
        app("Files"); tap(360, 190 + 112); tap(360, 190); tap(190, 745); tap(360, 190 + 2 * 112); shot("35-memory-moved")
        app("Disk", 3); p = shot("36-memory-disk"); ok &= check("in memory: usage is shown", p(41, 270), "3a7bd5")
        tap(190, 1220); shot("51-memory-filesystem"); tap(*HOME); tap(520, 1220); shot("52-memory-partitions"); tap(*HOME)
        ok &= check("in memory: no faults", "FAULT" in log().upper(), False)
        cut_power(); ok &= check("in memory: the disk was not touched", open(disk, "rb").read() == empty, True)
    elif part == "65500 files":
        os.remove(disk); subprocess.run([tmp + "/mkexfat", disk, "32", "65500"], check=True)
        start(disk); app("Notes"); time.sleep(1); p = shot("130-many-notes"); ok &= check("many files: the first page is there", p(60, 1160), "1e2733")
        tap(520, 1340); time.sleep(1); shot("131-many-notes-more")
        tap(*NEW); key("a"); tap(*SAVE); time.sleep(1); ok &= check("many files: one more can be saved", (len(files(disk)), files(disk).get("A")), (65501, b"A"))
        tap(*row(0)); write("b"); tap(*SAVE); time.sleep(1); ok &= check("many files: it is the first in the list", files(disk).get("A"), b"Ab")
        tap(*row(1)); tap(*DELETE); tap(*DELETE); time.sleep(1); ok &= check("many files: one can be deleted", ("Note 00000" in files(disk), len(files(disk))), (False, 65500))
        tap(190, 1340); app("Files"); time.sleep(1); shot("132-many-files"); tap(360, 190 + 112); time.sleep(1); p = shot("133-many-documents"); ok &= check("many files: also in Files", p(45, 1155), "1e2733"); tap(190, 1340); app("Disk"); time.sleep(1); shot("134-many-disk")
        tap(190, 1220); time.sleep(1); shot("135-many-filesystem"); ok &= check("many files: no faults", "FAULT" in log().upper(), False)
    elif part == "files and apps":
        def line(n): return 360, 190 + n * 112
        OPEN, MOVE, REMOVE = (360, 575), (190, 745), (360, 905)
        start(disk)
        app("Notes"); tap(*NEW); key("t"); write("ea"); tap(*SAVE)
        app("Draw"); tap(*NEW); line_across(); tap(*SAVE)
        app("Contacts"); tap(*NEW); key("a"); key("\n"); key("1"); tap(*SAVE)
        app("Files"); tap(*line(2)); tap(*line(0)); tap(*OPEN); p = shot("31-drawing-opened")
        ok &= check("drawing opens in Draw", p(350, 750), "f2f5f8")
        tap(*CANCEL); tap(*line(0)); tap(530, 745)                       # rename it
        for _ in range(7): key("del")
        write("Cat"); tap(*SAVE); tap(*MOVE); tap(*line(1)); tap(*OPEN)  # and move it to Personal
        send(100, 900, True); send(200, 900); send(200, 900, False); tap(*SAVE); shot("31-personal")
        f = files(disk); ok &= check("a drawing can be renamed and moved, and stays there when changed", ({n: len(d) for n, d in f.items()}.get("Cat"), "Drawing" in f, folders["Cat"]), (363600, False, 2))
        app("Draw", 3); p = shot("tmp"); ok &= check("Draw lists what is in Pictures", p(60, 270), "10151c"); app("Files")
        tap(*line(3)); tap(*line(1)); tap(*REMOVE)                       # Contacts: asks first
        ok &= check("one tap does not delete", "Contacts" in files(disk), True)
        tap(*REMOVE); ok &= check("deleted", "Contacts" in files(disk), False)
        app("Contacts", 2); p = shot("tmp"); ok &= check("contacts are gone in the app too", p(60, 270), "10151c")
        app("Files"); tap(*line(1)); tap(*line(0)); tap(*REMOVE); tap(*REMOVE)
        ok &= check("note deleted", set(files(disk)), {"Cat"})
        cut_power(); start(disk); app("Files"); tap(*line(3)); tap(*line(0)); tap(*OPEN); p = shot("tmp")
        ok &= check("drawing is still there after a power cut", p(350, 750), "f2f5f8")
        ok &= check("files and apps: no faults", "FAULT" in log().upper(), False)
    elif part == "phone":                                               # network.py: a modem, and people who call
        sys.path.insert(0, "tests"); from network import Network
        socket_ = tmp + "/modem"
        start(disk, more=["-serial", f"unix:{socket_},server=on,wait=off"]); network = Network(socket_, pin="4321")
        said = lambda: re.findall(r"modem: (.*)", log().replace("\r", ""))
        def until(what, end=8):
            end = time.time() + end
            while not what() and time.time() < end: time.sleep(0.1)
            time.sleep(0.3); return bool(what())
        def dial(number): [tap(140 + "123456789*0#".index(c) % 3 * 220, 375 + "123456789*0#".index(c) // 3 * 190) for c in number]
        messages = lambda: files(disk).get("Messages", b"").decode().split("\0")[:-1]
        app("Contacts"); tap(*NEW); key("z"); write("oe"); key("\n"); [key(c) for c in "0612345678"]; tap(*SAVE)
        app("Phone"); shot("140-off"); ok &= check("the modem is off at first", [*said(), *network.heard], [])
        app("Settings"); tap(360, 302); tap(360, 205); until(lambda: "Pin" in said()); shot("141-settings")
        ok &= check("it wants the card's number", said(), ["Starting", "Pin"])
        app("Phone", 2); dial("0000"); shot("142-pin"); tap(250, 1145); until(lambda: network.tries == 2)
        ok &= check("a wrong one is tried once", network.tries, 2)
        dial("4321"); tap(250, 1145); ok &= check("the right one, and there is a network", until(lambda: "Ready" in said()), True); shot("143-ready")
        ok &= check("the card's number is not in the log", "4321" in log(), False)
        # A call from here.
        dial("+33612345678".replace("+33", "0")); tap(250, 1145); until(lambda: network.call); shot("144-calls")
        ok &= check("the number arrives there", network.call and network.call[2], "0612345678")
        until(lambda: "call Active" in said()); time.sleep(1); shot("145-talks"); tap(140, 585); time.sleep(0.5); tap(580, 585)
        ok &= check("tones", until(lambda: network.tones == "13"), True)
        tap(360, 1275); ok &= check("we hang up", until(lambda: network.call is None and said()[-1] == "call None"), True)
        ok &= check("the states of a call", [s for s in said() if s.startswith("call")], ["call Dialing", "call Ringing", "call Active", "call None"])
        p = shot("146-after"); ok &= check("the phone app is there again", p(140, 1080), "1e2733")
        # One from there, while something else is open.
        app("Notes"); tap(*NEW); key("h"); write("alf"); network.ring("+33612345678"); until(lambda: "call Incoming" in said()); shot("147-rings")
        tap(525, 1200); ok &= check("we answer", until(lambda: network.call and network.call[1] == 0), True); shot("148-answered")
        network.hang_up(); until(lambda: said()[-1] == "call None"); write(" done"); tap(*SAVE)
        ok &= check("the note is still there", until(lambda: files(disk).get("Half done") == b"Half done"), True)
        # In sleep.
        power(); time.sleep(1); network.ring("+4930123456"); until(lambda: said()[-1] == "call Incoming"); time.sleep(0.7); p = shot("149-wakes")
        ok &= check("a call wakes the phone", (p(500, 1120), log().count("gui: awake")), ("1e2733", 1))
        network.hang_up(); until(lambda: said()[-1] == "call None"); time.sleep(0.5); p = shot("tmp")
        ok &= check("nobody answers: it sleeps again", (p(360, 700), log().count("gui: asleep")), ("000000", 2))
        network.message("+33612345678", "Ça va ? €5"); until(lambda: messages())
        power(); shot("150-missed"); swipe(); power(); power(); network.ring("+4930123456"); time.sleep(1.5); tap(190, 1200)
        ok &= check("we decline, over the lock screen", until(lambda: network.call is None), True); time.sleep(0.5); p = shot("151-locked")
        ok &= check("the lock screen is there again", p(360, 1397) != p(360, 1350), True); swipe()
        # Messages.
        ok &= check("a message is a line in a file", messages(), ["2026-12-29 23:59 < +33612345678\nCa va ? E5"])
        long = "This one is long. " * 20
        network.message("+33612345678", long.strip()); until(lambda: len(messages()) == 2)
        ok &= check("a long one in three parts is one, and the modem is empty", (messages()[1:], until(lambda: not network.stored)), ([f"2026-12-29 23:59 < +33612345678\n{long.strip()}"], True))
        app("Messages"); shot("152-messages"); tap(*row(0)); shot("153-message"); tap(190, 1200); shot("154-answer")
        key("o"); write("n my way"); shot("155-typed"); tap(*SAVE); until(lambda: network.sent)
        ok &= check("an answer is sent", (network.sent, messages()[0][16:]), ([("+33612345678", "On my way", None)], " > +33612345678\nOn my way"))
        shot("156-sent"); network.registered = False; until(lambda: said()[-1] == "Searching", 14)
        tap(*row(0)); tap(190, 1200); key("n"); write("o"); tap(*SAVE); p = shot("157-no-network")
        ok &= check("without a network the text stays", (len(network.sent), len(messages())), (1, 3)); tap(360, 1340)
        app("Messages"); tap(*row(0)); tap(525, 1340); tap(525, 1340); ok &= check("deleted", until(lambda: len(messages()) == 2), True)
        app("Settings"); tap(360, 302); tap(360, 205); ok &= check("off again", until(lambda: said()[-1] == "Off"), True)
        shot("158-home")

    elif part == "contacts and calendar":
        start(disk)
        app("Contacts")
        for name, number in (("zoe", "0612345678"), ("Anna", "112")):
            tap(*NEW); key(name[0].lower()); write(name[1:]); key("\n")
            for c in number: key(c)
            if name == "Anna": shot("12-contact-edit")
            tap(*SAVE)
        shot("13-contacts")
        contacts = b"Anna\n112\0Zoe\n0612345678\0"
        ok &= check("contacts are sorted on the disk", files(disk).get("Contacts"), contacts)
        tap(*row(1)); shot("14-contact"); tap(190, 575); shot("16-phone")  # there is no modem
        app("Phone")
        for _ in range(12): tap(580, 1145)
        for x in (140, 140, 360): tap(x, 375)
        p = shot("17-dialed"); ok &= check("number is shown", any(p(x, 200) == "f2f5f8" for x in range(250, 470)), True)


        app("Calendar"); p = shot("19-calendar")
        ok &= check("24 December 2026 is a Thursday, and today", p(320, 790), "1f6b50")
        tap(460, 855)                                                    # Friday the 25th
        tap(*NEW); key("p"); write("arty"); tap(*SAVE)
        tap(*NEW); key("d"); write("inner"); tap(*SAVE); shot("20-day")
        tap(*HOME); p = shot("21-calendar-marked")
        ok &= check("day with events is marked", (p(460, 900), p(360, 900)), ("f3c13a", "1f6b50"))
        events = b"2026-12-25 Dinner\x002026-12-25 Party\0"
        ok &= check("events are on the disk", files(disk).get("Calendar"), events)
        cut_power()
        start(disk)
        app("Contacts"); tap(*row(0)); tap(530, 745); tap(530, 745)      # delete Anna
        app("Calendar"); tap(460, 855); tap(*row(1)); key("del"); tap(*SAVE)
        cut_power(); f = files(disk)
        ok &= check("contact deleted", f.get("Contacts"), b"Zoe\n0612345678\0")
        ok &= check("event changed", f.get("Calendar"), events.replace(b"Party", b"Part"))
        ok &= check("contacts and calendar: no faults", "FAULT" in log().upper(), False)
    else:
        other = tmp + "/other.img"; data = os.urandom(1 << 20); open(other, "wb").write(data)
        start(None if part == "no disk" else other)
        app("Draw"); tap(*NEW); line_across(); tap(*SAVE); p = shot("tmp")
        ok &= check(part + ": the drawing stays on the canvas", (p(350, 750), any(p(x, y) == "f3c13a" for x in range(40, 500) for y in range(98, 120))), ("f2f5f8", True))
        tap(*CANCEL); app("Notes"); tap(*NEW); key("a"); tap(*SAVE)
        p = shot("33-not-saved" if part == "no disk" else "tmp"); ok &= check(part + ": the text stays in the editor", p(60, 870) != "10151c", True)
        ok &= check(part + ": says that it is not saved", any(p(x, y) == "f3c13a" for x in range(40, 500) for y in range(98, 120)), True)
        tap(*CANCEL); app("Files"); app("Disk"); tap(190, 1220); tap(*HOME); tap(520, 1220); tap(*HOME); app("Clock"); tap(*HOME)
        p = shot("tmp"); ok &= check(part + ": GUI works", p(400, 850), "1e2733")
        ok &= check(part + ": no faults", "FAULT" in log().upper(), False)
        cut_power()
        ok &= check(part + ": other data not changed", open(other, "rb").read() == data, True)
finally:
    vm.kill()
    if part == "main" or "maps" in part: open(OUT + {"main": "/serial.log", "maps": "/serial-maps.log"}.get(part, "/serial-search.log"), "w").write(log())
sys.exit(not ok)
