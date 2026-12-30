#!/usr/bin/env python3
"""Control the phone over USB debugging, see src/control.rs. The passcode still protects it.

    phone.py state                    what it shows, with every button that can be tapped
    phone.py screen [FILE.png]        take a picture of the screen
    phone.py tap X Y | tap "NAME"     tap a place, or the button with this name
    phone.py hold X Y SECONDS
    phone.py swipe X Y X2 Y2 [SECONDS]
    phone.py unlock [PASSCODE]        wake it and swipe up
    phone.py type "TEXT"              on the open keyboard; | is enter, ~ deletes a letter
    phone.py button [long]            the power button
    phone.py restart
    phone.py suspend 100              suspend 100 times for some seconds, also with the cable; the button ends it
    phone.py suspend                  sleep now; 30 s after the cable is out it really suspends, also if that did not work before
    phone.py log                      all that is still in memory (the newest 256 KB)
    phone.py log saved | before       what is on the storage: of this start, or of the one before
    phone.py follow [SECONDS]         the log as it goes on
    phone.py work [SECONDS]           which programs keep the processor busy
    phone.py measure [SECONDS]        what the phone uses, from the battery alone (4 to 300 seconds)
    phone.py sleep SECONDS            let it sleep so long, measure that, and wake it
    phone.py peek PROGRAM ADDRESS [COUNT]       read registers that this program has
    phone.py poke PROGRAM ADDRESS VALUE         write one: this can upset the phone until a restart
    phone.py i2c PROGRAM CHIP REGISTER [COUNT]  read from a chip (clock, touch or power)

Several can follow each other, with a comma between them: phone.py unlock , tap Settings , screen a.png
With --port PATH it uses another port, or QEMU's (see run-qemu.sh)."""
import os, re, select, socket, struct, sys, time, zlib
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import update

W, H = 720, 1440
SYSTEM = os.path.dirname(os.path.abspath(__file__)) + "/../system/librem5.system"
QEMU = os.path.dirname(os.path.abspath(__file__)) + "/../build/qemu/usb"

# The clocks that this processor has (clk-imx8mq.c in Linux).
CLOCKS = {*range(0x8000, 0x8201, 0x80), *range(0x8800, 0x8d81, 0x80), *range(0x9000, 0x9281, 0x80), 0x9800, 0x9880,
          *range(0xa000, 0xb581, 0x80), *range(0xb900, 0xbf81, 0x80)}


class Trouble(Exception): pass


def number(text): return int(text, 0)


def registers(program):
    """The places of devices that a program has. Any other address would stop it."""
    system = open(SYSTEM).read()
    size = {name: int(value, 0) for name, value in re.findall(r'<memory_region name="(\w+)" size="(\w+)"', system)}
    found = re.search(rf'<protection_domain name="{program}".*?</protection_domain>', system, re.S)
    if not found: raise Trouble(f"There is no program {program}.")
    maps = [(name, int(at, 0)) for name, at in re.findall(r'<map mr="(\w+)" vaddr="(\w+)"', found[0])]
    return {name: range(at, at + size[name]) for name, at in maps if 0x30000000 <= at < 0x40000000}


def png(width, height, rows):
    part = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    pixels = b"".join(b"\0" + rows[y * width * 3:(y + 1) * width * 3] for y in range(height))
    return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(pixels, 9)) + part(b"IEND", b"")


