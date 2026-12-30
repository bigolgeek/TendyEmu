# Vendored: gecko

Ported from gecko (GPL-3.0-only), commit 7064036155fae1f067a2ead55b57820e4cbfed7f; upstream path crates/ submodules/.

That is `crates/` and `submodules/` of the gecko repository — the line above is kept on one
line to match `docs/ports.txt` exactly.

`crates/tendy-gc` is a `Machine` around **gecko**, a GameCube/Wii emulator in Rust
(<https://github.com/ioncodes/gecko>), pinned at the commit above — the one `06-gamecube.md` §1
measured. Nothing under this directory is ours; every file keeps its upstream header verbatim,
including the one file that carries a mixed notice (`crates/gecko/src/gekko/floating_point.rs`:
a Dolphin copyright line and a GPL-2.0-or-later SPDX tag — kept, because upstream ships it). The
only mechanical change is the workspace's rustfmt over the layout (change 6 below).

| field | value |
|---|---|
| upstream | `https://github.com/ioncodes/gecko` |
| commit | `7064036155fae1f067a2ead55b57820e4cbfed7f` (2026-12-11, `Merge pull request #38 from ioncodes/dev`) |
| licence | GPL-3.0 (the repository's `LICENSE`, copied verbatim to `vendor/LICENSE`) |
| upstream path | `crates/{gecko,backend-wgpu,image,dff,disasm,memfs}` and `submodules/{chipi-spec,dolphin}` |

## What is here

| path | upstream | why |
|---|---|---|
| `vendor/gecko/crates/gecko` | `crates/gecko` | the core: Gekko CPU (interpreter + JIT), Flipper (GX, TEV, VI, AI, DSP LLE), DVD, EXI, SI, savestates |
| `vendor/gecko/crates/backend-wgpu` | `crates/backend-wgpu` | the GX render sink this crate reads frames from |
| `vendor/gecko/crates/image` | `crates/image` | DOL/ELF/DVD/RVZ reader |
| `vendor/gecko/crates/dff` | `crates/dff` | texture constants the backend needs |
| `vendor/gecko/crates/disasm` | `crates/disasm` | the decoders' disassembler |
| `vendor/gecko/crates/memfs` | `crates/memfs` | the core's in-memory FS |
| `vendor/gecko/submodules/chipi-spec` | `submodules/chipi-spec` (gitlink `b424d46c`) | build-time instruction tables; **MPL-2.0**, see `submodules/chipi-spec/LICENSE` |
| `vendor/gecko/submodules/dolphin/Data/Sys/GC` | Dolphin `Data/Sys/GC` (`a5e2a0d`) | the free DSP IROM + coefficients, GPL-2.0-or-later |

Not vendored: the fifteen front-end, debugger, scripting and FIFO crates, upstream's workspace
manifest and `rust-toolchain.toml`, images and docs.

## What changed (exhaustive)

Each change carries a `TendyEmu spike edit:` comment at the site.

1. `crates/gecko/src/ipl.rs` — the `IPL_HLE` `include_bytes!` of upstream's 4,664-byte IPL stub,
   the two Dolphin font blobs it alone used, and `hle_rom()` are deleted (`06-gamecube.md` §10:
   that stub's repository has no licence, so it cannot ship). `SkipPatch` and `apply_skip_patch`
   — the owner's own IPL — are untouched.
2. `crates/gecko/src/gamecube.rs` — `with_ipl_hle` deleted with its only consumer. `with_ipl` is
   untouched; this crate boots from the disc's own executable.
3. `crates/gecko/src/system.rs` — `load_image` zeroes BSS **before** copying sections. Upstream
   zeroed afterwards, which wipes a data section that sits inside the BSS span; three of the five
   discs the S1 spike ran have one, and their first indirect call went to 0.
4. `crates/gecko/src/gekko/jit/{frontend,engine}.rs` — the JIT counts retired instructions (one
   host add per block entry) so a JIT frame can report guest instructions; upstream's counter is
   zero without it (`REPORT-part4.md`).
5. `submodules/dolphin/Data/Sys/GC` — upstream ships zero-filled placeholders; the real free
   replacement is here instead, with its own `README.md` and changelog.
6. The whole tree — `cargo fmt --all`, with the workspace's `rustfmt.toml`. `cargo fmt --all`
   formats every local path dependency, so a verbatim tree cannot stay verbatim under this
   repository's gate. 173 files change layout; comments, licence headers, string literals and
   behaviour are untouched. No `TendyEmu` marker: it is mechanical, and `cargo fmt --all --check`
   fails without it.
7. `crates/image/src/{chunked,lib,iso,rvz}.rs` — the disc reader streams a file instead of
   holding it: `ChunkedData` gains a file backing read block by block, and `Dvd` gains
   `bytes_read()` (counted per read, `0` for an in-memory image) so the streaming test can prove
   a boot reads a fraction of a 1.4 GB image. `06-gamecube.md` §2, §9: S1's RSS failure was the
   resident image, and S4 streams it.
8. `crates/gecko/src/flipper/exi/{device,memcard}.rs` and `exi.rs` — `ExiDevice` gains `as_any`
   (its mutable twin already existed), `ExiMemoryCard` gains `image()`/`load_image()`, and
   `ExternalInterface` gains `memcard()`/`memcard_mut()` for channel 0 or 1 device 0. That is what
   lets the host adapter own the app's `.raw` file as the live card instead of a copy: the app's
   bytes go in at power-on and come out of the flash the game wrote (`06-gamecube.md` §6 row 5,
   S5). No behaviour changes; the card still only writes through its own commands.
9. `crates/gecko/src/flipper/dsp/regs.rs` and `flipper/dsp.rs` — clearing DSP_CONTROL_STATUS
   bit 11 (reset vector back to RAM) now calls `process_ucode_upload`, which had no caller; it
   copies the program the SDK leaves at `0x8100_0000` into IRAM. `process_ucode_upload` starts
   the DSP at address 0 and no longer raises a DSP interrupt of its own. Without it the DSP ran
   its boot ROM when the SDK's start-up expected its own program (GameCube DSP User's Manual,
   bit 11).
10. `crates/gecko/src/mmio/instruction_cache.rs` — `Mmio::model_instruction_cache()` turns the
    instruction cache model on without the data cache model it was tied to (`enable_data_cache`
    is never called on a GameCube). A retail loader's last loop zeroes its own memory with
    `dcbz` and leaves through a line it had already fetched; a CPU that fetches from memory
    meets a zero word.
11. `crates/gecko/src/flipper/si.rs` and `si/regs.rs` — SICOMCSR RDSTINT (bit 28) is derived: the
    OR of the four SISR RDST bits (`rdst_pending`, `comcsr_read`), not a latch only a COMCSR write
    could clear. A read of the channel input registers refreshes the PI line. Before, the line
    stayed up with every RDST bit clear, and a disc's SI handler re-entered at once for ever
    (YAGCD, "SI Communication Control Status Register").
12. `crates/gecko/src/flipper/cp/regs.rs` — a CPU read of CP_STATUS, the FIFO read pointer or the
    FIFO read/write distance first runs `cp::pump_fifo`, so the processor has read what the CPU
    wrote before the CPU looks. The core only drained the FIFO on a timer, so the SDK's save and
    restore of that pair around a recorded display list put back a stale pair, the processor read
    the same 96 bytes again half a command out of step, and the draw-done wait behind it never
    ran (YAGCD, "Command Processor").
13. `crates/gecko/src/flipper/exi/macronix.rs` — a read of the IPL ROM past its end, or of an empty
    ROM, returns zero instead of indexing out of bounds. A direct boot attaches this chip (the
    SRAM and clock) with no IPL behind it, and the SDK's font loader reads the IPL's font area.
14. `crates/gecko/src/savestate.rs` and the structs it writes raw with `StateWriter::pod`
    (`gekko.rs`, `gekko/dec.rs`, `flipper/{vi,cp,ai}.rs`, `flipper/si/pad.rs`,
    `flipper/dsp/accelerator.rs`, `flipper/dsp/core/stack.rs`, `flipper/gx/{draw,bp}.rs`,
    `flipper/gx.rs`) — a raw write copies the compiler's padding bytes, which hold whatever the
    stack held, so two machines in one state saved different bytes (#262). Each of those structs
    gains an explicit, always-zero `_pad` field and a build-time `assert_no_padding!` that fails if
    its fields stop adding up to its size; the layout on disk is unchanged. The one exception is
    the texture slots, `[Option<TextureDescriptor>; 8]`: a `None` leaves its payload
    uninitialised, so they are written as a presence byte and a padding-free descriptor each, and
    `STATE_VERSION` goes 5 → 6 (a version-5 state takes the old raw read; `GraphicsProcessor::load_state`
    takes the version). `ExiMacronix::pin_clock` sets the clock a machine starts with instead of
    the host's wall clock, for tests that compare two machines' saves.
15. `crates/gecko/src/mmio/instruction_cache.rs`, `mmio.rs` (`Mmio::save_state`/`load_state`) and
    `savestate.rs` — the modelled instruction cache (its enabled flag and every cached line, in
    address order) is now part of the state, `STATE_VERSION` 6 → 7. A store does not reach that
    cache, so a guest that rewrites code it has run keeps running the old copy; a state without
    the lines let a fresh machine fetch the new word instead and run other code (#262).
    `Mmio::load_state` takes the version; a version-6 state or older empties the cache.
16. `crates/gecko/src/gekko/interpreter/fp_ops.rs`, `ps_ops.rs`, `interpreter.rs`,
    `floating_point.rs` and `jit/frontend/floating_point.rs` — floating-point results follow
    PowerPC where the host does not (#260), on both CPUs.
    FPSCR[FPRF] is set from every scalar arithmetic result, and fcmpu/fcmpo set FPCC (the SDK
    square root reads them back); the JIT had neither (`fprf_code`, `write_fpcc`). A NaN result
    is the first NaN among frA, frB, frC, quieted, sign kept, or the generated QNaN
    `0x7FF8_0000_0000_0000` where x86 writes `0xFFF8_...` (`interpreter::nan_result`, and
    `powerpc_nan` in the JIT); fnmadd/fnmsub do not negate it. fctiw/fctiwz of a NaN is
    `0x8000_0000` (`interpreter::to_word`; the JIT selects it). `ps_ops::ps_each` runs one
    closure per lane. The paired-single forms do not set FPRF/FPCC on either CPU.
    Source: PowerPC Programming Environments Manual, 3.3.1.7 and tables 3-10 and 3-12.
17. `crates/gecko/src/flipper/gx.rs` (`GraphicsProcessor::save_state`/`load_state`),
    `crates/gecko/src/flipper/exi/macronix.rs` and `crates/gecko/src/savestate.rs` —
    save states now round-trip the GX and clock state completely (`STATE_VERSION` 7 → 8).
    The XFB region table stores width, height and RAM hash per region and writes regions sorted
    by address; `GraphicsProcessor::load_state` no longer clears the regions it just read or
    zeroes the presentation bookkeeping (`xfb_dirty`, `xfb_copy_seq`, `xfb_present_seq`, last
    presented/seen base, fields-since-flip, flip interval, fields-since-emit, last emit
    generation), so a loaded machine presents as the saved one (#262).
    `ExiMacronix::rtc_at(elapsed_seconds)` exposes the chip's saved clock plus emulated uptime
    for host work done for the console (formatting a new card uses it instead of the PC's wall
    clock). Old states load with version-gated defaults.
18. `crates/gecko/src/mmio.rs` (`Mmio::map_phys`/`map_phys_mut`/`resolve`/`resolve_mut`, all
    `phys_read_*`/`phys_write_*`, `phys_slice*`, `try_fetch_instruction`),
    `mmio/{bus,fp,data_cache}.rs` (`uses_data_cache` width guard and `is_cached_ram`) — a guest
    load or store that starts in RAM and crosses `RAM_END` no longer indexes or writes past the
    end of the backing slice. Region resolution is width-checked; a partial access writes/reads
    each in-range byte lane at its original offset and treats out-of-range lanes as unmapped
    (zero for reads, ignored for writes). Unmapped addresses no longer fall back to RAM offset 0.
    `uses_data_cache` refuses a cached access wider than the remaining RAM/MEM2 so the Wii
    data-cache path takes the same lane-splitting slow path. `is_cached_ram` counts MEM2 as cached
    RAM only on Wii, where `mem2` exists, so a GameCube instruction-cache fetch from
    `0x1000_0000..=0x13FF_FFFF` reads as unmapped zero instead of panicking. `phys_slice` and
    `phys_slice_mut` return an empty slice unless the whole request is contained in one region.
19. `crates/gecko/src/mmio.rs` (`phys_read_u16`/`phys_read_u32`/`phys_read_u64`,
    `phys_write_u16`/`phys_write_u32`/`phys_write_u64`, `phys_write_bytes`, `phys_read_struct`,
    `process_locked_cache_dma`), `mmio/fp.rs` (`read_f64`/`write_f64`), `mmio/data_cache.rs`
    (line fill/writeback) and `mmio/instruction_cache.rs` (line fill) — 32-bit lane arithmetic no
    longer wraps onto RAM offset 0: a multi-byte access whose later lanes pass `0xFFFF_FFFF`
    treats those lanes as unmapped (zero read, write ignored), and `phys_read_struct` / the
    data- and instruction-cache fills no longer unwrap or copy onto an empty `phys_slice`.
    `phys_write_bytes` copies only what one resolved region covers. The remaining callers of
    `phys_slice`/`phys_slice_mut`/`virt_slice` — `dvd.rs`, `flipper/{ai,dsp,exi}.rs`,
    `hollywood/starlet/hle/{di,es,fs,fs/host,net,sysconf,usb}.rs`,
    `hollywood/starlet/lle/{bootmii,bus}.rs`, `hollywood/starlet/lle/modules/disc_interface.rs`,
    `wii.rs` and `wii/launch.rs` — use bounded copies
    or check the slice length before copying/indexing, and skip out-of-range DVD/USB/FS
    transfers instead of panicking or indexing an empty slice. The mounted host `fs/` tree
    side effect of `Wii::new` is avoided in the unit test by building the `Wii` system with
    `System::with_scheduler`.
20. `crates/gecko/src/hollywood/starlet/hle/device.rs` (`vec_data`/`vec_len`),
    `hle/{di,fs,fs/host,sysconf,usb}.rs` and `lle/modules/disc_interface.rs` — a guest pointer
    that would wrap past `0xFFFF_FFFF` when a field offset is added is `checked_add`ed instead of
    aliasing low RAM: a wrapped ioctlv vector-table entry reads as unmapped (data `0xFFFF_FFFF`,
    length 0), `fs` `get_attr`/`get_stats`/`set_attr`/`rename`/`create_dir`/`create_file` return
    `FS_EINVAL`, `HostBackedFile`/`SysConf` `GET_FILE_STATS` return `IPC_EINVAL`,
    `dvd_low_open_partition` returns `DI_RET_SECURITY_ERROR` (the LLE bridge drops its pending
    partition open) and the USB control transfer's `wLength` pointer at `0xFFFF_FFFF` ends the
    request. Each site carries a `TendyEmu spike edit:` marker; most have a near-`0xFFFF_FFFF`
    unit test in the same module, while the `rename` guard (`fs.rs` ~479) and the
    `disc_interface.rs` bridge hunk have no test in their own module (covered indirectly) (#268).
21. `crates/gecko/src/test_support.rs` (new, `#[cfg(test)]` only) and `#[cfg(test)] mod tests` in
    `dvd.rs`, `flipper/{ai,dsp}.rs`, `hollywood/starlet/hle/{di,es,fs,usb}.rs` and
    `hollywood/starlet/lle/bus.rs` — per-caller RAM-end straddle tests (#269). Each caller's test
    issues its request with a guest buffer crossing `RAM_END` (or, for the 0x20-aligned DMA
    outputs, an unmapped buffer at the end of RAM, since an aligned 0x20-byte window cannot cross
    it) and asserts the bounded behaviour: no panic, nothing written past the buffer end, low RAM
    unwritten, the request clipped/dropped as documented. `test_support.rs` holds the shared
    low-RAM sentinel and RAM-tail pattern, the `Wii`/`GameCube` builders and a synthetic
    in-memory `image::Dvd` that counts image reads. Test-only additions; no behaviour change.
22. `crates/backend-wgpu/src/{render,action}.rs` (`GxRenderer::reset_xfb_presentation`, called on
    `GxAction::InvalidateStateCaches`) — the host XFB presentation cache is dropped on a state
    load. The copy textures, the accumulated picture and its has-content flag are host GPU state
    a save state does not carry, so `load_state` now clears the copy map, replaces the picture
    with a zeroed texture at the boot (EFB) size and clears the flag; the first frame after a
    load is blank until the guest makes a new XFB copy, instead of showing a copy from before
    the load (#264).
23. `crates/gecko/src/hollywood/starlet/hle.rs` (module root) — a guest pointer whose field offset
    would wrap past `0xFFFF_FFFF` is `checked_add`ed instead of aliasing low RAM: an IPC message
    block whose last field for the command wraps fails the command with `IPC_EINVAL`, the
    deferred-EFB-writeback sync drops wrapped command arguments and wrapped ioctlv vector entries,
    `read_c_string` stops at a wrapped address (so `IOS_Open` returns `FS_ENOENT`) and
    `deliver_response` drops a wrapped reply block. Each site carries a `TendyEmu spike edit:`
    marker and a near-`0xFFFF_FFFF` unit test in the same module (the `read_c_string` guard is
    defensive: the loop stops at the first unmapped byte before the addition can wrap) (#270).
24. `crates/gecko/src/gekko/interpreter.rs` (`round_with_rn`), `gekko/interpreter/fp_ops.rs`
    (FCTIWX) and `gekko/jit/frontend/floating_point.rs` (fctiw lowering) — fctiw now rounds per
    FPSCR[RN] (PowerPC Programming Environments Manual, FPSCR[RN] bits 30-31: 00 nearest even,
    01 toward zero, 10 toward +infinity, 11 toward -infinity) instead of the host's ties-away
    `f64::round`; fctiwz stays toward zero and the NaN/saturation results are unchanged
    (`to_word`). The interpreter change is in every build, the recompiler lowering behind the
    `gc-jit` feature, off in the crate alone and on in the app's x86-64 builds (#271).
25. `crates/gecko/src/hollywood/starlet/arm/jit.rs` and `flipper/dsp/jit/frontend.rs`
    (`begin_block`, `entry_writes_location`), `gekko/jit/frontend.rs` and
    `flipper/gx/jit/frontend.rs` (`entry_writes_location`) — a JIT block entered by a chain
    skips the back end's host-side `write_location` call, so ARM's and DSP's `begin_block`
    now store the entry address into the guest PC (ARM's entry already writes the cpsr state
    bits including T), and each front end reports whether its entry IR writes the location:
    Gekko and GX do, so they always did; ARM and DSP do after the store. A front end that
    does not report it is not chained. Each change carries a `TendyEmu spike edit:` comment;
    behind the `gc-jit` feature, off in the crate alone and on in the app's x86-64 builds (#259).
26. `crates/gecko/src/hollywood/starlet/arm/jit/arm.rs` (`load`), `crates/gecko/src/hollywood/starlet/arm/jit.rs`
    (`StarletJit::new`, `#[cfg(test)] mod tests`) and `crates/gecko/src/gekko/jit/engine.rs`
    (`Instance::fastmem`) — the ARM front end now emits the unsigned `LDR`/`LDRH` aligned load
    plus right rotation by `8 * (address & (size - 1))` in IR, so the interpreter, callback
    path and JIT fast memory path agree on unaligned loads; a unit test drives the Starlet JIT
    with an unaligned `LDR`/`LDRH` program over interpreter, callback and fastmem mappings.
    Gekko's fastmem description carries `DirtyTracking` pointing at `Mmio`'s global write
    generation and per-4 KiB page generations (MEM1, plus MEM2 on Wii), so fast stores bump the
    same counters as the slow write callback; ARM passes `dirty: None`. Each production edit
    carries a `TendyEmu spike edit:` marker; behind the `gc-jit` feature, off in the crate alone
    and on in the app's x86-64 builds (#259).
27. `crates/gecko/src/mmio/instruction_cache.rs` (`InstructionCache`, `line_index`, `peek`,
    `#[cfg(test)] mod tests`), `crates/gecko/src/mmio.rs` (`Mmio::new`, `queue_icbi_for_range`,
    `try_fetch_instruction`), `crates/gecko/src/mmio/bus.rs` (`dcbz_line`, `icbi_line`),
    `crates/gecko/src/gekko/jit/engine.rs` (`Instance::compile`, `Instance::fastmem`),
    `crates/gecko/src/gekko/jit/frontend.rs` (`HostMemory`, `GekkoFrontend`, `ends_block`) and
    `crates/gecko/src/gekko/jit/frontend/system.rs` (`cache`, `reach_line`, the `dcbz` lowering)
    — a build with the recompiler now treats the instruction cache as one without it does (a
    block that stores over its own later instruction: see 40). No
    write drops a line, only `icbi`, HID0 and a state load (#278). Translation reads ahead
    without filling lines; a compiled block fills each line as execution reaches it, from one
    flag per line; `isync` ends a block. `dcbz` over a compiled line zeroes it and drops the
    block (#279). This replaces the per-page line counts of #277, and Gekko sets no
    `DirtyTracking::watch`, which `tendy-jit` no longer has. Production edits carry a
    `TendyEmu spike edit:` marker.
28. `crates/gecko/src/flipper/gx.rs` (`GraphicsProcessor::jit_vtx`),
    `crates/gecko/src/flipper/gx/vertex.rs` and `crates/gecko/src/system.rs` (`load_jit_cache`,
    `save_jit_cache`) — the vertex recompiler was built with the graphics processor whatever the
    execution mode; it is now an `Option` built on the first recompiled draw, so a machine in
    interpreter mode generates no host code, and a host with no back end boots. Production edits
    carry a `TendyEmu spike edit:` marker (#259).
29. `crates/gecko/src/gekko/jit/engine.rs` (`GekkoJit::compiled_blocks`) — a read-only count of
    cached blocks, printed by the CPU bench. No behaviour change. Marked at the site (#259).
30. `crates/gecko/src/gekko/jit/frontend.rs` and `frontend/floating_point.rs` — the two "not
    implemented" panic messages say "not implemented in the recompiler". Wording only. Marked at
    the sites (#259).
31. `crates/gecko/src/flipper/dsp/interpreter.rs` (`invalid`), `dsp/jit/frontend.rs` (`decode`)
    and `dsp/jit/frontend/arithmetic.rs` — an unknown DSP word logs a warning and does nothing.
    It panicked in the interpreter, and the recompiler never moved past one. What real hardware
    does with such a word was not checked. Marked at the sites.
32. `crates/gecko/src/flipper/dsp.rs` (`process_dsp_dma`) — a transfer that runs past the end of
    DSP instruction or data memory is skipped; it panicked. Real hardware may wrap instead.
    Marked at the site.
33. `crates/gecko/src/system.rs` (`System::dsp_recompiler`) and
    `crates/gecko/src/flipper/dsp.rs` (`execute_dsp_batch`, `drain_dsp_synchronous`) — the DSP
    recompiler runs only when the flag is set and the execution mode is the recompiler; otherwise
    the DSP interpreter runs. The core starts with the flag off; TendyEmu sets it by default, and
    `[gc] dsp = "interpreter"` is the way out. Marked at the sites.
34. `crates/gecko/src/flipper/dsp/jit/frontend.rs`, `.../dsp/jit.rs`, `.../dsp/core/stack.rs` —
    a loop end pushed on `$st2` by LRI, LR, LRR* or MRR loops back in the recompiler, as it does
    in the interpreter. The table of loop ends is indexed by the value on the stack; an
    instruction that writes `$st2` ends its block and leaves compiled code; `DspJit::run` adds
    any stack value it did not know and then drops the compiled blocks. Marked at the sites.
35. `crates/gecko/src/flipper/dsp.rs`, `.../dsp/interpreter.rs` — the warnings for an unknown
    DSP word and for a DMA past the end of DSP memory are each logged once. Marked at the sites.
36. `crates/gecko/src/system.rs`, `.../flipper/dsp.rs` — comments that called the DSP
    recompiler opt-in: TendyEmu now runs it by default. `.../flipper/dsp.rs`, `.../dsp/jit.rs` —
    with the CPU's interrupt and one of the DSP's own exceptions both waiting, the recompiler took
    the second before the first handler had run; `DspJit::run` now interprets that handler's first
    instruction, as the interpreter orders it (`two_interrupts_at_once_match_the_interpreter` in
    `src/machine/dsp_jit_tests.rs`). Marked at the sites.
37. `crates/backend-wgpu/src/shaders/main.wesl` (`write_tev_reg`) — the TEV stage picks its
    destination register with a `switch`: FXC, DirectX 12's compiler, refuses a write at a
    computed index (X3500) and the program closed at the first draw. Marked at the sites.
38. `crates/backend-wgpu/src/check.rs` (new), `src/lib.rs`, `src/pipeline.rs` —
    `GxRenderer::build_check_pipelines` builds the draw shader before any draw, so
    `src/machine.rs` can refuse a disc on a driver that rejects it. Marked at the sites.
39. `crates/backend-wgpu/src/{action,lib,pipeline,sink,check}.rs` — new draw pipelines are built
    directly as the specialised shader on first use; the general ("uber") pipeline, its async
    compiler thread and its key cache are gone. Building the uber pipeline on the game thread was
    the DirectX 12 first-use freeze (#282): it has no constants to fold, so it took 0.3-34.8 s
    against 0.02-0.41 s for the specialised pipeline. The load-time shader check now builds the
    specialised pipeline it will actually use. Marked at the sites.
40. `crates/gecko/src/gekko/jit/frontend.rs` (`exit_if_callback_exit_requested`, shared with item
    41), `frontend/memory.rs` (`string_memory`, the store path of `memory`, `dcbz`/`dcbz_l`),
    `frontend/system.rs` (`dcbf`/`dcbi`/`dcbst`/`icbi`) and `frontend/quantized.rs` (paired-single
    stores) — after a store or cache instruction whose callback can flag compiled code dirty
    (`Mmio::jit_dirty`), the block ends at the next instruction. Before, the block kept running its
    already-compiled later instructions, so a block that stored over its own later instruction ran
    the old word once on the recompiler; the interpreter fetches each word and ran the new one, so
    the two disagreed (#281). The check is now the same `deadline == 0` test as item 41, not a
    separate byte load of `dirty`: `request_jit_exit_if_needed` sets the deadline to 0 both for a
    pending interrupt and for a dirty flag, and `System::debug_assert_jit_exit` checks, at every
    callback that can dirty compiled code, that a dirty flag has a zero deadline (#284). This
    closes the exception that 27 used to note. Marked at the sites.
41. `crates/gecko/src/gekko/jit/frontend.rs` (`block_cycles`, `set_block_cycles`, the `begin_block`
    guard, `exit_if_callback_exit_requested`), `.../frontend/memory.rs`, `.../frontend/system.rs`
    (cache ops, `write_special`, cache-range skip), `.../frontend/quantized.rs`, `.../jit/block.rs`
    (`mtspr_is_block_safe` no longer treats SPR 22, the decrementer, as block-safe),
    `.../frontend/system.rs` (`flush_range`/`invalidate_range` skip count floors),
    `.../jit/engine.rs` (`starts`/`interior`/`targets` maps, `interior_span` spans), and
    `crates/gecko/src/system.rs` (`run_until_deadline_jit` interpreter hand-off,
    `run_until_deadline_interp_in` span loop), with the two-pass translate in
    `crates/tendy-jit/src/backend.rs` and the `Frontend::block_cycles`/`set_block_cycles` hooks and
    `Op::ExitIfOverrun` in `crates/tendy-jit/src/{gir.rs,x64.rs}` — a compiled block now stops at
    the exact instruction where the scheduler deadline is crossed: its entry guard refuses to
    start a block whose static cycle bound would reach the deadline, and the dispatcher steps the
    refused remainder of the block on the interpreter, which checks interrupts after every
    instruction. The guard is one compare of `cycles + bound` against `deadline` with the deadline
    load folded into the compare; while a deadline lands inside a compiled block the dispatcher no
    longer compiles a fresh block at that interior start, and steps the interior on integer range
    compares from the span table, one map lookup per visit. A store, `dcbz`, cache op or
    `write_special` callback that forces the deadline to 0 (an interrupt became due or compiled
    code was dirtied) leaves the block at the next instruction with cycles exact. The decrementer
    write ends its block so the new deadline is seen by the next guard; the idle pointer-loop
    guard bounds its skipped iterations by the live count, and the cache-range skip floors its
    iterations so it cannot pass the deadline (#259 L6). A dynamic branch (`bctr`, `blr`) whose
    target lands inside another block's interior does not compile a block at that pc: the
    dispatcher steps the interior span on the interpreter until it leaves the span or reaches the
    deadline. Marked at the sites.

## Licence obligations

`docs/ports.txt` carries this tree's row, `docs/third-party/gecko-GPL-3.0-only.txt` and
`docs/third-party/chipi-spec-MPL-2.0.txt` its licence texts, `THIRD-PARTY-NOTICES.md` the
copyright line and commit, and `scripts/third-party-licenses.py` the `VENDORED` entry. Our
combined binary is GPLv3 and stays `GPL-3.0-or-later`.
