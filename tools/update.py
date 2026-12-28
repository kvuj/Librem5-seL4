#!/usr/bin/env python3
"""Send a new system to the phone over USB debugging, see src/update.rs. The phone writes it beside
the old one, checks it, and restarts with it. Usage: update.py LOADER.img [PORT]"""
import glob, os, re, select, struct, sys, termios, time, tty, zlib

PORTS = ["/dev/cu.usbmodemL5OS*", "/dev/serial/by-id/*L5OS*"]


def announcement(system):
    return b"\0L5OS new system" + struct.pack("<II", len(system), zlib.crc32(system))


class Phone:
    def __init__(self, port):
        self.fd = os.open(port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        tty.setraw(self.fd, termios.TCSANOW)  # the usual way drops what the phone has already sent
        self.text = ""

    def step(self, wait, data=b""):
        """Read what is there and send some of `data`. Returns how much was sent, or None if nothing happened."""
        readable, writable, _ = select.select([self.fd], [self.fd] if data else [], [], wait)
        if readable:
            got = os.read(self.fd, 65536)
            if not got: raise OSError("the phone is gone")
            self.text += got.decode(errors="replace")
        if writable: return os.write(self.fd, data[:16384])
        return 0 if readable else None

    def old_text(self):
        """The phone first sends all that it has. Answers to an earlier try may be in it."""
        end = time.time() + 10
        while self.step(0.7) is not None and time.time() < end: pass
        self.text = ""

    def answer(self, pattern, seconds):
        end = time.time() + seconds
        while not (found := re.search(pattern, self.text)) and time.time() < end: self.step(0.2)
        return found


def find():
    return next((port for pattern in PORTS for port in glob.glob(pattern)), None)


def until(seconds, ready):
    end = time.time() + seconds
    while not (result := ready()) and time.time() < end: time.sleep(0.2)
    return result


def update(system, port):
    name = f"{zlib.crc32(system):08x}"
    answer = rf"new system {name}: (.*)\n"
    phone = Phone(port)
    phone.old_text()
    left = announcement(system)
    while left:
        sent = phone.step(5, left)
        if sent is None: sys.exit("The phone takes nothing.")
        left = left[sent:]
    found = phone.answer(answer, 10)
    if not found: sys.exit("The phone does not answer. Its system may be too old for this: run ./flash.sh once.")
    if found[1].strip() != "send it": sys.exit(f"The phone says: {found[1].strip()}")
    phone.text, sent, last, shown = "", 0, time.time(), None
    while sent < len(system):
        now = phone.step(1, system[sent:sent + 16384])
        if now: sent, last = sent + now, time.time()
        if time.time() - last > 10: sys.exit("\nThe phone takes nothing any more. It keeps its old system.")
        if (part := sent * 100 // len(system)) != shown:
            shown = part
            print(f"\rSending system {name}: {part} %", end="", flush=True)
    print()
    try: found = phone.answer(answer, 60)
    except OSError: found = None
    if found and found[1].strip() != "installed": sys.exit(f"The phone says: {found[1].strip()}. It keeps its old system.")
    print("Installed. The phone restarts." if found else "No answer. Looking what the phone runs now.")
    os.close(phone.fd)

    until(15, lambda: not os.path.exists(port))
    if not until(90, lambda: os.path.exists(port)): sys.exit("The phone did not come back. If its screen stays dark, use ./flash.sh.")
    for _ in range(5):
        time.sleep(1)
        try:
            phone = Phone(port)
            found = phone.answer(r"storage: chip .* system (\w+)", 10)
            os.close(phone.fd)
        except OSError: continue
        if found: break
    if not found: sys.exit("The phone is back, but does not say which system it runs.")
    if found[1] != name: sys.exit(f"The phone still runs the old system, {found[1]}.")
    print("The phone runs the new system.")


if __name__ == "__main__":
    if len(sys.argv) < 2: sys.exit(__doc__)
    port = sys.argv[2] if len(sys.argv) > 2 else until(5, find)
    if not port: sys.exit("No phone. Connect it, and turn on Settings > USB debugging.")
    try: update(open(sys.argv[1], "rb").read(), port)
    except BlockingIOError: sys.exit("The phone takes nothing any more. It keeps its old system.")
    except OSError as error: sys.exit(f"The connection was lost: {error}. The phone keeps its old system.")
