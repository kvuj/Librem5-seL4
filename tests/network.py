"""A modem with a phone network around it, for tests: it answers AT commands at a Unix socket of QEMU, and the test says
what happens in the network. Sources: 3GPP TS 27.007, 27.005, 23.040. Nothing here is from src/modem.rs or src/sms.rs."""
import re, socket, threading, time

LETTERS = "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞ\x1bÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà"
SECOND = {0x14: "^", 0x28: "{", 0x29: "}", 0x2f: "\\", 0x3c: "[", 0x3d: "~", 0x3e: "]", 0x40: "|", 0x65: "€"}


def pack(codes):
    bits = sum(code << 7 * i for i, code in enumerate(codes))
    return bits.to_bytes((len(codes) * 7 + 7) // 8, "little")


def address(number):
    digits = number.lstrip("+"); padded = digits + "F" * (len(digits) % 2)
    return bytes([len(digits), 0x91 if number[0] == "+" else 0x81]) + bytes(int(padded[i + 1] + padded[i], 16) for i in range(0, len(padded), 2))


def pdus(number, text, when="26122923595504"):
    """A text as it arrives, in as many parts as it needs."""
    if all(c in LETTERS for c in text):
        parts = [text] if len(text) <= 160 else [text[i:i + 153] for i in range(0, len(text), 153)]
        coded = [(0, len(p), lambda head, p=p: pack([0] * (7 if head else 0) + [LETTERS.index(c) for c in p])) for p in parts]
    else:
        parts = [text] if len(text) <= 70 else [text[i:i + 67] for i in range(0, len(text), 67)]
        coded = [(8, len(p.encode("utf-16-be")), lambda head, p=p: head + p.encode("utf-16-be")) for p in parts]
    time_ = bytes(int(when[i + 1] + when[i], 16) for i in range(0, 14, 2))
    for i, (kind, count, body) in enumerate(coded):
        head = bytes([5, 0, 3, 0x42, len(parts), i + 1]) if len(parts) > 1 else b""
        data = bytearray(body(head))
        if head: data[:6] = head; count += 7 if kind == 0 else 6
        yield (bytes([0, 0x44 if head else 0x04]) + address(number) + bytes([0, kind]) + time_ + bytes([count]) + bytes(data)).hex().upper()


def understand(pdu):
    """A message that the phone sends: to whom, the text, and which part (or None)."""
    data = bytes.fromhex(pdu); assert data[0] == 0 and data[1] & 3 == 1, pdu
    digits = data[3]; end = 5 + (digits + 1) // 2
    number = ("+" if data[4] == 0x91 else "") + "".join(f"{b & 15:x}{b >> 4:x}" for b in data[5:end])[:digits]
    assert data[end:end + 2] == b"\0\0", pdu
    count, body = data[end + 2], data[end + 3:]
    assert len(body) == (count * 7 + 7) // 8, pdu
    bits = int.from_bytes(body, "little"); codes = [bits >> 7 * i & 127 for i in range(count)]
    part = tuple(body[3:6]) if data[1] & 0x40 else None
    text, second = "", False
    for code in codes[7 if part else 0:]:
        if second: text += SECOND[code]; second = False
        elif code == 27: second = True
        else: text += LETTERS[code]
    return number, text, part


class Network:
    def __init__(self, path, pin=None, end=15):
        self.heard, self.sent, self.stored, self.call, self.tones = [], [], {}, None, ""  # call: direction, state, number
        self.pin, self.tries, self.registered, self.operator, self.signal = pin, 3, True, "Test Mobile", 22
        self.answers = True  # the other end does, one second after a call
        until = time.time() + end
        while True:
            try: self.socket = socket.socket(socket.AF_UNIX); self.socket.connect(path); break
            except OSError:
                if time.time() > until: raise
                time.sleep(0.1)
        threading.Thread(target=self.listen, daemon=True).start()

    def say(self, *lines): self.socket.sendall("".join(f"\r\n{line}\r\n" for line in lines).encode())

    def ring(self, number):
        self.call = [1, 4, number]; self.say("RING", f'+CLIP: "{number}",145,,,,0')

    def hang_up(self): self.call = None; self.say("NO CARRIER")

    def message(self, number, text):
        for pdu in pdus(number, text): self.store(pdu)

    def store(self, pdu):
        place = next(i for i in range(99) if i not in self.stored); self.stored[place] = pdu; self.say(f'+CMTI: "ME",{place}')

    def listen(self):
        data, body = b"", False
        while True:
            try: new = self.socket.recv(4096)
            except OSError: return
            if not new: return
            data += new
            while True:
                end = b"\x1a" if body else b"\r"
                if end not in data: break
                line, data = data.split(end, 1); line = line.decode()
                if body: body = False; self.sent.append(understand(line)); self.say("+CMGS: 1", "OK"); continue
                self.heard.append(line)
                if line.startswith("AT+CMGS="): body = True; self.socket.sendall(b"\r\n> "); continue
                self.say(*self.answer(line))

    def answer(self, line):
        locked = self.pin is not None
        if line == "AT+CPIN?": return ["+CPIN: " + ("READY" if not locked else "SIM PIN" if self.tries else "SIM PUK"), "OK"]
        if m := re.fullmatch(r'AT\+CPIN="(\d+)"', line):
            if m[1] == self.pin: self.pin = None; return ["OK"]
            self.tries -= 1; return ["+CME ERROR: 16"]
        if line in ("ATE0", "AT+CMEE=1"): return ["OK"]
        if locked: return ["+CME ERROR: 11"]
        if line == "AT+CREG?": return [f"+CREG: 0,{1 if self.registered else 2}", "OK"]
        if line == "AT+CEREG?": return ["ERROR"]
        if line == "AT+COPS?": return [f'+COPS: 0,0,"{self.operator}",7', "OK"]
        if line == "AT+CSQ": return [f"+CSQ: {self.signal},99", "OK"]
        if line == "AT+CMGL=4": return [x for place, pdu in sorted(self.stored.items()) for x in (f"+CMGL: {place},1,,{len(pdu) // 2 - 1}", pdu)] + ["OK"]
        if m := re.fullmatch(r"AT\+CMGD=(\d+)", line): return ["OK"] if self.stored.pop(int(m[1]), None) else ["+CMS ERROR: 321"]
        if line == "AT+CLCC": return ([f'+CLCC: 1,{self.call[0]},{self.call[1]},0,0,"{self.call[2]}",145'] if self.call else []) + ["OK"]
        if m := re.fullmatch(r"ATD([\d+*#]+);", line):
            self.call = [0, 2, m[1]]
            def go():
                time.sleep(1.2)
                if self.call: self.call[1] = 3
                time.sleep(1.2)
                if self.call and self.answers: self.call[1] = 0
            threading.Thread(target=go, daemon=True).start(); return ["OK"]
        if line == "ATA" and self.call and self.call[1] == 4: self.call[1] = 0; return ["OK"]
        if line in ("AT+CHUP", "ATH"): self.call = None; return ["OK"]
        if m := re.fullmatch(r"AT\+VTS=([\d*#])", line): self.tones += m[1]; return ["OK"]
        if line in ("AT+CLIP=1", "AT+CMGF=0", "AT+CNMI=2,1,0,0,0", "AT+COPS=3,0"): return ["OK"]
        return ["ERROR"]


if __name__ == "__main__":  # for run-qemu.sh: type what other people do
    import sys
    network = Network(sys.argv[1] if len(sys.argv) > 1 else "build/qemu/modem")
    print("ring, end, or a message from +491701234567")
    for line in sys.stdin:
        line = line.strip()
        if line == "ring": network.ring("+491701234567")
        elif line == "end": network.hang_up()
        elif line: network.message("+491701234567", line)
        print("sent from the phone:", network.sent)
