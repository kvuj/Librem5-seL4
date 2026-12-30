#!/usr/bin/env python3
"""Our kernel (kernel/build.py) on the emulated i.MX8M: thousands of suspends while programs watch their registers.

The firmware (tests/firmware.rs) overwrites all that the phone would lose. The kernel is that of kernel/sdk, or in MICROKIT_SDK."""
import os, re, subprocess, sys, tempfile, time
import firmware

os.chdir(firmware.ROOT)
SDK = os.environ.get("MICROKIT_SDK", os.path.abspath("kernel/sdk"))
SYSTEM = """<system>
    <memory_region name="log" size="0x40000" phys_addr="0x91600000" />
    <protection_domain name="suspender" priority="20" stack_size="0x4000" smc="true"><program_image path="kernel" /><map mr="log" vaddr="0x91600000" perms="rw" /></protection_domain>
    <protection_domain name="worker" priority="10" budget="700" period="1000" stack_size="0x4000"><program_image path="kernel" /><map mr="log" vaddr="0x91600000" perms="rw" /></protection_domain>
    <channel><end pd="suspender" id="1" /><end pd="worker" id="1" /></channel>
</system>"""


def main():
    good = True
    def check(what, got, want):
        nonlocal good
        good &= got == want
        print(("ok   " if got == want else "FAIL ") + what + ("" if got == want else f": got {got}, want {want}"))
    subprocess.run(["cargo", "build", "-q", "--release", "--example", "kernel"], check=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        open(tmp + "/s.system", "w").write(SYSTEM)
        subprocess.run(["third_party/microkit-sdk-2.4.0/bin/microkit", tmp + "/s.system", "--board", "imx8mm_evk", "--config", "debug", "--search-path",
            "target/aarch64-unknown-none/release/examples", "-o", tmp + "/s.img", "-r", tmp + "/r"], check=True, stdout=subprocess.DEVNULL, env={**os.environ, "MICROKIT_SDK": SDK})
        log = lambda: open(tmp + "/log", errors="replace").read() if os.path.exists(tmp + "/log") else ""
        def wait(done, seconds):
            end = time.time() + seconds
            while not done() and time.time() < end and vm.poll() is None: time.sleep(0.02)
        vm = subprocess.Popen(["qemu-system-aarch64", "-M", "imx8mm-evk", "-m", "2G", "-display", "none", "-serial", "null", "-serial", f"file:{tmp}/log", "-monitor", "none",
            "-accel", "tcg", "-qtest", f"unix:{tmp}/t,server,nowait", "-qtest-log", "none", *firmware.options(), "-device", f"loader,file={tmp}/s.img,addr={firmware.SYSTEM:#x},force-raw=on"])
        try:
            wait(lambda: os.path.exists(tmp + "/t"), 5); chip = firmware.Chip(tmp + "/t")
            wait(lambda: chip.news()[0] == 1, 20); time.sleep(1)
            check("it suspends, and waits for the button", chip.news(), [1, 0, 0])
            chip.interrupt(4, 1)  # held: from now on every suspend ends at once
            suspends = lambda: [(int(a), int(b)) for a, b in re.findall(r"suspender: (\d+) suspends, (\d+) reg", log())]
            wait(lambda: len(suspends()) >= 5, 40)
            check("5000 suspends, and no register of the program that asks changed", suspends()[:5], [(1000 * i, 0) for i in range(1, 6)])
            work = re.findall(r"worker: (\d+) rounds, (\d+) reg", log())
            check("nor one of the program that was interrupted", (len(work) >= 4, {b for _, b in work}), (True, {"0"}))
            chip.interrupt(4, 0); wait(lambda: chip.news()[0] == chip.news()[1] + 1, 5); count = chip.news()
            time.sleep(3); check("without the button it stays suspended", chip.news(), count)
            before = len(suspends()); chip.interrupt(4, 1); wait(lambda: len(suspends()) >= before + 2, 20)
            check("after 3 seconds of suspend it goes on", (len(suspends()) >= before + 2, {b for _, b in suspends()}), (True, {0}))
            check("no faults, and it started once", (len(re.findall("FAULT|MON\\|ERROR|assert|panicked", log())), log().count("suspender: ready")), (0, 1))
        finally:
            vm.kill(); vm.wait()
        if not good: print(log()[-2500:])
    return good


if __name__ == "__main__": sys.exit(not main())
