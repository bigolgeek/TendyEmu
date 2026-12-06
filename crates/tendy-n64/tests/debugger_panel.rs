//! The debugger panel's Nintendo 64 half (issue #48): the register file, the side-effect-free
//! peek, the MIPS III disassembly, the instruction step and the memory tabs. The machine is a
//! blank console with a program poked into RDRAM; nothing here reads a commercial ROM.

use tendy_core::Machine as _;
use tendy_n64::N64Machine;
use tendy_n64::machine::Machine as Core;

const MIB: usize = 1024 * 1024;

/// A blank console with `addiu r8,r0,#1` then `nop`s at `$0000_0000`; the CPU starts at PC 0.
fn machine() -> N64Machine {
    let mut machine = N64Machine::from_core(Core::blank(4 * MIB));
    machine.core.bus.rdram.write_u32(0, 0x2408_0001); // addiu r8,r0,#1
    machine
}

#[test]
fn cpu_and_disassembly_come_from_the_machine() {
    let mut machine = machine();
    let cpu = machine
        .debug_cpu()
        .expect("the Nintendo 64 answers a debugger");
    assert_eq!(cpu.pc, 0);
    let named: Vec<(&str, u64)> = cpu.regs.iter().map(|reg| (reg.name, reg.value)).collect();
    assert_eq!(named.len(), 35, "R0-R31, HI, LO and PC");
    assert!(named.contains(&("R0", 0)), "R0 is hardwired to zero");
    assert!(named.contains(&("PC", 0)));

    // The VR4300 is big-endian: the instruction's four bytes sit in memory high byte first.
    let insns = machine.debug_disasm(0, 2);
    assert_eq!(insns[0].addr, 0);
    assert_eq!(insns[0].bytes, vec![0x24, 0x08, 0x00, 0x01]);
    assert_eq!(insns[0].text, "ADDIU R8,R0,#1");
    assert_eq!(insns[1].addr, 4);
    assert_eq!(insns[1].text, "NOP");
}

#[test]
fn instruction_steps_equal_run_frame() {
    let mut run = machine();
    let mut stepped = machine();
    for frame in 1..=2 {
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
    for base in [0x0000_0000u32, 0x0400_0000, 0x8000_0000] {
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
    assert_eq!(names, ["RDRAM", "ROM", "SP DMEM", "SP IMEM"]);
    assert_eq!(views[0].bytes.len(), 4 * MIB);
    assert_eq!(views[2].bytes.len(), 0x1000);
}

#[test]
fn a_byte_the_bus_owns_reads_through_peek_and_mmio_is_refused() {
    let mut machine = machine();
    assert_eq!(machine.debug_peek(0), Some(0x24), "RDRAM answers");
    assert_eq!(
        machine.debug_peek(0x8000_0000),
        Some(0x24),
        "the kseg0 alias reads the same RDRAM byte"
    );
    assert_eq!(
        machine.debug_peek(0x0430_0000),
        None,
        "MI is MMIO: a read latches the interrupt register"
    );
}
