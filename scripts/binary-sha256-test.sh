#!/bin/sh
# Tests scripts/binary-sha256.sh on a tiny archive built here. Prints ok when
# every case passes.
set -eu

cd "$(dirname "$0")/.."
SCRIPT=scripts/binary-sha256.sh
DIR="$(mktemp -d)"
OUT="$DIR/out"
trap 'rm -r "$DIR"' EXIT

fail() {
    echo "FAIL: $1" >&2
    if [ -s "$OUT" ]; then cat "$OUT" >&2; fi
    exit 1
}
sha() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

mkdir "$DIR/with" "$DIR/with/socketchat-x" "$DIR/without" "$DIR/without/socketchat-x"
printf '\177ELF\000\000a made-up binary\000' >"$DIR/with/socketchat-x/socketchat"
printf 'not the binary\n' >"$DIR/with/socketchat-x/README.md"
printf 'only a readme\n' >"$DIR/without/socketchat-x/README.md"
tar -cJf "$DIR/with.tar.xz" -C "$DIR/with" socketchat-x
tar -cJf "$DIR/without.tar.xz" -C "$DIR/without" socketchat-x

want="$(sha "$DIR/with/socketchat-x/socketchat")  socketchat"

# The archive holds the binary: one line, hash and name, nothing else.
got=0
sh "$SCRIPT" "$DIR/with.tar.xz" "$DIR/line" >"$OUT" 2>&1 || got=$?
[ "$got" -eq 0 ] || fail "archive_with_binary: exit $got, wanted 0"
[ "$(cat "$DIR/line")" = "$want" ] || fail "archive_with_binary: line is not: $want"
[ "$(wc -l <"$DIR/line" | tr -d ' ')" -eq 1 ] || fail "archive_with_binary: not exactly one line"

# No socketchat in the archive: non-zero exit, no out file.
got=0
sh "$SCRIPT" "$DIR/without.tar.xz" "$DIR/none" >"$OUT" 2>&1 || got=$?
[ "$got" -ne 0 ] || fail "archive_without_binary: exit 0, wanted non-zero"
[ ! -e "$DIR/none" ] || fail "archive_without_binary: wrote an out file"

# A missing archive fails too.
got=0
sh "$SCRIPT" "$DIR/missing.tar.xz" "$DIR/none2" >"$OUT" 2>&1 || got=$?
[ "$got" -ne 0 ] || fail "missing_archive: exit 0, wanted non-zero"

# Wrong usage fails.
got=0
sh "$SCRIPT" >"$OUT" 2>&1 || got=$?
[ "$got" -ne 0 ] || fail "no_arguments: exit 0, wanted non-zero"

echo ok
