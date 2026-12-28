#!/usr/bin/env python3
"""Write a disk image for an SD card or the phone's storage.

First partition: FAT16 with boot.scr and loader.img, for U-Boot. Second: 1 GB for
the user's files, which starts where the image ends, so that writing a new image
keeps them. The first block also says where loader.img is, for our own boot loader
(see `layout` in src/emmc.rs). Usage: sdimage.py OUTPUT.img LOADER.img BOOT.cmd
Python standard library only, so it needs no root and no extra tools."""
import struct, sys, zlib

SECTOR = 512
START = 4 * 2048        # the partition is at 4 MiB, behind the place of U-Boot's settings,
SECTORS = 61 * 2048     # and is 61 MiB
FILES = 1024 * 2048     # the second one: 1 GiB
CLUSTER = 4 * SECTOR
RESERVED, ROOT_ENTRIES = 4, 512
FAT_SECTORS = 128       # 32768 entries, enough for every cluster
DATE = (2026 - 1980) << 9 | 1 << 5 | 1


def boot_script(text):
    """U-Boot script image, the same as `mkimage -T script`."""
    body = struct.pack(">II", len(text), 0) + text
    def header(crc):
        return struct.pack(">7I4B32s", 0x27051956, crc, 0, len(body), 0, 0,
                           zlib.crc32(body), 5, 22, 6, 0, b"seL4")
    return header(zlib.crc32(header(0))) + body


def fat16(files):
    boot = struct.pack("<3s8sHBHBHHBHHHII", b"\xeb\x3c\x90", b"MSDOS5.0", SECTOR,
        CLUSTER // SECTOR, RESERVED, 2, ROOT_ENTRIES, 0, 0xF8, FAT_SECTORS,
        63, 255, START, SECTORS)
    boot += struct.pack("<BBBI11s8s", 0x80, 0, 0x29, 0x5E1405, b"SEL4       ", b"FAT16   ")
    boot = boot.ljust(510, b"\0") + b"\x55\xaa"

    fat, data = [0xFFF8, 0xFFFF], bytearray()
    root = struct.pack("<11sB10xHHHI", b"SEL4       ", 8, 0, DATE, 0, 0)
    for name, content in files:
        first, count = len(fat), -(-len(content) // CLUSTER)
        fat += [first + i + 1 for i in range(count - 1)] + [0xFFFF]
        data += content.ljust(count * CLUSTER, b"\0")
        base, ext = name.upper().split(".")
        short = (base.ljust(8) + ext.ljust(3)).encode()
        assert len(short) == 11
        root += struct.pack("<11sB10xHHHI", short, 0x20, 0, DATE, first, len(content))

    table = struct.pack(f"<{len(fat)}H", *fat).ljust(FAT_SECTORS * SECTOR, b"\0")
    volume = boot.ljust(RESERVED * SECTOR, b"\0") + table * 2
    volume += root.ljust(ROOT_ENTRIES * 32, b"\0") + data
    assert len(volume) <= SECTORS * SECTOR, "files do not fit"
    return volume.ljust(SECTORS * SECTOR, b"\0")


def partition(flag, kind, start, count):
    return struct.pack("<B3sB3sII", flag, b"\xfe\xff\xff", kind, b"\xfe\xff\xff", start, count)


out, loader, script = sys.argv[1:]
system = open(loader, "rb").read()
volume = fat16([("boot.scr", boot_script(open(script, "rb").read())), ("loader.img", system)])
at = volume.index(system)
assert at % SECTOR == 0
about = b"L5OSdisk" + struct.pack("<III", START + at // SECTOR, len(system), zlib.crc32(system))
mbr = (b"\0" * 400 + about).ljust(440, b"\0") + struct.pack("<IH", 0x5E1405, 0)
mbr += partition(0x80, 0x0E, START, SECTORS) + partition(0, 0x7F, START + SECTORS, FILES)
mbr = mbr.ljust(510, b"\0") + b"\x55\xaa"
with open(out, "wb") as f:
    f.write(mbr.ljust(START * SECTOR, b"\0") + volume)
