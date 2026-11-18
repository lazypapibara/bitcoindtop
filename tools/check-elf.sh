#!/bin/sh
# Checks the hardening of a release binary: static, no interpreter, RELRO and a
# stack that isn't executable; position-independent where the target allows it.
#
#   tools/check-elf.sh <binary> <target>
#
# x86_64-unknown-linux-musl builds as a static PIE (ASLR) with full RELRO. aarch64-unknown-linux-musl
# builds as a plain static executable: Rust's musl target for aarch64 doesn't produce a static PIE,
# so the binary gets no ASLR. If that ever changes, this check says so.
set -eu
binary=$1
target=$2
fail() { echo "check-elf: $binary ($target): $1" >&2; exit 1; }

header=$(readelf -h "$binary")
segments=$(readelf -l "$binary")
dynamic=$(readelf -d "$binary" 2>/dev/null || true)

echo "$segments" | grep -q INTERP && fail "has a program interpreter: not static"
echo "$segments" | grep -q GNU_RELRO || fail "no RELRO segment"
echo "$segments" | grep -A1 GNU_STACK | grep -q ' RWE \| RWX' && fail "executable stack"
echo "$segments" | grep -q GNU_STACK || fail "no GNU_STACK segment"

case "$target" in
  x86_64-unknown-linux-musl)
    echo "$header" | grep -q 'Type:.*DYN' || fail "not a position-independent executable"
    echo "$dynamic" | grep -q 'BIND_NOW\|FLAGS_1.*NOW' || fail "RELRO is partial: no BIND_NOW"
    ;;
  aarch64-unknown-linux-musl)
    echo "$header" | grep -q 'Type:.*EXEC' || fail "no longer a plain executable: update this check"
    ;;
  *)
    fail "unknown target"
    ;;
esac
echo "check-elf: $binary ($target): ok"
