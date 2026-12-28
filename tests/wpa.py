#!/usr/bin/env python3
"""Writes a handshake as an access point would do it, with Python's and OpenSSL's cryptography and
none of ours: the messages, and what a phone must answer. tests/wpa.rs compares."""
import hashlib, hmac, struct, subprocess, sys

NAME, PASSWORD = b"Test network", b"correct horse 42"
OWN, OTHER = bytes.fromhex("020304050607"), bytes.fromhex("0a0b0c0d0e0f")
CHOSEN = bytes.fromhex("30140100000fac040100000fac040100000fac020000")
CHOSEN_PMF = CHOSEN[:20] + b"\x80\0"
pmk = hashlib.pbkdf2_hmac("sha1", PASSWORD, NAME, 4096, 32)
mac = lambda key, *parts: hmac.new(key, b"".join(parts), "sha1").digest()

def wrap(key, data):
    data += b"\xdd" + bytes(-(len(data) + 1) % 8) if len(data) % 8 else b""
    # RFC 3394, with OpenSSL's AES.
    aes = lambda block: subprocess.run(["openssl", "enc", "-aes-128-ecb", "-nopad", "-K", key.hex()], input=block, capture_output=True, check=True).stdout
    a, r = b"\xa6" * 8, [data[i:i + 8] for i in range(0, len(data), 8)]
    for step in range(1, 6 * len(r) + 1):
        i = (step - 1) % len(r); b = aes(a + r[i])
        a, r[i] = bytes(x ^ y for x, y in zip(b, struct.pack(">Q", step))), b[8:]
    return a + b"".join(r)

def message(info, counter, nonce=bytes(32), rsc=bytes(8), data=b"", kck=None, version=2):
    body = struct.pack(">BHHQ", 2, info, 16, counter) + nonce + bytes(16) + rsc + bytes(8) + bytes(16) + struct.pack(">H", len(data)) + data
    whole = bytearray(struct.pack(">BBH", version, 3, len(body)) + body)
    if kck: whole[81:97] = mac(kck, bytes(whole))[:16]
    return bytes(whole)

time = 123456789
anonce = bytes((i * 7 + 1) & 255 for i in range(32))
snonce = (mac(pmk, OWN, struct.pack(">Q", time), anonce, b"\0") + mac(pmk, OWN, struct.pack(">Q", time), anonce, b"\1"))[:32]
seed = min(OWN, OTHER) + max(OWN, OTHER) + min(anonce, snonce) + max(anonce, snonce)
ptk = b"".join(mac(pmk, b"Pairwise key expansion\0", seed, bytes([i])) for i in range(4))[:48]
kck, kek, tk = ptk[:16], ptk[16:32], ptk[32:]
gtk, gtk2 = bytes(range(16)), bytes(range(100, 132))
kde = lambda number, key: b"\xdd" + bytes([len(key) + 6]) + bytes.fromhex("000fac01") + bytes([number, 0]) + key
beacon = bytes.fromhex("30180100000fac040100000fac040200000fac02000fac060000")
# With PMF: possible, with the count of known keys and the cipher; and its key.
beacon_pmf = bytes.fromhex("301e0100000fac040100000fac040200000fac02000fac0880000000000fac06")
igtk, igtk2 = bytes(range(50, 66)), bytes(range(70, 86))
pmf = lambda number, count, key: b"\xdd\x1c" + bytes.fromhex("000fac09") + bytes([number, 0]) + count + key
out = {
    "KEY": pmk, "CHOSEN": CHOSEN, "TK": tk,
    "FIRST": message(0x008a, 5, anonce),
    "SECOND": message(0x010a, 5, snonce, data=CHOSEN, kck=kck, version=1).replace(struct.pack(">HQ", 16, 5), struct.pack(">HQ", 0, 5)),
    "THIRD": message(0x13ca, 6, anonce, bytes([9, 8, 7, 6, 5, 4, 0, 0]), wrap(kek, beacon + kde(1, gtk)), kck),
    "FOURTH": None,
    "WEAKER": message(0x13ca, 6, anonce, bytes(8), wrap(kek, bytes.fromhex("30140100000fac020100000fac040100000fac020000") + kde(1, gtk)), kck),
    "GROUP": message(0x1382, 7, bytes(32), bytes([1] + [0] * 7), wrap(kek, kde(2, gtk2)), kck),
    "GROUP_ANSWER": None,
    "CHOSEN_PMF": CHOSEN_PMF, "SECOND_PMF": None,
    "THIRD_PMF": message(0x13ca, 6, anonce, bytes(8), wrap(kek, beacon_pmf + kde(1, gtk) + pmf(4, bytes([1, 2, 3, 4, 5, 6]), igtk)), kck),
    "GROUP_PMF": message(0x1382, 7, bytes(32), bytes(8), wrap(kek, kde(2, gtk2[:16]) + pmf(5, bytes(6), igtk2)), kck),
}
def ours(info, counter, nonce=bytes(32), data=b""):
    body = struct.pack(">BHHQ", 2, info, 0, counter) + nonce + bytes(48) + struct.pack(">H", len(data)) + data
    whole = bytearray(struct.pack(">BBH", 1, 3, len(body)) + body); whole[81:97] = mac(kck, bytes(whole))[:16]
    return bytes(whole)
