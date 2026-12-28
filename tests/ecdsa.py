"""Signatures for tests/ecdsa.rs, by a second, slow and simple implementation:
    python3 tests/ecdsa.py > build/ecdsa_vectors.rs
Curve, key, hash, r, s, and whether it is right."""
import hashlib, random, sys
random.seed(5)
P256 = (0xffffffff00000001000000000000000000000000ffffffffffffffffffffffff, 0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b,
        0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551, 0x6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296, 32)
P384 = (2**384 - 2**128 - 2**96 + 2**32 - 1, 0xb3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef,
        0xffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973, 0xaa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7, 48)

def root(p, a):
    r = pow(a, (p + 1) // 4, p)
    return r if r * r % p == a % p else None

def plus(p, a, b):
    if a is None: return b
    if b is None: return a
    if a[0] == b[0]:
        if (a[1] + b[1]) % p == 0: return None
        m = (3 * a[0] ** 2 - 3) * pow(2 * a[1], -1, p)
    else: m = (b[1] - a[1]) * pow(b[0] - a[0], -1, p)
    x = (m * m - a[0] - b[0]) % p
    return x, (m * (a[0] - x) - a[1]) % p

def times(p, k, a):
    out = None
    while k:
        if k & 1: out = plus(p, out, a)
        a = plus(p, a, a); k >>= 1
    return out

def right(c, q, e, r, s):
    p, b, n, _, _ = c
    if not (0 < r < n and 0 < s < n): return False
    w = pow(s, -1, n); at = plus(p, times(p, e * w % n, start(c)), times(p, r * w % n, q))
    return at is not None and at[0] % n == r

def start(c):
    p, b, n, x, size = c
    y = root(p, (x ** 3 - 3 * x + b) % p); odd = 1 if size == 32 else 1
    return x, y if y & 1 == odd else p - y

out = []
def put(c, name, q, h, r, s, good=None):
    size = c[4]; e = int.from_bytes(h[:size], "big")
    if good is None: good = right(c, q, e, r, s)
    raw = lambda v, n: ", ".join(map(str, v.to_bytes(n, "big")))
    out.append(f"    (&{name}, &[{raw(q[0], size)}, {raw(q[1], size)}], &[{', '.join(map(str, h))}], &[{raw(r, size + 1)}], &[{raw(s, size + 1)}], {str(good).lower()}),")
    return good

for name, c in ("P256", P256), ("P384", P384):
    p, b, n, _, size = c; g = start(c)
    assert g[1] ** 2 % p == (g[0] ** 3 - 3 * g[0] + b) % p and times(p, n, g) is None
    hashes = [hashlib.sha256(b"a").digest(), hashlib.sha384(b"b").digest(), bytes(32), bytes(48), b"\xff" * 48, b"\xff" * 32]
    for d in [1, 2, n - 1, n - 2] + [random.randrange(1, n) for _ in range(6)]:  # keys at and beside the start, too
        q = times(p, d, g)
        for h in hashes:
            e = int.from_bytes(h[:size], "big"); k = random.choice([1, 2, d, random.randrange(1, n)])
            r = times(p, k, g)[0] % n; s = pow(k, -1, n) * (e + r * d) % n
            if s == 0: continue
            assert put(c, name, q, h, r, s)
            assert put(c, name, q, h, r, n - s)
            for bad in (r + 1, s), (r, s ^ 4), (r, 0), (0, s), (r + n, s), (r, s + n), (n, s), (r, n): assert not put(c, name, q, h, *bad)
            assert not put(c, name, q, bytes([h[0] ^ 1]) + h[1:], r, s)
        put(c, name, (q[0], q[1] ^ 1), h, r, s, False)     # not on the curve
        # The sum is the neutral point: e = -r * d.
        r = random.randrange(1, n); h = (-r * d % n).to_bytes(size, "big")
        assert not put(c, name, q, h, r, 5)
    if size == 32: put(c, name, (q[0] + p if q[0] + p < 2**256 else p, q[1]), h, r, s, False)
print("pub static VECTORS: &[(&Curve, &[u8], &[u8], &[u8], &[u8], bool)] = &[\n" + "\n".join(out) + "\n];")
print("pub static HASHES: &[(usize, [u8; 48])] = &[\n" + "\n".join(f"    ({i}, [{', '.join(map(str, hashlib.sha384(bytes(j * 7 & 255 for j in range(i))).digest()))}])," for i in range(0, 400)) + "\n];")
