#!/usr/bin/env python3
"""Our QOI files against a second reader and writer, written only from the specification (qoiformat.org)."""
import os, random, struct, subprocess, sys, tempfile

slot = lambda p: (p[0] * 3 + p[1] * 5 + p[2] * 7 + p[3] * 11) % 64


def read(d):
    magic, w, h, channels, _ = struct.unpack(">4sIIBB", d[:14]); assert magic == b"qoif" and channels == 3
    seen, p, out, i = [(0,) * 4] * 64, (0, 0, 0, 255), [], 14
    while len(out) < w * h:
        b = d[i]; i += 1; run = 1
        if b == 0xfe: p = (*d[i:i + 3], p[3]); i += 3
        elif b == 0xff: p = tuple(d[i:i + 4]); i += 4
        elif b >> 6 == 0: p = seen[b]
        elif b >> 6 == 1: p = tuple((c + d2 - 2) % 256 for c, d2 in zip(p, (b >> 4 & 3, b >> 2 & 3, b & 3))) + (p[3],)
        elif b >> 6 == 2:
            g = (b & 63) - 32; c = d[i]; i += 1
            p = ((p[0] + g + (c >> 4) - 8) % 256, (p[1] + g) % 256, (p[2] + g + (c & 15) - 8) % 256, p[3])
        else: run = (b & 63) + 1
        seen[slot(p)] = p; out += [p] * run
    assert len(out) == w * h and d[i:] == bytes(7) + b"\1", "it does not end where it should"
    return bytes(c for p in out for c in p[:3])


def write(w, h, pixels):
    """Uses each kind of code at random where it is possible, also the ones that ours never chooses."""
    out, seen, last, i = bytearray(struct.pack(">4sIIBB", b"qoif", w, h, 3, 0)), [(0,) * 4] * 64, (0, 0, 0, 255), 0
    while i < len(pixels):
        p = (*pixels[i], 255); can = [bytes([0xfe, *p[:3]]), bytes([0xff, *p])]
        if seen[slot(p)] == p: can.append(bytes([slot(p)]))
        dr, dg, db = ((a - b + 128) % 256 - 128 for a, b in zip(p[:3], last))
        if all(-2 <= x <= 1 for x in (dr, dg, db)): can.append(bytes([0x40 | dr + 2 << 4 | dg + 2 << 2 | db + 2]))
        if -32 <= dg <= 31 and all(-8 <= x - dg <= 7 for x in (dr, db)): can.append(bytes([0x80 | dg + 32, dr - dg + 8 << 4 | db - dg + 8]))
        run = 0
        while p == last and i + run < len(pixels) and pixels[i + run] == pixels[i] and run < 62: run += 1
        if run: run = random.randint(1, run); can = [bytes([0xc0 | run - 1])]
        out += random.choice(can[2:] or can); i += run or 1; seen[slot(p)] = p; last = p
    return bytes(out) + bytes(7) + b"\1"


if __name__ == "__main__":
    os.chdir(os.path.dirname(os.path.abspath(__file__)) + "/..")
    random.seed(5)
    with tempfile.TemporaryDirectory() as folder:
        w, h, pixels, p = 211, 97, [], (9, 9, 9)
        while len(pixels) < w * h:
            by = random.choice((0, 1, 2, 9, 40, 256))
            p = random.choice(pixels[-70:]) if pixels and random.random() < .2 else tuple((c + random.randint(-by, by)) % 256 for c in p)
            pixels += [p] * random.choice((1, 1, 1, 3, 90))
        pixels = pixels[:w * h]
        open(folder + "/other.qoi", "wb").write(write(w, h, pixels))
        subprocess.run(["build/photo-test", "--ignored", "-q"], env={**os.environ, "PHOTOS": folder}, check=True, stdout=subprocess.DEVNULL)
        get = lambda name: open(folder + "/" + name, "rb").read()
        good = (read(get("ours.qoi")) == get("ours.rgb"), get("other.rgb") == bytes(c for p in pixels for c in p))
    print("ok   QOI: another program reads our files, and we read its" if all(good) else f"FAIL QOI: {good}")
    sys.exit(not all(good))
