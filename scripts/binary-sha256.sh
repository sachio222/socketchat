#!/bin/sh
# Writes the SHA-256 of the bare socketchat binary inside a release archive.
#
# Usage: sh scripts/binary-sha256.sh ARCHIVE.tar.xz OUT-FILE
# OUT-FILE gets one line, "<64 lowercase hex>  socketchat", and nothing else.
# Exits 1 when the archive holds no <directory>/socketchat, 2 on bad usage or
# an unreadable archive. OUT-FILE is not written on failure.
set -eu

if [ "$#" -ne 2 ]; then
    echo "Usage: sh scripts/binary-sha256.sh ARCHIVE.tar.xz OUT-FILE" >&2
    exit 2
fi
ARCHIVE="$1"
OUT="$2"
if [ ! -f "$ARCHIVE" ]; then
    echo "$ARCHIVE: not found." >&2
    exit 2
fi

DIR="$(mktemp -d)"
trap 'rm -r "$DIR"' EXIT

members="$(tar -tJf "$ARCHIVE")" || { echo "$ARCHIVE: cannot list the archive." >&2; exit 2; }
member="$(printf '%s\n' "$members" | grep -E '^(\./)?[^/]+/socketchat$' | head -n 1 || true)"
if [ -z "$member" ]; then
    echo "$ARCHIVE: no socketchat binary inside." >&2
    exit 1
fi

tar -xJf "$ARCHIVE" -C "$DIR" "$member"
if command -v sha256sum >/dev/null 2>&1; then
    hash="$(sha256sum "$DIR/$member" | cut -d ' ' -f 1)"
else
    hash="$(shasum -a 256 "$DIR/$member" | cut -d ' ' -f 1)"
fi
printf '%s  socketchat\n' "$hash" >"$OUT"
