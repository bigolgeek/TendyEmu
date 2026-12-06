//! The debugger panel's Advance half (issue #48): the register file, the side-effect-free peek,
//! the ARM/Thumb disassembly, the instruction step and the memory tabs the shared panel asks a
//! machine for. The cartridge is built in code; nothing here reads a commercial ROM.

mod common;

use tendy_core::Machine as _;
use tendy_gba::GbaMachine;

fn machine() -> GbaMachine {
    GbaMachine::new(common::mode3_image(), None).expect("the built cartridge is valid")
}

#[test]
fn cpu_and_disassembly_come_from_the_machine() {
    let mut machine = machine();
    let cpu = machine.debug_cpu().expect("the Advance answers a debugger");
    // GBATEK's post-boot state: the CPU starts at the cartridge header's entry point, in ARM state.
    assert_eq!(cpu.pc, 0x0800_00C0);
    assert!(cpu.flags.contains("ARM"), "the CPSR line names ARM state");
    let named: Vec<(&str, u64)> = cpu.regs.iter().map(|reg| (reg.name, reg.value)).collect();
    assert!(
        named.contains(&("PC", 0x0800_00C0)),
        "the header names the PC"
    );
    assert_eq!(named.len(), 16, "R0-R15, with SP, LR and PC");

    // The entry word is `ldr r0,[pc,#0x50]`; the listing is the machine's own ARM decode.
    let insns = machine.debug_disasm(0x0800_00C0, 1);
    assert_eq!(insns.len(), 1);
    assert_eq!(insns[0].bytes, vec![0x50, 0x00, 0x9F, 0xE5]);
    assert_eq!(insns[0].text, "LDR R0,[PC,#+$50]");
    // The cartridge's first word is ARM `B $080000C0`, the branch the entry takes.
    assert_eq!(machine.debug_disasm(0x0800_0000, 1)[0].text, "B $080000C0");
}

#[test]
fn instruction_steps_equal_run_frame() {
    let mut run = machine();
    let mut stepped = machine();
    for frame in 1..=8 {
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
    // The regions the viewer answers: the cartridge, both RAMs, the palette, VRAM, OAM.
    for base in [
        0x0800_0000u32,
        0x0200_0000,
        0x0300_0000,
        0x0500_0000,
        0x0600_0000,
        0x0700_0000,
    ] {
        for offset in (0..0x1_0000).step_by(97) {
            let _ = peeked.debug_peek(base + offset);
        }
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
    let views = machine.debug_views();
    let names: Vec<&str> = views.iter().map(|view| view.name).collect();
    assert_eq!(names, ["VRAM", "PALETTE", "OAM", "EWRAM", "IWRAM"]);
    assert_eq!(views[0].bytes.len(), 0x1_8000);
    assert_eq!(views[4].bytes.len(), 0x8000);
}

#[test]
fn a_byte_the_bus_owns_reads_through_peek() {
    let mut machine = machine();
    assert_eq!(
        machine.debug_peek(0x0800_0000),
        Some(0x2E),
        "the ROM answers"
    );
    assert_eq!(
        machine.debug_peek(0x0400_0000),
        None,
        "the I/O page is not answered: a read would spend the register"
    );
}
