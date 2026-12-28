#!/usr/bin/env python3
"""Work with a copy of the phone's boot area, made in PureOS (README.md).

  bootarea.py uboot COPY OUTPUT          take Purism's boot loader out of it
  bootarea.py rust COPY boot.elf OUTPUT  the same, with our loader as last stage

The file has two parts: Purism's first stage (memory setup), and a container
with the power firmware ("atf") and U-Boot ("uboot"). Only U-Boot is replaced.
Python standard library only."""
import struct, sys

FILE, LENGTH = 0x42 * 512, 0x1000 * 512  # as in Purism's flash script
CONTAINER = 0x300 * 512 - FILE           # CONFIG_SYS_MMCSD_RAW_MODE_U_BOOT_SECTOR
BASE = 0x40200000                        # where the first stage puts U-Boot


def flat(elf):
    """The memory contents that a loader for ELF files would make."""
    assert elf[:4] == b"\x7fELF"
    entry, table = struct.unpack_from("<QQ", elf, 24)
    count = struct.unpack_from("<H", elf, 56)[0]
    out = bytearray()
    for i in range(count):
        kind, _, offset, address, _, in_file, in_memory = struct.unpack_from("<IIQQQQQ", elf, table + i * 56)
        if kind == 1 and in_memory:
            at = address - BASE
            out.extend(bytes(max(0, at + in_memory - len(out))))
            out[at:at + in_file] = elf[offset:offset + in_file]
    assert entry == BASE, f"starts at {entry:#x}"
    return bytes(out)


def properties(tree):
    """All properties of a device tree: (path, name) -> (position, length)."""
    magic, _, struct_at, strings = struct.unpack_from(">4I", tree)
    if magic != 0xD00DFEED:
        sys.exit("This copy has no boot loader where Purism's is.")
    at, path, found = struct_at, [], {}
    while True:
        token = struct.unpack_from(">I", tree, at)[0]
        at += 4
        if token == 1:
            end = tree.index(b"\0", at)
            path.append(tree[at:end].decode())
            at = (end + 4) & ~3
        elif token == 2:
            path.pop()
        elif token == 3:
            length, name = struct.unpack_from(">II", tree, at)
            name = tree[strings + name:tree.index(b"\0", strings + name)].decode()
            found["/".join(path), name] = (at + 8, length)
            at = (at + 8 + length + 3) & ~3
        elif token == 9:
            return found


def replace(image, loader):
    image = bytearray(image)
    tree = bytes(image[CONTAINER:])
    found = properties(tree)
    number = lambda path, name: struct.unpack_from(">I", tree, found[path, name][0])[0]
    path = "/images/uboot"
    if ("/images/atf", "data-size") not in found or number(path, "load") != BASE:
        sys.exit("The container does not look like Purism's.")
    if any(p.startswith(path + "/hash") for p, _ in found):
        sys.exit("U-Boot has a checksum here; this tool does not handle that.")
    old = number(path, "data-size")
    if (path, "data-position") in found:
        at = number(path, "data-position")
    else:
        at = number(path, "data-offset") + ((struct.unpack_from(">I", tree, 4)[0] + 3) & ~3)
    if len(loader) > old or CONTAINER + at + old > len(image):
        sys.exit("No room for the loader.")
    image[CONTAINER + at:CONTAINER + at + old] = loader.ljust(old, b"\0")
    struct.pack_into(">I", image, CONTAINER + found[path, "data-size"][0], len(loader))
    return bytes(image)


def main():
    what, copy, *rest = sys.argv[1:]
    data = open(copy, "rb").read()
    image = data[FILE:FILE + LENGTH]
    if len(image) < LENGTH:
        sys.exit("The copy is too short: 4 MB are needed.")
    properties(image[CONTAINER:])  # is it there at all?
    if what == "rust":
        image = replace(image, flat(open(rest[0], "rb").read()))
    open(rest[-1], "wb").write(image)


if __name__ == "__main__":
    main()
