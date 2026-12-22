#!/bin/sh
# Checks the signatures of a folder of release files the way the app does: made by the given
# public key (as printed by `tauri signer generate`), and for exactly that file name.
#
#   scripts/verify-release.sh <folder> <public key>
set -eu
dir=$1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
printf '%s' "$2" | base64 -d > "$tmp/key"
found=0
for sig in "$dir"/*.sig; do
  file=${sig%.sig}
  base64 -d < "$sig" > "$tmp/sig"
  minisign -Vm "$file" -p "$tmp/key" -x "$tmp/sig" > /dev/null
  grep '^trusted comment:' "$tmp/sig" | tr '\t' '\n' | grep -qxF "file:$(basename "$file")" ||
    { echo "$sig is for another file" >&2; exit 1; }
  echo "signed: $(basename "$file")"
  found=$((found + 1))
done
[ "$found" = 2 ] || { echo "expected 2 signed files, found $found" >&2; exit 1; }
