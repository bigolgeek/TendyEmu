//! The debugger panel's NES half (issue #48): the registers, the side-effect-free peek, the
//! disassembly, the instruction step and the memory tabs the shared panel asks a machine for.
//!
//! The images are built in code; nothing here reads a commercial ROM.

use tendy_core::Machine;
use tendy_nes::console::ConsoleConfig;
use tendy_nes::machine_impl::{NesImage, NesMachine};

use crate::common;

fn machine() -> NesMachine {
    NesMachine::new(
        common::loop_rom(0, 0),
        NesImage::Cartridge,
        None,
        ConsoleConfig::default(),
    )
    .expect("the harness's own NROM image loads")
}

#[test]
fn instruction_steps_equal_run_frame() {
    let mut run = machine();
    let mut stepped = machine();
    for frame in 1..=60 {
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
    // Every byte of the 16-bit bus, I/O included: `peek` answers RAM and cartridge and `None` for
    // a register a read would spend.
    for addr in 0u32..=0xFFFF {
        let _ = peeked.debug_peek(addr);
    }
    // The peeks changed neither the registers nor the next frame.
    assert_eq!(
        peeked.debug_cpu().map(|cpu| cpu.pc),
        plain.debug_cpu().map(|cpu| cpu.pc)
    );
    peeked.run_frame();
    plain.run_frame();
    assert_eq!(peeked.frame_checksum(), plain.frame_checksum());
    assert_eq!(peeked.frames(), plain.frames());
}

#[test]
fn cpu_and_disassembly_come_from_the_machine() {
    let mut machine = machine();
    // The harness image is a `JMP $8000` at $8000 with all three vectors pointing there.
    let cpu = machine.debug_cpu().expect("the NES answers a debugger");
    assert_eq!(cpu.pc, 0x8000);
    let names: Vec<&str> = cpu.regs.iter().map(|reg| reg.name).collect();
    assert_eq!(names, ["A", "X", "Y", "S", "P", "PC"]);
    let pc = cpu.regs.iter().find(|reg| reg.name == "PC").unwrap();
    assert_eq!(pc.value, 0x8000);
    assert_eq!(cpu.flags.len(), 8, "one letter a status flag");

    let lines = machine.debug_disasm(0x8000, 2);
    assert_eq!(lines[0].addr, 0x8000);
    assert_eq!(lines[0].bytes, vec![0x4C, 0x00, 0x80]);
    assert_eq!(lines[0].text, "JMP $8000");
    // The second line follows the three bytes the jump occupies.
    assert_eq!(lines[1].addr, 0x8003);
}

#[test]
fn a_peek_refuses_an_io_register_and_answers_ram() {
    let mut machine = machine();
    assert!(
        machine.debug_peek(0x2002).is_none(),
        "$2002 is a read side effect"
    );
    assert!(
        machine.debug_peek(0x4015).is_none(),
        "$4015 is a read side effect"
    );
    assert_eq!(machine.debug_peek(0x0000), Some(0), "work RAM answers");
    assert_eq!(
        machine.debug_peek(0x8000),
        Some(0x4C),
        "cartridge ROM answers"
    );
}

#[test]
fn the_memory_tabs_are_the_ppu_arrays() {
    let mut machine = machine();
    let names: Vec<&str> = machine.debug_views().iter().map(|view| view.name).collect();
    assert_eq!(names, ["VRAM", "OAM", "PALETTE"]);
    let views = machine.debug_views();
    assert_eq!(views[0].bytes.len(), 4096);
    assert_eq!(views[1].bytes.len(), 256);
    assert_eq!(views[2].bytes.len(), 32);
}
