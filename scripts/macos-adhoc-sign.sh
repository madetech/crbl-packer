#!/bin/sh
# Make a downloaded crbl-packer runnable on macOS without Apple notarisation.
#
# Notarisation needs a paid Apple Developer ID. This is the local stand-in: it clears the
# download quarantine flag and signs the binary ad hoc (identity "-"), which this Mac trusts.
#
# Usage: sh macos-adhoc-sign.sh [path/to/crbl-packer]   (defaults to the binary beside this script)
set -eu

if [ "$(uname -s)" != "Darwin" ]; then
  echo "macos-adhoc-sign.sh: macOS only" >&2
  exit 1
fi

BIN=${1:-"$(cd "$(dirname "$0")" && pwd)/crbl-packer"}
if [ ! -f "$BIN" ]; then
  echo "macos-adhoc-sign.sh: no binary at $BIN" >&2
  exit 1
fi

xattr -d com.apple.quarantine "$BIN" 2>/dev/null || true
codesign --force --sign - "$BIN"
codesign --verify --strict "$BIN"
echo "ad-hoc signed: $BIN"
