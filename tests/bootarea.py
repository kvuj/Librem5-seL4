#!/usr/bin/env python3
"""flash.sh and tools/bootarea.py, on a made-up boot area and with a fake uuu."""
import os, struct, subprocess, sys, tempfile, shutil

ROOT = os.path.dirname(os.path.abspath(__file__)) + "/.."
sys.path.insert(0, ROOT + "/tools")
import bootarea

UBOOT, ATF, FDT = b"U" * 700_000, b"A" * 40_000, b"D" * 50_000


def tree(position=True, checksum=False, load=0x40200000):
    """A container like mkimage makes it, with the contents behind the tree."""
    strings, body = b"", b""
    def prop(name, value):
        nonlocal strings, body
        body += struct.pack(">III", 3, len(value), len(strings)) + value + bytes(-len(value) % 4)
        strings += name.encode() + b"\0"
    def node(name):
        nonlocal body
        body += struct.pack(">I", 1) + name.encode() + bytes(4 - len(name) % 4)
    number = lambda v: struct.pack(">I", v)
    node(""); prop("description", b"Configuration to load ATF before U-Boot\0"); node("images")
    at = 0x3000 if position else 0
    for name, data, where in (("uboot", UBOOT, load), ("fdt-1", FDT, 0), ("atf", ATF, 0x910000)):
        node(name); prop("data-size", number(len(data))); prop("data-position" if position else "data-offset", number(at)); prop("load", number(where))
        if checksum: node("hash-1"); prop("algo", b"sha1\0"); body += number(2)
        body += number(2); at += len(data) + (-len(data) % 4)
    body += number(2) * 2 + number(9)
    head = struct.pack(">10I", 0xD00DFEED, 56 + len(body) + len(strings), 56, 56 + len(body), 40, 17, 16, 0, len(strings), len(body))
    out = head + bytes(16) + body + strings
    out = out.ljust(0x3000 if position else (len(out) + 3) & ~3, b"\0")
    for data in (UBOOT, FDT, ATF): out += data + bytes(-len(data) % 4)
    return out


def area(container):
    """4 MB as copied from the phone. The first stage is random, so changes are seen."""
    data = bytearray(os.urandom(4 << 20))
    data[0x300 * 512:0x300 * 512 + len(container)] = container
    return bytes(data)


ok = True
def check(what, got, want=True):
    global ok
    ok &= got == want
    print("ok   " if got == want else "FAIL ", what, "" if got == want else f": got {str(got)[:300]}, want {str(want)[:300]}")

def refused(image, loader):
    try: bootarea.replace(image, loader)
    except SystemExit: return True
    return False


tmp = tempfile.mkdtemp()
cut = lambda data: data[bootarea.FILE:bootarea.FILE + bootarea.LENGTH]
loader = os.urandom(9_001)
for position in (True, False):
    old = cut(area(tree(position))); new = bootarea.replace(old, loader)
    at = old.index(UBOOT)
    changed = [i for i in range(0, len(old)) if old[i] != new[i] and not at <= i < at + len(UBOOT)]
    size = bootarea.CONTAINER + bootarea.properties(old[bootarea.CONTAINER:])["/images/uboot", "data-size"][0]
    name = "position" if position else "offset"
    check(f"{name}: our loader is in U-Boot's place", new[at:at + len(UBOOT)], loader.ljust(len(UBOOT), b"\0"))
    check(f"{name}: else only the size changes", (len(new), set(changed) <= set(range(size, size + 4)), new[size:size + 4]), (len(old), True, struct.pack(">I", 9_001)))
check("a container with checksums is refused", refused(cut(area(tree(checksum=True))), loader))
check("another load address is refused", refused(cut(area(tree(load=0x40000000))), loader))
check("a loader that is too large is refused", refused(cut(area(tree())), bytes(len(UBOOT) + 1)))
check("a copy without a boot loader is refused", refused(bytes(bootarea.LENGTH), loader))

# The script, in a copy of the project's folder, with a uuu that only notes its call,
# and a sudo that only starts it.
os.makedirs(tmp + "/build/boot/aarch64-unknown-none/release"); os.makedirs(tmp + "/bin"); os.makedirs(tmp + "/backup")
shutil.copy(ROOT + "/flash.sh", tmp); shutil.copytree(ROOT + "/tools", tmp + "/tools")
elf = struct.pack("<4s12xHHIQQQIHHHHHH", b"\x7fELF", 2, 183, 1, 0x40200000, 64, 0, 0, 64, 56, 1, 0, 0, 0)
elf += struct.pack("<IIQQQQQQ", 1, 5, 120, 0x40200000, 0x40200000, len(loader), len(loader), 4) + loader
open(tmp + "/build/boot/aarch64-unknown-none/release/boot", "wb").write(elf)
open(tmp + "/bin/uuu", "w").write('#!/bin/sh\necho "$@" > called\n'); os.chmod(tmp + "/bin/uuu", 0o755)
open(tmp + "/bin/sudo", "w").write('#!/bin/sh\nexec "$@"\n'); os.chmod(tmp + "/bin/sudo", 0o755)
def flash(answer):
    if os.path.exists(tmp + "/called"): os.remove(tmp + "/called")
    env = dict(os.environ, PATH=tmp + "/bin:" + os.environ["PATH"])
    run = subprocess.run([tmp + "/flash.sh"], input=answer, env=env, capture_output=True, text=True)
    return run.returncode, os.path.exists(tmp + "/called")

check("script: without a copy of the boot area it stops", flash("erase\n"), (1, False))
data = area(tree()); open(tmp + "/backup/boot0.img", "wb").write(data)
check("script: without the image it stops", flash("erase\n"), (1, False))
open(tmp + "/build/librem5-sel4.img", "wb").write(b"image")
for answer in ("", "\n", "yes\n", "ERASE\n"):
    check(f"script: {answer!r} is not a yes", flash(answer), (1, False))
def steps():
    lines = open(tmp + "/build/flash.lst").read().splitlines()
    files = {w for line in lines for a, w in zip(line.split(), line.split()[1:]) if a == "-f"} | {lines[-3].split()[-1]}
    return lines, all(os.path.exists(tmp + "/build/" + f) for f in files)
check("script: it goes ahead", flash("erase\n"), (0, True))
lines, exist = steps()
check("script: every file it names is there", exist)
check("script: ours is written, and nothing else", ([l for l in lines if "FB: download" in l], open(tmp + "/build/rust.imx", "rb").read()), (["FB: download -f rust.imx"], bootarea.replace(cut(data), loader)))
check("script: Purism's runs from USB, as it was", ("SDP: boot -f uboot.imx" in lines, open(tmp + "/build/uboot.imx", "rb").read()), (True, cut(data)))
check("script: the boot area is written before the storage", lines.index("FB: ucmd mmc write 0x43000000 0x42 0x1000") < lines.index("FB: flash -raw2sparse all librem5-sel4.img"))
check("script: files are kept", any("0x20800" in l for l in lines), False)
check("script: files are erased if asked", (flash("erase files\n"), [l for l in steps()[0] if l not in lines]), ((0, True), ["FB: ucmd mmc write 0x43000000 0x20800 0x10"]))
fresh = steps()[0]
check("script: with the storage chosen, before the system", fresh.index("FB: ucmd mmc dev 0 0") < fresh.index("FB: ucmd mmc write 0x43000000 0x20800 0x10") < fresh.index("FB: flash -raw2sparse all librem5-sel4.img"))
shutil.rmtree(tmp)
sys.exit(not ok)
