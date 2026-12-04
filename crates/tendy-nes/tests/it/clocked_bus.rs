//! R4: the clocked bus. Every CPU read or write runs one CPU cycle of the PPU (3 dots) and APU, and
//! the CPU polls for interrupts at the end of each instruction with what the bus saw before its last cycle.

use tendy_nes::cpu::Bus;
use tendy_nes::events::EventKind;
use tendy_nes::nes::Nes;

use crate::common::run_blargg;

/// NROM image: `code` at $8000, reset vector $8000, NMI and IRQ vectors at $8100 (an RTI).
fn program(code: &[u8]) -> Vec<u8> {
    let mut v = vec![0x4E, 0x45, 0x53, 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    v.resize(16 + 16384 + 8192, 0);
    v[16..16 + code.len()].copy_from_slice(code);
    v[16 + 0x100] = 0x40;
    v[16 + 0x3FFA] = 0x00;
    v[16 + 0x3FFB] = 0x81;
    v[16 + 0x3FFC] = 0x00;
    v[16 + 0x3FFD] = 0x80;
    v[16 + 0x3FFE] = 0x00;
    v[16 + 0x3FFF] = 0x81;
    v
}

#[test]
fn bus_advances_one_cycle_per_access() {
    // LDX #$FF; LDA $02F0,X (page cross, 5 cycles); STA $0300; INC $10; JMP $8000
    let code = [
        0xA2, 0xFF, 0xBD, 0xF0, 0x02, 0x8D, 0x00, 0x03, 0xE6, 0x10, 0x4C, 0x00, 0x80,
    ];
    let mut nes = Nes::new(&program(&code)).unwrap();
    let expected = [2, 5, 4, 5, 3];
    for &want in expected.iter().chain(expected.iter()) {
        let before = nes.bus.cycles;
        let dot_before = u64::from(nes.bus.ppu.scanline) * 341 + u64::from(nes.bus.ppu.dot);
        let got = nes.step();
        assert_eq!(got, want);
        assert_eq!(nes.bus.cycles - before, u64::from(want));
        let dot_after = u64::from(nes.bus.ppu.scanline) * 341 + u64::from(nes.bus.ppu.dot);
        assert_eq!(dot_after - dot_before, 3 * u64::from(want));
    }
}

#[test]
fn oam_dma_takes_513_or_514_cycles() {
    let mut nes = Nes::new(&program(&[0x4C, 0x00, 0x80])).unwrap();
    // Start DMAs after 0 to 3 extra one-cycle reads, so they start on both even and odd cycles.
    let mut seen = Vec::new();
    for extra in 0..4 {
        for _ in 0..extra {
            nes.bus.read(0x0000);
        }
        nes.bus.write(0x4014, 0x02);
        nes.bus.read(0x0000);
        seen.push(nes.bus.dma_cycles);
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, vec![513, 514]);
}

/// The DMA run's cycles are the machine's cycles: the CPU was halted, not gone. `Nes::step` must
/// report them (they happen inside one step — the `$4014` write queues the DMA, the next read cycle
/// runs it) and `Cpu::cycles` must count them, so the CPU counter and the bus clock cannot drift.
/// NROM image: `LDA #$02 / STA $4014 / loop: INC $00 / JMP loop`.
#[test]
fn oam_dma_cycles_are_charged_to_the_step_and_the_cpu_clock() {
    let code = [0xA9, 0x02, 0x8D, 0x14, 0x40, 0xE6, 0x00, 0x4C, 0x05, 0x80];
    let mut nes = Nes::new(&program(&code)).unwrap();
    let bus_start = nes.bus.cycles;
    let cpu_start = nes.cpu.cycles;
    let mut summed = 0u64;
    while nes.bus.cycles - bus_start < 4_000 {
        summed += u64::from(nes.step());
    }
    assert!(
        nes.bus.dma_cycles >= 513,
        "precondition: the frame ran an OAM DMA (got {})",
        nes.bus.dma_cycles
    );
    assert_eq!(
        summed,
        nes.bus.cycles - bus_start,
        "the steps' own cycle returns must add up to the bus clock"
    );
    assert_eq!(
        nes.cpu.cycles - cpu_start,
        nes.bus.cycles - bus_start,
        "the CPU clock must include the DMA stall"
    );
}

/// Same contract for the APU's DMC, whose fetches steal a halt, a dummy and a get cycle at its own
/// rate. The sample is the ROM's own bytes (address $C000, length 1), so nothing outside the image
/// is read. NROM image: enable the DMC at the fastest NTSC rate, then spin on `NOP`s and a `JMP`.
#[test]
fn dmc_dma_cycles_are_charged_to_the_step_and_the_cpu_clock() {
    let code = [
        0xA9, 0x0F, 0x8D, 0x10, 0x40, // LDA #$0F / STA $4010  rate index 15
        0xA9, 0x00, 0x8D, 0x12, 0x40, // LDA #$00 / STA $4012  sample address $C000
        0xA9, 0x01, 0x8D, 0x13, 0x40, // LDA #$01 / STA $4013  length 1
        0xA9, 0x10, 0x8D, 0x15, 0x40, // LDA #$10 / STA $4015  enable the DMC, IRQ off
        0xEA, 0xEA, 0xEA, 0xEA, // NOPs
        0x4C, 0x18, 0x80, // loop: JMP loop
    ];
    let mut nes = Nes::new(&program(&code)).unwrap();
    nes.bus.events.enabled = true;
    let bus_start = nes.bus.cycles;
    let cpu_start = nes.cpu.cycles;
    let mut summed = 0u64;
    for _ in 0..2_000 {
        summed += u64::from(nes.step());
    }
    let fetches = nes
        .bus
        .events
        .events
        .iter()
        .filter(|e| e.kind == EventKind::DmcDma)
        .count();
    assert!(
        fetches >= 2,
        "precondition: the DMC fetched while the CPU ran (got {fetches})"
    );
    assert_eq!(
        summed,
        nes.bus.cycles - bus_start,
        "the steps' own cycle returns must add up to the bus clock"
    );
    assert_eq!(
        nes.cpu.cycles - cpu_start,
        nes.bus.cycles - bus_start,
        "the CPU clock must include the DMC's stolen cycles"
    );
}

#[test]
fn blargg_cli_latency() {
    crate::skip_without_roms!();
    let (status, text) = run_blargg("1-cli_latency.nes", 600);
    assert_eq!(status, 0, "{text}");
}

#[test]
fn blargg_nmi_control() {
    crate::skip_without_roms!();
    let (status, text) = run_blargg("04-nmi_control.nes", 600);
    assert_eq!(status, 0, "{text}");
}
