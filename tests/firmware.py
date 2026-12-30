#!/usr/bin/env python3
"""Check tests/firmware.rs, the firmware for QEMU that can suspend: a small program suspends in place of seL4."""
import os, re, socket, subprocess, sys, tempfile, time

ROOT = os.path.dirname(os.path.abspath(__file__)) + "/.."
NEWS, SYSTEM = 0x91f000, 0x40200000


def build(name, base):
    """A program that runs alone, like our boot loader."""
    out = f"{ROOT}/build/{name}"
    subprocess.run(["rustc", "--edition", "2021", "-O", "--target", "aarch64-unknown-none", "--crate-type", "bin", "-Cpanic=abort",
        "-Crelocation-model=static", "-Ctarget-cpu=cortex-a53", "-Clink-arg=-Tpd.ld", f"-Clink-arg=--defsym=BASE={base:#x}",
        f"tests/{name}.rs", "-o", out], check=True, cwd=ROOT)
    return out


def options():
    """For QEMU, in place of -kernel. What it shall start must be at SYSTEM."""
    return ["-device", f"loader,file={build('firmware', 0x910000)},cpu-num=0"]


class Chip:
    """Interrupts and memory from outside, over QEMU's test socket."""
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX); self.socket.connect(path)
    def ask(self, line):
        self.socket.sendall(line.encode() + b"\n"); answer = b""
        while not answer.endswith(b"\n"): answer += self.socket.recv(99)
        assert answer.startswith(b"OK"), answer
        return answer.split()[1:]
    def interrupt(self, number, level): self.ask(f"set_irq_in /machine/soc/gic unnamed-gpio-in {number} {level}")
    def news(self): return [int(self.ask(f"readl {NEWS + 4 * i:#x}")[0], 16) for i in range(3)]


def main():
    good = True
    def check(what, got, want):
        nonlocal good
        good &= got == want
        print(("ok   " if got == want else "FAIL ") + what + ("" if got == want else f": got {got}, want {want}"))
    def wait(done):
        end = time.time() + 10
        while not done() and time.time() < end: time.sleep(0.02)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        log = lambda: open(tmp + "/log", errors="replace").read() if os.path.exists(tmp + "/log") else ""
        vm = subprocess.Popen(["qemu-system-aarch64", "-M", "imx8mm-evk", "-m", "2G", "-display", "none", "-serial", "null", "-serial", f"file:{tmp}/log",
            "-monitor", "none", "-accel", "tcg", "-qtest", f"unix:{tmp}/t,server,nowait", "-qtest-log", "none", *options(),
            "-device", f"loader,file={build('firmware_check', SYSTEM)}"])
        try:
            wait(lambda: os.path.exists(tmp + "/t")); chip = Chip(tmp + "/t")
            wait(lambda: chip.news()[0] == 1); time.sleep(0.3)
            check("it starts the system, and it suspends", (log().split("\n")[0], chip.news()), ("started", [1, 0, 0]))
            check("only the first processor is on (0), and so their group", re.findall("processors (.*)", log()), ["0 1 0"])
            check("wrong calls are refused", re.findall("unknown call.*", log()), ["unknown call -1, wrong address -9"])
            chip.interrupt(5, 1); time.sleep(0.5)
            check("another interrupt does not wake it", chip.news(), [1, 0, 0])
            chip.interrupt(5, 0); chip.interrupt(4, 1); wait(lambda: "still there" in log())
            check("the button does", chip.news()[1:], [1, 0])
            check("it comes back as on the phone", re.findall("awake: (.*)", log()), ["value 0x77, level 2, MMU 0, floating point off"])
            check("the memory is kept", re.findall("memory (.*)", log()), ["kept"])
            check("no register is", re.findall("still there:(.*)", log()), ["."])
            chip.interrupt(4, 0); wait(lambda: log().count("started") == 2)
            check("it can restart", (log().count("started"), "not restarted" in log()), (2, False))
        finally:
            vm.kill(); vm.wait()
        if not good: print(log()[-2000:])
    return good


if __name__ == "__main__": sys.exit(not main())
