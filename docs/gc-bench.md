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

    scripts/bench-ab.sh BASE_BINARY NEW_BINARY 7

The second binary needs the bench in it. On an older branch, take `bench.rs`, the `mod bench` line
in `machine.rs` and `GekkoJit::compiled_blocks` from here.

## Baseline

Code of `d08018b` plus the bench, AMD Ryzen 7 5800X3D (8 cores, 16 threads), Windows 11, release.
Median of 6 passes, ms per NTSC frame (full speed is 16.7).

| kernel    | JIT p50 | JIT p99 | interp p50 | interp p99 | instr/frame | blocks | entries/frame |
|-----------|--------:|--------:|-----------:|-----------:|------------:|-------:|--------------:|
| dispatch  |   53.05 |   54.62 |      54.07 |      57.36 |       6.97M |    348 |         1.80M |
| intcr     |   19.37 |   19.98 |      54.67 |      58.67 |       7.53M |     18 |         0.48M |
| loadstore |   32.55 |   33.90 |      95.28 |     101.39 |       8.44M |     37 |         0.56M |
| fp        |   28.32 |   30.46 |      50.88 |      54.41 |       4.17M |     20 |         0.14M |
| mmio      |   41.03 |   42.74 |      77.58 |      81.45 |       8.10M |     15 |         0.82M |
| total     |   34.74 |   36.01 |      61.88 |      65.96 |       6.33M |    399 |         0.68M |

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

So a binary that "sometimes" runs 1.5x slower is sharing its core. This reproduces the 11 against
17-20 ms swing seen while measuring the register cache. Nothing in the harness can reserve a core.

Same binary on both sides of `bench-ab.sh`, 5 rounds, idle host: intcr, loadstore, fp and mmio
within 0.3%, total 1.0%, dispatch 5.7% (it has slow outliers; give it more rounds). Two different
binaries can also differ by a few percent from code layout alone, which this does not measure.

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

The first two runs used the earlier kernel weights (6, 3, 8, 3, 1), which moves `total` only. The
old one-loop bench reads the same two binaries as 1.4% slower (5 rounds).
