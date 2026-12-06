//! The debugger panel's Game Boy half (issue #48): the registers, the side-effect-free peek, the
//! compact disassembly, the instruction step and the memory tabs the shared panel asks a machine
//! for. Cartridges are built in code; nothing here reads a commercial ROM.

mod common;

use tendy_core::Machine as _;
use tendy_gb::{GbMachine, GbOptions};

/// The program the panel reads, placed at the post-boot PC (`$0100`, Pan Docs "CPU Registers and
/// Flags"): `LD A,$12`, `NOP`, `JR -2`, in the free bytes before the header.
const PROGRAM: [u8; 5] = [0x3E, 0x12, 0x00, 0x18, 0xFE];

fn machine() -> GbMachine {
    let mut rom = common::synth_rom(&common::entry(&[]));
    rom[0x0100..0x0100 + PROGRAM.len()].copy_from_slice(&PROGRAM);
    GbMachine::new(rom, GbOptions::default()).expect("a synthesized ROM is a valid cartridge")
}

#[test]
fn cpu_and_disassembly_come_from_the_machine() {
    let mut machine = machine();
    let cpu = machine
        .debug_cpu()
        .expect("the Game Boy answers a debugger");
    // Post-boot, Pan Docs "CPU Registers and Flags": PC = $0100, SP = $FFFE.
    assert_eq!(cpu.pc, 0x0100);
    let named: Vec<(&str, u64)> = cpu.regs.iter().map(|reg| (reg.name, reg.value)).collect();
    assert!(named.contains(&("PC", 0x0100)), "the header names the PC");
    assert!(named.contains(&("SP", 0xFFFE)), "the header names the SP");
    assert!(cpu.flags.contains("ime="), "the flags line names IME");

    // The panel decodes the bytes the cartridge really has, and walks by their length.
    let insns = machine.debug_disasm(0x0100, 3);
    assert_eq!(insns.len(), 3);
    assert_eq!(insns[0].addr, 0x0100);
    assert_eq!(insns[0].bytes, vec![0x3E, 0x12]);
    assert_eq!(insns[0].text, "LD A,$12");
    assert_eq!(insns[1].addr, 0x0102);
    assert_eq!(insns[1].text, "NOP");
    assert_eq!(insns[2].addr, 0x0103);
    assert_eq!(insns[2].text, "JR $0103");
}

#[test]
fn instruction_steps_equal_run_frame() {
    let mut run = machine();
    let mut stepped = machine();
    for frame in 1..=30 {
        run.run_frame();
        let mut done = false;
        while !done {
            done = stepped.debug_step();
        }
        assert_eq!(
            stepped.frames(),
            frame,
            "frame {frame}: the step path counts frames"
        );
        assert_eq!(
            stepped.frame_checksum(),
            run.frame_checksum(),
            "frame {frame}: a stepped frame is the frame run_frame makes"
        );
        assert_eq!(
            stepped.debug_cpu().map(|cpu| cpu.pc),
            run.debug_cpu().map(|cpu| cpu.pc),
            "frame {frame}: the same PC at the frame boundary"
        );
    }
}

#[test]
fn peek_has_no_side_effects() {
    let mut peeked = machine();
    let mut plain = machine();
    for _ in 0..3 {
        peeked.run_frame();
        plain.run_frame();
    }
    let before = peeked.save_state();
    for addr in 0u32..=0xFFFF {
        let _ = peeked.debug_peek(addr);
    }
    assert_eq!(
        peeked.save_state(),
        before,
        "a read through the viewer changed the machine's state"
    );
    peeked.run_frame();
    plain.run_frame();
    assert_eq!(peeked.frame_checksum(), plain.frame_checksum());
    assert_eq!(peeked.frames(), plain.frames());
}

#[test]
fn the_memory_tabs_are_the_machines_own_arrays() {
    let mut machine = machine();
    let names: Vec<&str> = machine.debug_views().iter().map(|view| view.name).collect();
    assert_eq!(names, ["VRAM 0", "VRAM 1", "OAM", "WRAM"]);
    // The panel shows the machine's own arrays, not a copy: VRAM 0 is the 8 KiB page, OAM the
    // 160-byte sprite table.
    let vram = machine.debug_views();
    assert_eq!(vram[0].bytes.len(), 0x2000);
    assert_eq!(vram[2].bytes.len(), 0xA0);
}

#[test]
fn a_byte_the_bus_owns_reads_through_peek() {
    let mut machine = machine();
    assert_eq!(machine.debug_peek(0x0100), Some(0x3E), "ROM answers");
    assert_eq!(machine.debug_peek(0x1_0000), None, "there is no 17th bit");
}
