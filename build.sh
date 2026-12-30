#!/bin/sh
# Build the system image: ./build.sh [librem5|qemu]
set -eu
cd "$(dirname "$0")"
target=${1:-librem5}
sdk=third_party/microkit-sdk-2.4.0
case $target in
    librem5) board=imx8mq_evk ;;
    qemu) board=qemu_virt_aarch64 ;;
    *) echo "usage: $0 [librem5|qemu]" >&2; exit 1 ;;
esac
[ -x $sdk/bin/microkit ] || { echo "Missing $sdk: see README.md" >&2; exit 1; }

cargo build --release --bins
mkdir -p "build/$target"
# kernel/sdk is that SDK with our kernel, see kernel/build.py.
MICROKIT_SDK="$PWD/kernel/sdk" $sdk/bin/microkit "system/$target.system" --board $board --config debug \
    --search-path target/aarch64-unknown-none/release \
    -o "build/$target/loader.img" -r "build/$target/report.txt"
ls -l "build/$target/loader.img"
