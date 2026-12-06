//! The debugger panel's Super NES half (issue #48): the 65816 header, the side-effect-free peek
//! rule, the disassembly from the crate's opcode table, the instruction step and the memory tabs.
//! The cartridge is built in code; nothing here reads a commercial ROM.

mod common;

use tendy_core::Machine as _;
use tendy_snes::machine_impl::SnesMachine;

fn machine() -> SnesMachine {
    SnesMachine::new(common::synth_lorom(0x8000, &[0xEA])).expect("the built cartridge is valid")
}

#[test]
fn cpu_and_disassembly_come_from_the_machine() {
    let mut machine = machine();
    let cpu = machine
        .debug_cpu()
        .expect("the Super NES answers a debugger");
    // The harness image's reset vector points at `$00:8000`, which holds `jmp $8003`.
    assert_eq!(cpu.pc, 0x00_8000);
    let named: Vec<(&str, u64)> = cpu.regs.iter().map(|reg| (reg.name, reg.value)).collect();
    assert!(named.contains(&("PB", 0x00)), "the header names the bank");
    assert!(
        named.contains(&("PC", 0x8000)),
        "the header names the offset"
    );
    assert!(
        cpu.flags.contains("E=1"),
        "post-reset the CPU is in emulation mode"
    );

    let insns = machine.debug_disasm(0x00_8000, 2);
    assert_eq!(insns[0].addr, 0x00_8000);
    assert_eq!(insns[0].bytes, vec![0x4C, 0x03, 0x80]);
    assert_eq!(insns[0].text, "JMP $8003");
    // `nop` is one byte, then `bra *` — the listing walks by each instruction's own length.
    assert_eq!(insns[1].addr, 0x00_8003);
    assert_eq!(insns[1].text, "NOP");
}

#[test]
fn instruction_steps_equal_run_frame() {
    let mut run = machine();
    let mut stepped = machine();
    for frame in 1..=10 {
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
    // WRAM, the low WRAM mirror, the ROM window and the I/O range, which is refused — every one
    // of these would spend a register if it were read through `Bus::read`.
    for base in [0x00_0000u32, 0x00_2000, 0x00_8000, 0x7E_0000] {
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
    assert_eq!(names, ["WRAM", "VRAM", "OAM", "APU RAM"]);
    assert_eq!(views[0].bytes.len(), 0x2_0000);
    assert_eq!(views[3].bytes.len(), 0x1_0000);
}

#[test]
fn a_byte_the_bus_owns_reads_through_peek_and_io_is_refused() {
    let mut machine = machine();
    assert_eq!(machine.debug_peek(0x00_8000), Some(0x4C), "the ROM answers");
    assert_eq!(
        machine.debug_peek(0x00_2100),
        None,
        "$2100 is I/O: a read would spend the register"
    );
    assert_eq!(
        machine.debug_peek(0x7E_0000),
        Some(0),
        "WRAM is answered from its own array"
    );
}
