#!/usr/bin/env bash
# Single-vCPU compatibility smoke test, *not* a cross-core ordering test.
set -euo pipefail

if [[ $# != 1 || ! -x "$1" ]]; then
    echo "Usage: $0 <path-to-test-binary>" >&2
    exit 1
fi

test_binary=$(readlink -f "$1")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
if [[ -z "${ALPINE_ISO:-}" || ! -r "$ALPINE_ISO" ]]; then
    echo "ALPINE_ISO must point to the flake-provided Alpine 3.7.3 image" >&2
    exit 1
fi
# Nix fetchurl pins the ISO contents by SHA-256 in flake.nix.
image=$ALPINE_ISO
7z e -so "$image" boot/vmlinuz > "$work/vmlinuz"
test -s "$work/vmlinuz"

# Prefer the flake's explicit path so an unrelated BusyBox earlier on PATH
# cannot silently replace the static guest utility.
busybox=${BUSYBOX:-$(command -v busybox || true)}
if [[ -z "$busybox" || ! -x "$busybox" ]]; then
    echo "A static BusyBox is required" >&2
    exit 1
fi
if ! file -Lb "$busybox" | grep -Eq 'statically linked|static-pie linked'; then
    echo "A static BusyBox is required" >&2
    exit 1
fi
mkdir -p "$work/root"/{proc,sys}
cp "$busybox" "$work/root/busybox"
cp "$test_binary" "$work/root/test_binary"
cat > "$work/root/init" <<'INIT'
#!/busybox sh
/busybox mount -t proc proc /proc
/busybox mount -t sysfs sys /sys
kernel=$(/busybox uname -r)
cpus=$(/busybox grep -c '^processor' /proc/cpuinfo)
echo "Guest kernel $kernel; online CPUs: $cpus"
status=1
if [ "${kernel%%-*}" = 4.9.161 ] && [ "$cpus" = 1 ]; then
    SWMR_REQUIRE_ACCELERATED=1 /test_binary --test-threads=1 --show-output
    status=$?
fi
echo "TEST FINISHED with exit code: $status"
/busybox poweroff -f
INIT
chmod +x "$work/root/init"
(cd "$work/root" && find . -print0 | cpio --null -o -H newc | gzip > "$work/initramfs.img")

# -cpu max exposes instructions used by modern statically linked BusyBox.
timeout 600s qemu-system-x86_64 \
    -cpu max -smp 1 -nic none \
    -kernel "$work/vmlinuz" -initrd "$work/initramfs.img" \
    -nographic -append "console=ttyS0 quiet panic=1 init=/init ramdisk_size=102400" \
    -monitor none -no-reboot 2>&1 | tee "$work/transcript"

tr -d '\r' < "$work/transcript" > "$work/guest.log"
if ! grep -qx 'TEST FINISHED with exit code: 0' "$work/guest.log" ||
   ! grep -Eq '^test result: ok\. [1-9][0-9]* passed;' "$work/guest.log"; then
    echo "Guest did not report a successful non-empty test suite" >&2
    exit 1
fi