class Phone:
    def __init__(self, port):
        if os.path.exists(port) and not port.startswith("/dev/"):
            self.socket = socket.socket(socket.AF_UNIX); self.socket.connect(port); self.socket.setblocking(False)
            self.fd = self.socket.fileno()
        else: self.fd = update.Phone(port).fd
        self.id, self.rest, self.answer, self.show = os.getpid() % 256, b"", (b"", None), None
        self.send(b"\n")  # whatever was there before is no part of our first line

    def send(self, data):
        while data:
            if not select.select([], [self.fd], [], 5)[1]: raise Trouble("The phone takes nothing.")
            data = data[os.write(self.fd, data):]

    def step(self, wait):
        """Read what is there: the log's letters, and between them pieces of an answer."""
        if not select.select([self.fd], [], [], wait)[0]: return
        got = os.read(self.fd, 1 << 16)
        if not got: raise Trouble("The phone is gone.")
        self.rest += got
        while self.rest:
            start = self.rest.find(b"\1")
            text, self.rest = (self.rest, b"") if start < 0 else (self.rest[:start], self.rest[start:])
            if self.show and text: self.show(text.decode(errors="replace"))
            if len(self.rest) < 5: return
            length, id, kind = struct.unpack_from("<HBB", self.rest, 1)
            if len(self.rest) < 5 + length: return
            if id == self.id: self.answer = (self.answer[0] + self.rest[5:5 + length], kind if kind else None)
            self.rest = self.rest[5 + length:]

    def do(self, what, seconds=10):
        self.id, self.answer = (self.id + 1) % 256, (b"", None)
        self.send(f"{self.id} {what}\n".encode())
        end = time.time() + seconds
        while self.answer[1] is None:
            if time.time() > end: raise Trouble(f"No answer to: {what}. Its system may be too old for this, or a program has stopped: see the log.")
            self.step(0.5)
        if self.answer[1] == 2: raise Trouble(f"Not possible: {what}. {self.answer[0].decode(errors='replace')}".strip())
        return self.answer[0]

    def ask(self, program, what, seconds=10): return self.do(f"ask {program} {what}", seconds).decode(errors="replace")

    # ---- What a person does ----

    def state(self): return self.ask("gui", "state")
    def has(self, line): return line in self.state().splitlines()

    def swipe(self, x, y, x2, y2, seconds=0.25):
        steps = max(2, int(seconds / 0.016))
        self.do(f"down {x} {y}")
        for i in range(1, steps + 1): self.do(f"move {x + (x2 - x) * i // steps} {y + (y2 - y) * i // steps}"); time.sleep(seconds / steps)
        self.do(f"up {x2} {y2}")

    def tap(self, x, y, seconds=0.05):
        self.do(f"down {x} {y}"); time.sleep(seconds); self.do(f"up {x} {y}"); time.sleep(0.3)

    def tap_name(self, name):
        for line in self.state().splitlines():
            found = re.fullmatch(r"button (\d+) (\d+) (.*)", line)
            if found and re.split("  +", found[3].strip().lower())[0] == name.lower(): return self.tap(int(found[1]), int(found[2]))
        raise Trouble(f"There is no button {name}. See: phone.py state")

    def unlock(self, code=""):
        if self.has("asleep true"): self.ask("gui", "button short"); time.sleep(0.5)
        if self.has("locked true"):
            self.swipe(360, 1400, 360, 500); time.sleep(0.8)
            if code: self.ask("gui", f"type {code}"); time.sleep(0.8)
        if self.has("locked true"): raise Trouble("It is still locked.")

    def screen(self):
        data = self.do("screen", 60)
        rows = b"".join(data[i + 1:i + 4] * (data[i] + 1) for i in range(0, len(data), 4))
        if len(rows) != W * H * 3: raise Trouble("The picture is not complete.")
        return rows

    # ---- What it does itself ----

    def log(self, which="memory"):
        if which == "memory": return self.do("log", 60).decode(errors="replace")
        text, part = "", None
        while part is None or len(part) == 0x4000:
            try: part = self.ask("storage", f"log {['saved', 'before'].index(which)} {len(text)}")
            except Trouble as trouble: raise Trouble("There is no such log on the phone.") if "NotFound" in str(trouble) else trouble
            text += part
        return text

    def work(self):
        lines = [line.split() for line in self.do("work").decode().splitlines()]
        return {name: (int(busy), int(wakes)) for name, busy, wakes in lines}


def compare(before, after):
    time = after["time"][0] - before["time"][0]
    rows = [(after[name][0] - before[name][0], after[name][1] - before[name][1], name) for name in after if name in before and name != "time"]
    lines = [f"{name:9} {busy / time * 100:7.3f} %  {wakes / time * 1e6:8.1f} wakes a second" for busy, wakes, name in sorted(rows, reverse=True)]
    return "\n".join([f"In {time / 1e6:.1f} s:"] + lines + [f"{'together':9} {sum(row[0] for row in rows) / time * 100:7.3f} %"])


