//! VR4300 cache, DMA-coherency, `CACHE`-instruction, load-use and state tests.
//!
//! Everything here is synthetic: hand-written MIPS III words and direct bus accesses.
//! No commercial image is read.

use tendy_n64::Bus;
use tendy_n64::bus::{FlatBus, N64Bus};
use tendy_n64::cpu::cache::{D_FILL, D_LINE_SHIFT, I_FILL, RDRAM_LATENCY};
use tendy_n64::cpu::{Cpu, cache};
use tendy_n64::{DEFAULT_RDRAM_BYTES, Machine};

const KSEG0: u64 = 0xFFFF_FFFF_8000_0000;
const KSEG1: u64 = 0xFFFF_FFFF_A000_0000;

#[test]
fn instruction_fetch_fills_a_line_and_engine_writes_invalidate_it() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    let paddr = 0x0000_1000;
    bus.write_words(paddr, &[0x1234_5678]);

    assert_eq!(bus.fetch_cycles(KSEG0 | u64::from(paddr), paddr), I_FILL);
    assert_eq!(bus.fetch_cycles(KSEG0 | u64::from(paddr), paddr), 0);

    // A non-CPU write (PI/SP/SI/RDP all use `dma_write_*`) must drop the stale line.
    bus.rdram.dma_write_u32(paddr, 0xCAFE_F00D);
    assert_eq!(bus.fetch_cycles(KSEG0 | u64::from(paddr), paddr), I_FILL);
    // The CPU reads the new data, because the model is functionally write-through.
    assert_eq!(bus.read_u32(paddr), 0xCAFE_F00D);
}

#[test]
fn data_cache_coherency_and_engine_writes() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    let paddr = 0x0002_0000u32;
    let vaddr = KSEG0 | u64::from(paddr);
    bus.write_words(paddr, &[0x1111_1111]);

    // First load fills the 16-byte line; the second hits.
    assert_eq!(bus.data_cycles(vaddr, false), D_FILL);
    assert_eq!(bus.data_cycles(vaddr + 4, false), 0);

    // Engine write invalidates, so the next cached access refills and sees new bytes.
    bus.rdram.dma_write_u32(paddr, 0x2222_2222);
    assert_eq!(bus.data_cycles(vaddr, false), D_FILL);
    assert_eq!(bus.read_u32(paddr), 0x2222_2222);
}

#[test]
fn replacing_a_dirty_byte_line_costs_a_write_back() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    // 0x1000 and 0x3000 share a direct-mapped index.
    assert_eq!(bus.data_cycles(KSEG0 | 0x1000, true), D_FILL + 1);
    assert_eq!(
        bus.data_cycles(KSEG0 | 0x3000, false),
        D_FILL + RDRAM_LATENCY
    );
}

#[test]
fn an_engine_read_writes_a_dirty_line_back() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    bus.write_words(0x1000, &[0x1234_5678]);
    assert_eq!(bus.data_cycles(KSEG0 | 0x1000, true), D_FILL + 1);
    // The engine read forces the write-back; the line stays valid but becomes clean.
    assert_eq!(bus.rdram.dma_read_u32(0x1000), 0x1234_5678);
    assert_eq!(bus.data_cycles(KSEG0 | 0x1008, false), 0);
    assert_eq!(bus.data_cycles(KSEG0 | 0x3000, false), D_FILL);
}

#[test]
fn an_uncached_store_invalidates_the_cached_line() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    let paddr = 0x0003_0000u32;
    bus.write_words(paddr, &[0xAAAA_AAAA]);

    assert_eq!(bus.data_cycles(KSEG0 | u64::from(paddr), false), D_FILL);
    assert_eq!(
        bus.data_cycles(KSEG1 | u64::from(paddr), true),
        RDRAM_LATENCY
    );
    assert_eq!(bus.read_u32(paddr), 0xAAAA_AAAA);
    // The KSEG1 store bypassed the cache, so the cached copy must have been dropped.
    assert_eq!(bus.data_cycles(KSEG0 | u64::from(paddr), false), D_FILL);
}

#[test]
fn the_cpu_cache_instruction_reaches_the_data_cache() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    // lui t1, 0x8000 ; ori t1, t1, 0x2000 ; cache 0(t1), 0x09 (Index_Store_Tag D)
    let program = [0x3C09_8000u32, 0x3529_2000, 0xBD29_0000, 0];
    bus.write_words(0x0000_1000, &program);
    let mut cpu = Cpu::new(KSEG0 | 0x1000);
    cpu.run_steps(&mut bus, program.len() as u64);

    // The CACHE instruction installed the tag for 0x8000_2000, so it now hits.
    assert_eq!(bus.data_cycles(KSEG0 | 0x2000, false), 0);
}

