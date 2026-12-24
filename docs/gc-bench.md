# GameCube CPU bench (#259)

`synthetic_mix_bench` (`crates/tendy-gc/src/machine/bench.rs`) judges recompiler work. It is one
synthetic program with five kernels, and each kernel also runs alone.

| kernel    | what it loads                                                                  |
|-----------|--------------------------------------------------------------------------------|
| dispatch  | hundreds of small blocks: `bl`/`blr`, `bctrl` through a table, a `bctr` switch |
| intcr     | 24 live registers, compares, CR logic, `mfcr`, `rlwinm`, XER carry             |
| loadstore | every access width, byte-reversed, update/indexed, `stfs`/`lfd`, `psq_l/st`    |
| fp        | scalar and paired-single arithmetic                                            |
| mmio      | a hardware register every few instructions (the callback path)                 |
| total     | all five; dispatch, intcr, loadstore and fp are a quarter each, mmio 4%        |

## Run it

    unset CARGO_TARGET_DIR
    cargo test -p tendy-gc --lib synthetic_mix_bench --release --offline --features gc-jit -- --ignored --nocapture

`TENDY_GC_BENCH_FRAMES` (30), `TENDY_GC_BENCH_RUNS` (3), `TENDY_GC_BENCH_ONLY=jit|interp`.

## Compare two builds

Build each side, copy the test binary out of `target/`, then:

    scripts/bench-ab.sh BASE_BINARY NEW_BINARY 10

Both binaries must hold the same `bench.rs`. On an older branch, take `bench.rs`, the `mod bench`
line in `machine.rs` and `GekkoJit::compiled_blocks` from here.

## Baseline

Code of `c800ed0`, AMD Ryzen 7 5800X3D (8 cores, 16 threads), Windows 11, release. 3 runs, ms per
NTSC frame (full speed is 16.7): p50 and p99 are the median of the runs, max is the worst frame of
any run. No compiler was running, but the host was not fully idle (a desktop widget held about one
core). Numbers taken with the first version of the kernels are not comparable.

| kernel    | JIT p50 | JIT p99 | JIT max | interp p50 | interp p99 | interp max | instr/frame | blocks | entries/frame |
|-----------|--------:|--------:|--------:|-----------:|-----------:|-----------:|------------:|-------:|--------------:|
| dispatch  |   52.38 |   53.28 |   54.29 |      54.03 |      55.70 |      56.58 |       6.97M |    348 |         1.80M |
| intcr     |   19.42 |   20.69 |   21.71 |      53.72 |      56.70 |      63.05 |       7.53M |     18 |         0.48M |
| loadstore |   30.84 |   31.67 |   35.24 |      90.87 |      97.55 |      99.25 |       8.42M |     36 |         0.53M |
| fp        |   33.47 |   34.31 |   37.44 |      51.66 |      54.97 |      60.10 |       4.48M |     20 |         0.13M |
| mmio      |   41.96 |   43.45 |   45.97 |      78.19 |      83.43 |      91.27 |       8.10M |     15 |         0.82M |
| total     |   35.93 |   38.84 |   40.31 |      61.00 |      65.56 |      66.86 |       6.50M |    398 |         0.68M |

- A frame is a fixed number of guest cycles, so kernels hold different instruction counts. Compare
  a kernel with itself across builds, not with another kernel. `instr/frame` is the JIT's.
- On `dispatch` the JIT is barely faster than the interpreter (about 4 instructions per block
  entry).

## Noise

**The host must be idle.** The bench thread slows down when another thread runs on the same
physical core (SMT). Old bench, pinned to one logical CPU, 4 rounds each:

| neighbour                      | JIT ms/frame | interpreter ms/frame |
|--------------------------------|-------------:|---------------------:|
| none                           |    11.0-11.2 |            64.3-64.9 |
| busy loop on another core      |   11.2-11.4* |            64.4-65.8 |
| busy loop on the sibling thread |   21.9-22.1 |          100.3-101.2 |

\* one further sample read 16.8.

So a binary that "sometimes" runs 1.5x slower is most likely sharing its core. That is also the most
likely cause of the 11 against 17-20 ms swing seen while measuring the register cache (the host load
was not recorded then). Nothing in the harness can reserve a core.

Same binary on both sides of `bench-ab.sh`, 5 rounds, idle host: intcr, loadstore, fp and mmio
within 0.3%, total 1.0%, dispatch 5.7%. Two different binaries can also differ by a few percent from
code layout alone, which this does not measure.

**Judge `dispatch` on at least 10 rounds, and do not take a gain below 6% on it as evidence.** It has
slow outliers, and its level moves from one machine instance to the next, so more frames do not help.

The calibration line is "one thread / all threads" in ms. The first number barely moves under load.
The second reads about 85-145 on an idle host and 150-200 with 8 busy loops, so it only catches
heavy load. When the ranges are wide, rerun on an idle host.

## Register cache (lane L2, `2edabef`, reverted) against `d08018b`

JIT, change in median ms/frame, three separate A/B runs. Negative is faster.

| kernel    | 5 rounds | 5 rounds | 7 rounds |
|-----------|---------:|---------:|---------:|
| dispatch  |    -6.8% |    -1.9% |    -0.8% |
| intcr     |    -3.1% |    -4.0% |    -3.0% |
| loadstore |    -3.5% |    -4.1% |    -3.0% |
| fp        |    -2.6% |    -2.4% |    -2.3% |
| mmio      |    +4.8% |    +5.8% |    +4.9% |
| total     |    -3.8% |    -2.7% |    -3.7% |

The first two runs used the earlier kernel weights (6, 3, 8, 3, 1), which moves `total` only. All
three ran the first version of the kernels (before `intcr`, `loadstore` and `fp` kept their data
live), so do not set these next to the baseline above. The old one-loop bench reads the same two
binaries as 1.4% slower (5 rounds).

## Register cache kept: re-based on `e5f412f` (indirect jumps and `jump_if` links)

JIT, 10 rounds, median ms/frame and fastest round. Negative is faster.

| kernel    | base median | new median | median change | fastest-round change |
|-----------|------------:|-----------:|--------------:|---------------------:|
| dispatch  |       43.37 |      38.18 |        -12.0% |                -7.5% |
| intcr     |       23.48 |      18.99 |        -19.1% |                -1.6% |
| loadstore |       41.72 |      26.81 |        -35.7% |                -2.9% |
| fp        |       47.43 |      32.47 |        -31.5% |                -5.8% |
| mmio      |       67.97 |      44.64 |        -34.3% |                -8.3% |
| total     |       37.73 |      32.57 |        -13.7% |                -4.8% |

Take the fastest-round column as the gain. The base binary's rounds split into two speeds (mmio
about 48 or 92 ms) and it landed in the slow one far more often than the new binary, which inflates
the medians. The host was shared during the session; why base is hit more often is not known.
