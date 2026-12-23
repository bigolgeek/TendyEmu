#!/usr/bin/env bash
# A/B two prebuilt tendy-gc test binaries on equal terms (#259): they alternate for N rounds,
# the host is calibrated before every run, and the script prints each round's p50 and then the
# median and range over rounds. Calibration is "one thread/all CPUs" in ms: distrust a round
# whose second number is well above the others (something else was using the host).
#
# Build one binary per side and copy it out of target/ before building the other:
#   cargo test -p tendy-gc --lib --release --offline --features gc-jit --no-run
#   (cargo prints the path after "Executable unittests")
#
# usage: scripts/bench-ab.sh BASE_BINARY NEW_BINARY [ROUNDS=5] [BENCH=synthetic_mix_bench]
#   BENCH may be synthetic_loop_bench. TENDY_GC_BENCH_FRAMES, _ONLY and _RUNS (1 here) pass on.
set -euo pipefail

if [ $# -lt 2 ]; then
    sed -n '2,14p' "$0"
    exit 2
fi
base=$1 new=$2 rounds=${3:-5} bench=${4:-synthetic_mix_bench}
if ! [[ $rounds =~ ^[1-9][0-9]*$ ]]; then
    echo "ROUNDS must be a positive whole number, got '$rounds'" >&2
    exit 2
fi
export TENDY_GC_BENCH_RUNS=${TENDY_GC_BENCH_RUNS:-1}
results=$(mktemp)
output=$(mktemp)
trap 'rm -f "$results" "$output"' EXIT

run() { # side binary round
    "$2" host_calibration --ignored --nocapture >"$output" 2>&1 || true
    cal=$(awk 'match($0, /calibration: [0-9.\/]+/) { print substr($0, RSTART + 13, RLENGTH - 13) }' "$output")
    "$2" "$bench" --ignored --nocapture >"$output" 2>&1 || {
        cat "$output" >&2
        exit 1
    }
    awk -v side="$1" -v round="$3" -v cal="${cal:--}" '
        match($0, /: p50 [0-9.]+/) {
            p50 = substr($0, RSTART + 6, RLENGTH - 6)
            key = substr($0, 1, RSTART - 1)
            sub(/^test .* \.\.\. /, "", key)
            sub(/ +run [0-9]+$/, "", key)
            printf "%s\t%s\tround %s\tp50 %s\tcalibration %s\n", key, side, round, p50, cal
            found = 1
        }
        END { exit !found }
    ' "$output" | tee -a "$results" || {
        echo "no bench result from $2 (is '$bench' in that binary?)" >&2
        exit 1
    }
}

for round in $(seq "$rounds"); do
    if [ $((round % 2)) -eq 1 ]; then
        run base "$base" "$round"
        run new "$new" "$round"
    else
        run new "$new" "$round"
        run base "$base" "$round"
    fi
done

echo
awk -F'\t' '
    function median(k,    i, j, t, a, c) {
        c = n[k]
        for (i = 1; i <= c; i++) a[i] = v[k, i] + 0
        for (i = 2; i <= c; i++) {
            t = a[i]
            for (j = i - 1; j > 0 && a[j] > t; j--) a[j + 1] = a[j]
            a[j + 1] = t
        }
        lo = a[1]
        hi = a[c]
        return (c % 2) ? a[(c + 1) / 2] : (a[c / 2] + a[c / 2 + 1]) / 2
    }
    {
        k = $1 SUBSEP $2
        v[k, ++n[k]] = substr($4, 5)
        if (!($1 in seen)) {
            seen[$1] = 1
            keys[++count] = $1
        }
    }
    END {
        for (i = 1; i <= count; i++) {
            if (!((keys[i], "base") in n) || !((keys[i], "new") in n)) {
                printf "%-32s only in %s, not compared\n", keys[i], ((keys[i], "base") in n) ? "base" : "new"
                continue
            }
            a = median(keys[i] SUBSEP "base")
            al = lo
            ah = hi
            b = median(keys[i] SUBSEP "new")
            printf "%-32s base %7.2f (%.2f..%.2f)  new %7.2f (%.2f..%.2f)  new/base %+.1f%%\n",
                keys[i], a, al, ah, b, lo, hi, 100 * (b / a - 1)
        }
    }
' "$results"
