#!/usr/bin/env python3
"""tools/update.py with phones that behave in different ways, at the other end of a terminal."""
import os, struct, subprocess, sys, tempfile, time, tty, zlib
from concurrent.futures import ThreadPoolExecutor

os.chdir(os.path.dirname(os.path.abspath(__file__)) + "/..")
SYSTEM = bytes((i * 7 + i // 300) & 255 for i in range(3_000_001))
NAME = f"{zlib.crc32(SYSTEM):08x}"
OLD = b"storage: chip with 29820 MB, ours, system 00000001\r\n" + f"storage: new system {NAME}: no, an earlier try\r\n".encode() + b"power: battery 35 %\r\n" * 900


def plug_in(port):
    phone, computer = os.openpty(); tty.setraw(phone); tty.setraw(computer)
    os.symlink(os.ttyname(computer), port)
    return phone, computer


def run(case):
    what, code, message = case
    port = tempfile.mkdtemp() + "/port"
    open(port + ".img", "wb").write(SYSTEM)
    phone, computer = plug_in(port)
    script = subprocess.Popen([sys.executable, "tools/update.py", port + ".img", port], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    say = lambda text: os.write(phone, text.encode() + b"\r\n")
    def read(count):
        data = b""
        while len(data) < count: data += os.read(phone, min(65536, count - len(data)))
        return data
    os.write(phone, OLD)
    right = read(24) == b"\0L5OS new system" + struct.pack("<II", len(SYSTEM), zlib.crc32(SYSTEM))
    if what == "refuses": say(f"storage: new system {NAME}: no, it is too large")
    elif what != "is old":
        say("power: battery 35 %"); say(f"storage: new system {NAME}: send it")
        if what == "disappears":
            read(100_000); os.remove(port); os.close(phone); os.close(computer)
        else:
            right &= read(len(SYSTEM)) == SYSTEM
            if what == "finds damage": say(f"storage: new system {NAME}: no, it was damaged on the way")
            else:
                say(f"storage: new system {NAME}: installed"); time.sleep(1)
                os.remove(port); os.close(phone); os.close(computer); time.sleep(2)
                phone, computer = os.openpty(); tty.setraw(phone); tty.setraw(computer)
                # It speaks at once, before the script looks at the port.
                os.write(phone, b"display: on\r\nstorage: chip with 29820 MB, ours, system " + (b"00000001" if what == "goes back" else NAME.encode()) + b"\r\n")
                os.symlink(os.ttyname(computer), port)
    text = script.communicate(timeout=60)[0]
    good = right and script.returncode == code and message in text and "Traceback" not in text
    return good, f"{'ok   ' if good else 'FAIL '}a phone that {what}" + ("" if good else f": {right} {script.returncode} {text[-500:]}")


CASES = [("is new", 0, "runs the new system"), ("refuses", 1, "too large"), ("is old", 1, "flash.sh once"), ("finds damage", 1, "keeps its old system"),
         ("disappears", 1, "keeps its old system"), ("goes back", 1, "still runs the old system")]
with ThreadPoolExecutor() as pool: results = list(pool.map(run, CASES))
for _, line in results: print(line)
sys.exit(not all(good for good, _ in results))
