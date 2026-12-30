#!/usr/bin/env python3
"""Build the seL4 kernel for the phone and for the two machines of the tests, and compare each with the one in the
Microkit SDK. That one comes from another compiler (GCC 15.2), so only what does not depend on that can be the same.

Then it adds our suspend (suspend.c, suspend.S and hooks.patch, which changes seL4's own files) and builds again.

Only needed to change or update the kernel. It uses Microkit's own settings and compiler, so the versions
below are all there is to change for an update; it stops if something of ours does not fit any more. Needs Homebrew's cmake, ninja and python@3.12.

    kernel/build.py            all of that, into kernel/sdk

build.sh uses kernel/sdk: links to the Microkit SDK, and our kernels without debug data. They belong into the repository, so that
only who changes the kernel needs this script."""
import hashlib, os, re, shutil, subprocess, sys
from pathlib import Path

MICROKIT = "2.4.0"
SEL4 = "62e345c240a15671484530b4e6e069ce266c28d7"  # 17.0.0, see Microkit's CHANGES.md
SEL4_DEPS = "0.9.0"
GCC = "arm-gnu-toolchain-12.2.rel1-darwin-arm64-aarch64-none-elf.tar.xz"  # what Microkit names in DEVELOPER.md
GCC_URL = "https://developer.arm.com/-/media/Files/downloads/gnu/12.2.rel1/binrel/" + GCC
GCC_SHA256 = "2434d966d8f170e9a8f6bd412e003b955caf30d9125ba3f51b80039193b029a4"
BOARDS, CONFIG = ["imx8mq_evk", "imx8mm_evk", "qemu_virt_aarch64"], "debug"  # the phone, tests/imx.py, tests/gui.py

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "third_party/kernel"
OFFICIAL = ROOT / f"third_party/microkit-sdk-{MICROKIT}"
OURS = WORK / "out/sdk"
TOOLS = WORK / "gcc/bin"
HOOKS, SOURCES, PLACE = ROOT / "kernel/hooks.patch", ["suspend.c", "suspend.S"], WORK / "seL4/src/arch/arm/64"
PYTHON = WORK / "python/bin/python"


def run(*command, **more): return subprocess.run([str(word) for word in command], check=True, **more)


def fetch():
    WORK.mkdir(parents=True, exist_ok=True)
    if not (WORK / "gcc/bin").exists():
        file = WORK / "gcc.tar.xz"
        if not file.exists(): run("curl", "-fL", "-o", file, GCC_URL)
        if hashlib.sha256(file.read_bytes()).hexdigest() != GCC_SHA256: sys.exit(f"{file} is not the compiler that is expected.")
        (WORK / "gcc").mkdir(exist_ok=True); run("tar", "-xf", file, "-C", WORK / "gcc", "--strip-components", 1)
    if not PYTHON.exists():
        run("python3.12", "-m", "venv", WORK / "python"); run(PYTHON, "-m", "pip", "install", "-q", f"sel4-deps=={SEL4_DEPS}")
    for name, version in ("microkit", MICROKIT), ("seL4", SEL4):
        if not (WORK / name).exists(): run("git", "clone", "-q", f"https://github.com/seL4/{name}.git", WORK / name)
        if name == "seL4": unpatch()
        run("git", "-C", WORK / name, "-c", "advice.detachedHead=false", "checkout", "-q", version)
        changed = run("git", "-C", WORK / name, "status", "--porcelain", capture_output=True, text=True).stdout
        if changed: sys.exit(f"{WORK / name} has changes:\n{changed}")


def unpatch():
    for name in SOURCES: (PLACE / name).unlink(missing_ok=True)
    if run("git", "-C", WORK / "seL4", "diff", "-U2", capture_output=True, text=True).stdout == HOOKS.read_text(): run("git", "-C", WORK / "seL4", "checkout", "-q", ".")


def patch():
    if subprocess.run(["git", "-C", WORK / "seL4", "apply", HOOKS]).returncode: sys.exit(f"{HOOKS} does not fit this seL4, see above.")
    for name in SOURCES: shutil.copy(HOOKS.parent / name, PLACE / name)


def check_registers():
    """A register that seL4 writes and suspend.S does not restore would be lost in suspend."""
    saved = set(re.findall(r"\w+_el[012]\b", (HOOKS.parent / "suspend.S").read_text().split("SYSTEM_SUSPEND", 1)[0])) | {"tcr_el2", "mair_el2", "ttbr0_el2", "sctlr_el2", "fpcr", "fpsr"}
    # Commands or switches, which keep nothing; then what only virtual machines or other processors have.
    other = {"daif", "daifset", "daifclr", "spsel", "oslar_el1", "icc_dir_el1", "icc_eoir1_el1", "icc_sgi1r_el1"} | {f"ich_lr{i}_el2" for i in range(16)} | {"vdisr_el2"}
    code = run(TOOLS / "aarch64-none-elf-objdump", "-d", OURS / f"board/{BOARDS[0]}/{CONFIG}/elf/sel4.elf", capture_output=True, text=True).stdout
    written = {name.lower() for name in re.findall(r"\tmsr\s+(\w+)", code)}
    if lost := written - saved - other: sys.exit("suspend.S does not save these registers, which seL4 writes: " + ", ".join(sorted(lost)))
    print(f"suspend saves all of the {len(written - other)} registers that seL4 writes")


