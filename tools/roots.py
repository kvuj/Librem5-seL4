#!/usr/bin/env python3
"""Update the certificates that the system trusts, from Mozilla's list (as curl.se publishes it):

    python3 tools/roots.py             # downloads the list
    python3 tools/roots.py some.pem    # or takes a file

A build never downloads anything; it uses src/roots/mozilla.bin. What has changed is seen in mozilla.txt.
Only keys that src/cert.rs knows are taken: RSA (as its modulus), P-256 and P-384 (as 4, x, y).
For each root: the lengths of name and key, the last valid second (YYYYMMDDhhmmss), name, key."""
import base64, hashlib, os, re, struct, sys, urllib.request

URL = "https://curl.se/ca/cacert.pem"
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../src/roots/mozilla")
RSA = bytes.fromhex("2a864886f70d010101")
EC = bytes.fromhex("2a8648ce3d0201")
CURVES = {bytes.fromhex("2a8648ce3d030107"): 65, bytes.fromhex("2b81040022"): 97}  # P-256, P-384

def take(data):
    """The first element (DER): its kind, its content, and the rest."""
    length, at = data[1], 2
    if length > 127: at += length & 127; length = int.from_bytes(data[2:at], "big")
    assert at + length <= len(data)
    return data[0], data[at:at + length], data[at + length:]

def parts(data):
    while data:
        kind, content, data = take(data)
        yield kind, content

def entry(der):
    """What we keep of a certificate, or None if its key is of another kind."""
    inner = [p for p in parts(take(take(der)[1])[1]) if p[0] != 0xa0]
    _, _, _, valid, (_, name), (_, key) = inner[:6]
    kind, text = list(parts(valid[1]))[1]
    until = int((("20" if text[:2] < b"50" else "19") if kind == 0x17 else "") + text[:-1].decode())
    (_, algorithm), (_, bits) = parts(key)
    kind, *curve = [content for _, content in parts(algorithm)]
    if kind == EC:
        key = bits[1:]
        if CURVES.get(curve[0]) != len(key) or key[0] != 4: return None
    elif kind == RSA:
        (_, key), (_, exponent) = parts(take(bits[1:])[1])
        key = key.lstrip(b"\0")
        if exponent != b"\1\0\1" or len(key) not in (256, 384, 512): return None
    else: return None
    return struct.pack(">HHQ", len(name), len(key), until) + name + key

def certificates(pem):
    return [base64.b64decode(b) for b in re.findall(r"-----BEGIN CERTIFICATE-----(.*?)-----END", pem, re.S)]

def title(der):
    """The last text in the name, usually the common name."""
    name = [p for p in parts(take(take(der)[1])[1]) if p[0] != 0xa0][4][1]
    return [list(parts(take(s)[1]))[1][1].decode(errors="replace") for _, s in parts(name)][-1]

def main():
    if len(sys.argv) > 1: pem = open(sys.argv[1]).read()
    else:
        read = lambda url: urllib.request.urlopen(url, timeout=30).read()
        data = read(URL)
        if hashlib.sha256(data).hexdigest() != read(URL + ".sha256").decode().split()[0]: sys.exit("The list is damaged.")
        pem = data.decode()
    found = [(entry(der), der) for der in certificates(pem)]
    kept = [(e, der) for e, der in found if e]
    if len(kept) < 40: sys.exit(f"Only {len(kept)} certificates: that can not be the whole list.")
    lines = [f"{hashlib.sha256(der).hexdigest()} {title(der)}" for _, der in kept]
    date = re.search(r"as of: (.*)", pem)
    old = set(open(OUT + ".txt").read().splitlines()[1:]) if os.path.exists(OUT + ".txt") else set()
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    open(OUT + ".bin", "wb").write(b"".join(e for e, _ in kept))
    open(OUT + ".txt", "w").write(f"Mozilla's list of {date[1] if date else 'unknown date'}\n" + "\n".join(lines) + "\n")
    print(f"{len(kept)} certificates kept, {len(found) - len(kept)} with other keys left out.")
    if old:
        for line in sorted(set(lines) - old): print("new: ", line[65:])
        for line in sorted(old - set(lines)): print("gone:", line[65:])

if __name__ == "__main__": main()
