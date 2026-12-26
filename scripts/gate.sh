#!/usr/bin/env bash
# The whole TendyEmu gate in one command, non-zero on any failure:
#
#   1. cargo fmt --all --check
#   2. cargo clippy --workspace --all-targets --release -q -- -D warnings, then the same for
#      tendy-gc alone, which is the build without the GameCube recompiler
#   3. build every test binary, then run them -j at a time (default 4) instead of cargo's one at
#      a time; each binary runs where and how cargo would run it (its package's root, with
#      CARGO_MANIFEST_DIR and CARGO_PKG_NAME set, TENDY_* variables passed through);
#   4. cargo test --workspace --release --doc
#
# Tests build with LTO off (`CARGO_PROFILE_RELEASE_LTO=false`): the thin-LTO link of ~176 test
# binaries is 95% of a cold build (measured 471 s -> 66 s). The shipped binary is untouched —
# cargo fingerprints the profile, so a plain `cargo build --release` still links with LTO.
#
# The private-names check is `app/tendyemu/tests/scrub.rs`, one of the binaries run below. It
# checks the local extra list only when TENDY_SCRUB_EXTRA names a file; when that variable is
# unset this script says so and the extra list is NOT checked.
#
# Usage: scripts/gate.sh [-j N]   (N test binaries at a time, default 4)
#
# Plain bash (git-bash on Windows); needs only cargo and git.

set -u

ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT" || exit 1

JOBS=4
while getopts "j:" opt; do
    case $opt in
        j) JOBS=$OPTARG ;;
        *) echo "usage: $0 [-j N]" >&2; exit 2 ;;
    esac
done

export CARGO_PROFILE_RELEASE_LTO=false

LOGS=$(mktemp -d "${TMPDIR:-/tmp}/tendy-gate.XXXXXX") || exit 1
step() { printf '\n== %s\n' "$*"; }
die() { printf 'gate: %s\n' "$*" >&2; exit 1; }

if [ -z "${TENDY_SCRUB_EXTRA:-}" ]; then
    printf 'gate: WARNING: TENDY_SCRUB_EXTRA is unset — the private-names extra list was NOT checked\n' >&2
fi

step "cargo fmt --all --check"
cargo fmt --all --check || die "fmt"

step "cargo clippy --workspace --all-targets --release -q -- -D warnings"
cargo clippy --workspace --all-targets --release -q -- -D warnings || die "clippy"

# The app turns tendy-gc/gc-jit on for x86-64, and the workspace build inherits it; lint the build
# without the recompiler too, which is what other hosts compile.
step "cargo clippy -p tendy-gc --all-targets --release -q -- -D warnings (no recompiler)"
cargo clippy -p tendy-gc --all-targets --release -q -- -D warnings || die "clippy without the recompiler"

step "building test binaries (CARGO_PROFILE_RELEASE_LTO=false)"
BUILD_JSON=$LOGS/build.json
cargo test --workspace --release --no-run --message-format=json >"$BUILD_JSON" ||
    die "test build (cargo's output is in $BUILD_JSON)"

# One entry per test executable: path, package root (its cwd), package name.
EXE=()
DIR=()
PKG=()
while IFS= read -r line; do
    case $line in
        *'"executable":"'*) ;;
        *) continue ;;
    esac
    # Only test-harness builds: `cargo test` also emits the plain app binary, whose
    # target has "test":true but whose profile does not — running it opens the window.
    case ${line#*'"profile":'} in
        *'"test":true'*) ;;
        *) continue ;;
    esac
    exe=${line#*'"executable":"'}
    exe=${exe%%'"'*}
    man=${line#*'"manifest_path":"'}
    man=${man%%'"'*}
    pkg=${line#*'"package_id":"'}
    pkg=${pkg%%'"'*}
    pkg=${pkg##*#} # path+file:///…#name@version
    pkg=${pkg%@*}
    # JSON escapes a backslash; a Windows path reads the same with forward slashes. The
    # substitutions are bash's own: a fork per line costs more than the test run on Windows.
    EXE+=("${exe//\\//}")
    man=${man//\\//}
    DIR+=("${man%/*}")
    PKG+=("$pkg")
done <"$BUILD_JSON"
[ "${#EXE[@]}" -gt 0 ] || die "the build named no test executables"

run_one() {
    local i=$1 name rc log
    printf -v name '%03d' "$i"
    rc=$LOGS/$name.rc
    log=$LOGS/$name.log
    (
        cd "${DIR[i]}" &&
            CARGO_MANIFEST_DIR="${DIR[i]}" CARGO_PKG_NAME="${PKG[i]}" "${EXE[i]}"
    ) >"$log" 2>&1
    echo $? >"$rc"
}

step "running ${#EXE[@]} test binaries, $JOBS at a time"
running=0
for ((i = 0; i < ${#EXE[@]}; i++)); do
    run_one "$i" &
    running=$((running + 1))
    if ((running >= JOBS)); then
        wait -n
        running=$((running - 1))
    fi
done
wait

step "doc tests"
(cd "$ROOT" && cargo test --workspace --release --doc) >"$LOGS/doc.log" 2>&1
doc_rc=$?

failed=0
for ((i = 0; i < ${#EXE[@]}; i++)); do
    printf -v name '%03d' "$i"
    rc=$(<"$LOGS/$name.rc")
    if [ "$rc" != 0 ]; then
        failed=$((failed + 1))
        printf '\n-- FAILED (exit %s): %s\n' "$rc" "${EXE[i]}"
        tail -n 30 "$LOGS/$name.log"
    fi
done
if [ "$doc_rc" != 0 ]; then
    failed=$((failed + 1))
    printf '\n-- FAILED (exit %s): doc tests\n' "$doc_rc"
    tail -n 30 "$LOGS/doc.log"
fi

step "totals"
awk '
    /^test result:/ {
        for (i = 1; i <= NF; i++) {
            if ($i == "passed;" || $i == "passed") p += $(i - 1) + 0
            if ($i == "failed;" || $i == "failed") f += $(i - 1) + 0
            if ($i == "ignored;" || $i == "ignored") g += $(i - 1) + 0
        }
    }
    END { printf "gate: %d passed, %d failed, %d ignored\n", p, f, g }
' "$LOGS"/*.log

if [ "$failed" != 0 ]; then
    printf 'gate: FAILED (%s failing step(s); logs in %s)\n' "$failed" "$LOGS" >&2
    exit 1
fi
printf 'gate: OK (logs in %s)\n' "$LOGS"