#[test]
fn a_dependent_load_use_pair_costs_one_cycle() {
    // lui t0, 0x8000 (sign-extended to the KSEG0 base) ; lw t1, 0x1000(t0) ;
    // then either addu t2, t1, r0 (dependent) or addu t2, t3, r0 (independent).
    let dependent = [0x3C08_8000u32, 0x8D09_1000, 0x0120_5021];
    let independent = [0x3C08_8000u32, 0x8D09_1000, 0x0160_5021];

    let mut bus_a = FlatBus::new();
    bus_a.write_words(0x1000, &dependent);
    let mut a = Cpu::new(KSEG0 | 0x1000);
    a.run_steps(&mut bus_a, dependent.len() as u64);

    let mut bus_b = FlatBus::new();
    bus_b.write_words(0x1000, &independent);
    let mut b = Cpu::new(KSEG0 | 0x1000);
    b.run_steps(&mut bus_b, independent.len() as u64);

    assert_eq!(a.instructions, 3);
    assert_eq!(a.cycles, b.cycles + 1);
    // The dependent add adds the loaded word (the first program instruction).
    assert_eq!(a.gpr[10], 0x3C08_8000);
}

#[test]
fn the_caches_are_part_of_the_machine_state() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);
    machine.bus.data_cycles(KSEG0 | 0x0000_4000, true);
    machine.bus.fetch_cycles(KSEG0 | 0x0000_5000, 0x0000_5000);
    let snapshot = machine.save_state();

    let mut restored = Machine::blank(DEFAULT_RDRAM_BYTES);
    restored.load_state(&snapshot).expect("state loads");
    assert_eq!(restored.bus.caches, machine.bus.caches);
    // A hit on the restored cache proves the tags survived, not just the bytes.
    assert_eq!(restored.bus.data_cycles(KSEG0 | 0x0000_4008, false), 0);
}

/// A store that hits an existing clean line still marks it dirty (and a second store to
/// the same line is a hit), which is what makes the replacement cost above meaningful.
#[test]
fn a_store_hit_keeps_the_line_dirty() {
    let mut cache = cache::Cache::new();
    assert_eq!(
        cache.access(0x1000, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
        D_FILL
    );
    assert_eq!(
        cache.access(0x1000, D_LINE_SHIFT, D_FILL, true, RDRAM_LATENCY),
        0
    );
    assert_eq!(
        cache.access(0x3000, D_LINE_SHIFT, D_FILL, false, RDRAM_LATENCY),
        D_FILL + RDRAM_LATENCY
    );
}

/// RDRAM auto-refresh. The RI broadcasts one `SetRR` per VI HSYNC ("The N64 implements refresh by
/// broadcasting one SetRR command whenever VI emits a horizontal sync pulse", n64brew *RDRAM*;
/// *RDRAM Interface* `RI_REFRESH`: "VI HSYNC defaults to 41us on power-cycle"), and the RDRAM Nacks
/// every request until the burst refresh ends: `tRetryRefreshClean` = 213 tCYCLE = 852 ns at
/// `tCYCLE` = 4 ns (NEC uPD488170L §11 "Hit, Retry and Miss Delay Characteristics", p.331).
#[test]
fn rdram_refresh_blocks_the_channel_once_per_power_on_hsync() {
    // 41 µs and 852 ns at the 93.75 MHz CPU clock, in whole CPU cycles (852 ns rounds up to 80).
    const HSYNC_CYCLES: u64 = 3_844;
    const BLOCK_CYCLES: u32 = 80;
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    let uncached = KSEG1 | 0x0000_1000;

    // Before the first HSYNC an uncached RDRAM read pays only the external access time `M`.
    assert_eq!(bus.data_cycles(uncached, false), RDRAM_LATENCY);

    // One cycle short of the HSYNC: the refresh has not been broadcast yet.
    bus.tick(HSYNC_CYCLES - 1);
    assert_eq!(bus.data_cycles(uncached, false), RDRAM_LATENCY);

    // The HSYNC broadcasts `SetRR`; a request that arrives during the burst refresh waits for it.
    bus.tick(1);
    assert_eq!(
        bus.data_cycles(uncached, false),
        RDRAM_LATENCY + BLOCK_CYCLES
    );

    // Once `tRetryRefreshClean` has elapsed the channel serves requests normally again.
    bus.tick(u64::from(BLOCK_CYCLES));
    assert_eq!(bus.data_cycles(uncached, false), RDRAM_LATENCY);
}
