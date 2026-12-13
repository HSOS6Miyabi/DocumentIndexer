#!/usr/bin/env bash
# Exercise the file-attached cache on real Linux filesystems using disposable images.
set -euo pipefail
work=$(mktemp -d "$RUNNER_TEMP/thumbnail-filesystems.XXXXXXXX")
mountpoint_path="$work/mount"
mkdir "$mountpoint_path"
cleanup() {
    if mountpoint -q "$mountpoint_path"; then
        sudo umount "$mountpoint_path"
    fi
    rm -rf "$work"
}
trap cleanup EXIT
sudo apt-get -o Acquire::Retries=3 update -qq
sudo env DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=3 install -y --no-install-recommends e2fsprogs xfsprogs btrfs-progs
for filesystem in ext4 xfs btrfs; do
    image="$work/$filesystem.img"
    truncate -s 512M "$image"
    case "$filesystem" in
        ext4) sudo mkfs.ext4 -q -F -b 4096 -O ^ea_inode "$image"; expected=sqlite ;;
        xfs) sudo mkfs.xfs -f -q "$image"; expected=attached ;;
        btrfs) sudo mkfs.btrfs -q -f -n 16384 "$image"; expected=sqlite ;;
    esac
    sudo mount -t "$filesystem" -o loop "$image" "$mountpoint_path"
    sudo chown "$(id -u):$(id -g)" "$mountpoint_path"
    echo "Testing $filesystem"
    TMPDIR="$mountpoint_path" DOCUMENT_INDEXER_TEST_XATTR_16K="$expected" \
        cargo test --workspace --locked attached_ -- --nocapture
    sudo umount "$mountpoint_path"
    rm "$image"
done
