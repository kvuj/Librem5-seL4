#!/bin/sh
# Let macOS check and read volumes that our driver made. Nothing is written to them.
set -eu
cd "$(dirname "$0")/.."
dir=$(mktemp -d)
rustc --edition 2021 -O tools/mkexfat.rs -o build/mkexfat
for volume in "1024 3" "32 2000" "32 65551"; do
    set -- $volume
    image=$dir/$1-$2.img
    build/mkexfat $image $1 $2
    disk=$(hdiutil attach -readonly -nomount -imagekey diskimage-class=CRawDiskImage $image 2> /dev/null | awk 'NR == 1 { print $1 }')
    result="ok   macOS: $1 MB with $2 files"
    fsck_exfat -n "$disk" > $dir/fsck.txt 2>&1 || result="FAIL fsck_exfat: $(cat $dir/fsck.txt)"
    mkdir -p $dir/mnt
    diskutil mount readOnly nobrowse -mountPoint $dir/mnt "$disk" > /dev/null || result="FAIL macOS does not mount it"
    count=$(ls $dir/mnt | grep -c '^Note [0-9]*$' || true)
    [ "$count" = "$2" ] || result="FAIL macOS sees $count files, not $2"
    hdiutil detach "$disk" > /dev/null 2>&1
    rm $image
    echo "$result"
done
