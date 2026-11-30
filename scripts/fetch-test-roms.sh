#!/usr/bin/env bash
# Fetch the public test ROMs listed in scripts/test-roms.txt.
#
# Nothing downloaded here is committed: ROM images are gitignored, and the fetcher only writes
# inside the destination folder after checking each file against the sha256 in the list. The
# list itself is the single source of truth; tools/fetch_test_roms.py does the downloading and
# verification, and this script is the local entry point the test suites name.
#
# The default destination is roms/test from the repo root, which is where the Game Boy and SNES
# probes look. Set TENDY_TEST_ROMS to fetch somewhere else; the NES probes read the same variable
# when TENDY_NES_TEST_ROMS is not set.
#
# Usage:
#   scripts/fetch-test-roms.sh
#   TENDY_TEST_ROMS=/path/to/roms scripts/fetch-test-roms.sh
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd -W 2>/dev/null) || here=$(cd "$(dirname "$0")/.." && pwd)
dest="${TENDY_TEST_ROMS:-$here/roms/test}"

if command -v python >/dev/null 2>&1; then
    py=python
elif command -v python3 >/dev/null 2>&1; then
    py=python3
else
    echo "error: python not found on PATH" >&2
    exit 2
fi

TENDY_TEST_ROMS="$dest" exec "$py" "$here/tools/fetch_test_roms.py" "$@"
