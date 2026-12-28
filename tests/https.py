"""A map server for tests/gui.py: OpenSSL with a certificate of our own, invented tiles and places.
The system trusts only Mozilla's list, so the test's root takes the place of a real one in a copy of the image."""
import json, os, socket, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)) + "/../tools")
import roots

HOST = "10.0.2.2"  # this computer, as QEMU's guests see it

def number(n):
    out = b""
    while n > 127: out += bytes([n & 127 | 128]); n >>= 7
    return out + bytes([n])

def part(field, data): return number(field << 3 | 2) + number(len(data)) + data

def layer(name, kind, tags, points):
    """A layer with one feature: 1 is a point, 3 an area."""
    zigzag = lambda n: number(n * 2 if n >= 0 else -n * 2 - 1)
    path, last = b"\x09", (0, 0)
    for i, (x, y) in enumerate(points):
        if i == 1: path += number((len(points) - 1) << 3 | 2)
        path += zigzag(x - last[0]) + zigzag(y - last[1]); last = (x, y)
    if kind == 3: path += b"\x0f"
    feature = part(2, b"".join(bytes([i, i]) for i in range(len(tags)))) + bytes([24, kind]) + part(4, path)
    keys = b"".join(part(3, k.encode()) for k, _ in tags); values = b"".join(part(4, part(1, v.encode())) for _, v in tags)
    return part(3, part(1, name.encode()) + part(2, feature) + keys + values + b"\x28" + number(4096))

def tile(z, x, y):
    """The west half is water. A city in the middle."""
    return layer("ocean", 3, [], [(0, 0), (2048, 0), (2048, 4096), (0, 4096)]) + layer("place_labels", 1, [("kind", "city"), ("name", f"T{z}-{x}-{y}")], [(2048, 2048)])

def openssl(*args): subprocess.run(["openssl", *args], check=True, stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)

def certificates(folder):
    """A root and a server's certificate. Returns a real entry of the list, and the test's with as many bytes."""
    name = "/C=US/O=Internet Security Research Group/CN=Test Root X1"
    openssl("req", "-x509", "-newkey", "rsa:4096", "-nodes", "-keyout", folder + "/root.key", "-sha256", "-not_before", "20260101000000Z", "-not_after", "20350101000000Z", "-subj", name, "-out", folder + "/root.pem")
    ours = roots.entry(roots.certificates(open(folder + "/root.pem").read())[0])
    data = open("src/roots/mozilla.bin", "rb").read(); at = data.index(b"ISRG Root X1") + 12 + 512 - len(ours)
    assert data[at:at + 4] == ours[:4]
    openssl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", folder + "/server.key", "-subj", "/CN=x", "-out", folder + "/server.csr")
    open(folder + "/ext", "w").write(f"subjectAltName=DNS:{HOST}")
    openssl("x509", "-req", "-sha256", "-in", folder + "/server.csr", "-CA", folder + "/root.pem", "-CAkey", folder + "/root.key", "-extfile", folder + "/ext",
            "-not_before", "20260101000000Z", "-not_after", "20280101000000Z", "-out", folder + "/server.pem")
    return data[at:at + len(ours)], ours

def put(folder, path, data, status="200 OK"):
    file = folder + "/www" + path; os.makedirs(os.path.dirname(file), exist_ok=True)
    open(file, "wb").write(f"HTTP/1.1 {status}\r\nContent-Length: {len(data)}\r\n\r\n".encode() + data)

def serve(folder, question, places):
    """Start it. Returns the program and its port."""
    for z in range(5):
        for x in range(1 << z):
            for y in range(1 << z): put(folder, f"/shortbread_v1/{z}/{x}/{y}.mvt", tile(z, x, y))
    put(folder, "/search?format=json&limit=8&q=" + question, json.dumps(places).encode())
    with socket.socket() as s: s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]
    server = subprocess.Popen(["openssl", "s_server", "-quiet", "-HTTP", "-accept", f"127.0.0.1:{port}", "-cert", folder + "/server.pem", "-key", folder + "/server.key"],
                              cwd=folder + "/www", stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL)
    time.sleep(0.5)
    return server, port