def build():
    """With Microkit's own build script, but only the kernels. All else in our SDK is the official one's."""
    shutil.rmtree(WORK / "out", ignore_errors=True)  # an older build's settings would stay
    shutil.copytree(OFFICIAL, OURS)
    code = f"""
import sys; sys.path.insert(0, "."); from pathlib import Path; import build_sdk as sdk
board, = [b for b in sdk.SUPPORTED_BOARDS if b.name == sys.argv[1]]; config, = [c for c in sdk.SUPPORTED_CONFIGS if c.name == "{CONFIG}"]
out = Path({str(WORK / 'out')!r}); sdk.build_sel4(Path({str(WORK / 'seL4')!r}), Path("tool/microkit"), out / "sdk", out / "build", board, config, False)
"""
    path = os.pathsep.join([str(TOOLS), str(WORK / "python/bin"), "/opt/homebrew/bin", os.environ["PATH"]])
    # Its messages name source files: not with the folders of this computer.
    environment = {**os.environ, "PATH": path, "CFLAGS": f"-ffile-prefix-map={WORK}/="}
    log = lambda board: WORK / f"out/{board}.log"
    running = {board: subprocess.Popen([str(PYTHON), "-c", code, board], cwd=WORK / "microkit", env=environment,
        stdout=open(log(board), "w"), stderr=subprocess.STDOUT) for board in BOARDS}
    failed = [str(log(board)) for board, process in running.items() if process.wait()]
    if failed: sys.exit("It could not be built, see " + ", ".join(failed))


def facts(sdk, board):
    """What two compilers must agree on."""
    place = sdk / f"board/{board}/{CONFIG}"; elf = place / "elf/sel4.elf"
    tool = lambda name, *options: run(TOOLS / f"aarch64-none-elf-{name}", *options, elf, capture_output=True, text=True, errors="replace").stdout
    options = re.search(r"GNU C99 [\d.]+(?: \d+)?(?: \[.*?\])? (-.*)", tool("readelf", "--debug-dump=info"))
    system = re.findall(r"\t((?:msr|mrs|tlbi|dc|ic|smc|hvc|eret|wfi)\b[^\n/]*)", tool("objdump", "-d"))
    parts = re.findall(r"LOAD\s+\w+ (\w+) (\w+) \w+ (\w+)", tool("readelf", "-lW"))
    entry = re.search(r"Entry point.*(0x\w+)", tool("readelf", "-h"))
    found = {"compiler options": options and options[1], "places in memory": parts, "entry": entry and entry[1],
        "system instructions": sorted({re.sub(r"\bx(?:\d+|zr)\b", "xN", " ".join(line.split())) for line in system})}
    for file in "platform_gen.json", "invocations_all.json", "object_sizes.json", "address_space_constants.json", "include/kernel/gen_config.json":
        found[file] = (place / file).read_text()
    return found


def compare():
    good = True
    for board in BOARDS:
        a, b = facts(OFFICIAL, board), facts(OURS, board)
        different = [what for what in a if not a[what] or a[what] != b[what]]
        print(f"{board}: " + (f"differs in {', '.join(different)}" if different else f"agrees with the official kernel in all {len(a)} points"))
        good &= not different
    return good


def install():
    """The SDK that build.sh uses: all but the kernels are links to the official one."""
    place = ROOT / "kernel/sdk"
    shutil.rmtree(place, ignore_errors=True)
    for board in BOARDS:
        elf = place / f"board/{board}/{CONFIG}/elf"; elf.mkdir(parents=True)
        official = OFFICIAL / elf.relative_to(place)
        for folder, theirs in (elf.parent, official.parent), (elf, official):
            for file in sorted(theirs.iterdir()):
                if file.name not in ("elf", "sel4.elf"): (folder / file.name).symlink_to(os.path.relpath(file, folder))
        run(TOOLS / "aarch64-none-elf-objcopy", "--strip-debug", OURS / elf.relative_to(place) / "sel4.elf", elf / "sel4.elf")


if __name__ == "__main__":
    fetch(); build()
    if not compare(): sys.exit(1)
    patch(); build(); check_registers(); install()