def run(phone, words):
    verb, rest = words[0], words[1:]
    if verb == "state": print(phone.state(), end="")
    elif verb == "screen":
        name = rest[0] if rest else time.strftime("phone-%H%M%S.png")
        open(name, "wb").write(png(W, H, phone.screen())); print(name)
    elif verb == "tap": phone.tap(*map(int, rest)) if len(rest) == 2 and all(word.isdigit() for word in rest) else phone.tap_name(" ".join(rest))
    elif verb == "hold": phone.tap(int(rest[0]), int(rest[1]), float(rest[2]))
    elif verb == "swipe": phone.swipe(*map(int, rest[:4]), *map(float, rest[4:]))
    elif verb == "unlock": phone.unlock(*rest)
    elif verb == "type": phone.ask("gui", "type " + " ".join(rest))
    elif verb == "button": phone.ask("gui", "button " + (rest[0] if rest else "short"))
    elif verb == "restart": phone.ask("gui", "restart")
    elif verb == "suspend" and rest: phone.ask("gui", f"suspend {int(rest[0])}"); print("It takes about 10 s for each. Then look for \"trial\" in the log.")
    elif verb == "suspend": phone.ask("gui", "suspend"); print("Take the cable out now. It suspends after 30 to 40 s. The power button or a cable wakes it.")
    elif verb == "log": print(phone.log(*rest), end="")
    elif verb == "follow":
        phone.show = lambda text: print(text, end="", flush=True)
        end = time.time() + float(rest[0]) if rest else float("inf")
        while time.time() < end: phone.step(0.5)
        phone.show = None
    elif verb == "work":
        before = phone.work(); time.sleep(float(rest[0]) if rest else 10); print(compare(before, phone.work()))
    elif verb == "measure":
        seconds = int(rest[0]) if rest else 10
        print(phone.ask("power", f"measure {seconds}", seconds + 15))
    elif verb == "sleep":
        seconds = int(rest[0])
        if not phone.has("asleep true"): phone.ask("gui", "button short"); time.sleep(3)
        before = phone.work(); used = phone.ask("power", f"measure {max(4, min(300, seconds))}", seconds + 15)
        if seconds > 300: time.sleep(seconds - 300)
        print(f"Asleep it uses {used}\n{compare(before, phone.work())}"); phone.ask("gui", "button short")
    elif verb in ("peek", "poke"):
        program, at = rest[0], number(rest[1]); count = number(rest[2]) if len(rest) > 2 else 1
        size = count * 4 if verb == "peek" else 4
        if not any(at in place and at + size - 1 in place for place in registers(program).values()):
            raise Trouble(f"{program} has only: " + ", ".join(f"{name} {place.start:#x}-{place.stop - 1:#x}" for name, place in registers(program).items()))
        # An access to a clock that does not exist stops the whole phone.
        missing = [a for a in range(at, at + size, 4) if 0x30388000 <= a < 0x3038c000 and a - 0x30380000 & ~0x7f not in CLOCKS]
        if missing: raise Trouble(f"There is no clock at {missing[0]:#x}: that would stop the phone.")
        answer = phone.ask(program, f"{verb} {at:#x} {count:#x}").split()
        for i in range(0, len(answer), 4): print(f"{at + i * 4:08x}: {' '.join(answer[i:i + 4])}")
    elif verb == "i2c": print(phone.ask(rest[0], f"i2c {number(rest[1])} {number(rest[2])} {number(rest[3]) if len(rest) > 3 else 1}"))
    else: raise Trouble(__doc__)


def main(words):
    port = None
    if words[:1] == ["--port"]: port, words = words[1], words[2:]
    if not words: sys.exit(__doc__)
    port = port or update.find() or (QEMU if os.path.exists(QEMU) else None)
    if not port: sys.exit("No phone. Connect it, and turn on Settings > USB debugging.")
    try:
        phone, one = Phone(port), []
        for word in words + [","]:
            if word != ",": one.append(word)
            elif one: run(phone, one); one = []
    except (Trouble, IndexError, ValueError) as error: sys.exit(str(error) or __doc__)
    except OSError as error: sys.exit(f"The connection was lost: {error}")


if __name__ == "__main__":
    try: main(sys.argv[1:])
    except KeyboardInterrupt: pass