out["SECOND"], out["FOURTH"], out["GROUP_ANSWER"] = ours(0x010a, 5, snonce, CHOSEN), ours(0x030a, 6), ours(0x0302, 7)
out["SECOND_PMF"] = ours(0x010a, 5, snonce, CHOSEN_PMF)
# The same with the ciphers of WPA3: its key comes from sae.rs, here it is any number.
key3 = bytes(range(200, 232))
mac256 = lambda key, *parts: hmac.new(key, b"".join(parts), "sha256").digest()
def cmac(key, data):
    return bytes.fromhex(subprocess.run(["openssl", "mac", "-cipher", "AES-128-CBC", "-macopt", "hexkey:" + key.hex(), "-in", "-", "CMAC"], input=data, capture_output=True, check=True).stdout.decode())
def check3(whole, key): whole = bytearray(whole); whole[81:97] = bytes(16); whole[81:97] = cmac(key, bytes(whole)); return bytes(whole)
def version0(whole): return whole[:5] + struct.pack(">H", struct.unpack(">H", whole[5:7])[0] & ~7) + whole[7:]
snonce3 = (mac(key3, OWN, struct.pack(">Q", time), anonce, b"\0") + mac(key3, OWN, struct.pack(">Q", time), anonce, b"\1"))[:32]
seed3 = min(OWN, OTHER) + max(OWN, OTHER) + min(anonce, snonce3) + max(anonce, snonce3)
ptk3 = b"".join(mac256(key3, struct.pack("<H", i), b"Pairwise key expansion", seed3, struct.pack("<H", 384)) for i in (1, 2))[:48]
kck3, kek3, tk3 = ptk3[:16], ptk3[16:32], ptk3[32:]
chosen3 = CHOSEN[:19] + b"\x08\xc0\0"
beacon3 = bytes.fromhex("301a0100000fac040100000fac040100000fac08c0000000000fac06")
both = bytes.fromhex("301e0100000fac040100000fac040200000fac02000fac0880000000000fac06")  # WPA2 and WPA3
out["THIRD_BOTH"] = message(0x13ca, 6, anonce, bytes(8), wrap(kek, both + kde(1, gtk) + pmf(4, bytes(6), igtk)), kck)
out |= {
    "KEY3": key3, "CHOSEN3": chosen3, "TK3": tk3, "FIRST3": version0(message(0x0088, 5, anonce)),
    "SECOND3": check3(version0(ours(0x010a, 5, snonce3, chosen3)), kck3), "FOURTH3": check3(version0(ours(0x030a, 6)), kck3),
    "THIRD3": check3(message(0x13c8, 6, anonce, bytes(8), wrap(kek3, beacon3 + kde(1, gtk) + pmf(4, bytes(6), igtk))), kck3),
    "THIRD3_BOTH": check3(message(0x13c8, 6, anonce, bytes(8), wrap(kek3, both + kde(1, gtk) + pmf(4, bytes(6), igtk))), kck3),
    "THIRD3_WEAKER": check3(message(0x13c8, 6, anonce, bytes(8), wrap(kek3, bytes.fromhex("30140100000fac040100000fac040100000fac028000") + kde(1, gtk) + pmf(4, bytes(6), igtk))), kck3),
    "GROUP3": check3(message(0x1380, 7, bytes(32), bytes(8), wrap(kek3, kde(2, gtk2[:16]) + pmf(5, bytes(6), igtk2))), kck3),
    "GROUP_ANSWER3": check3(version0(ours(0x0302, 7)), kck3),
    "CMAC": b"".join(cmac(key3[:16], bytes(range(n))) for n in range(1, 40)),
}
print("// Made by tests/wpa.py")
for name, data in out.items(): print(f"pub const {name}: &[u8] = &[{', '.join(map(str, data))}];")
