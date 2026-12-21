//! The lid (#272): the ARM7's hinge bit in `EXTKEYIN` and the hinge interrupt.
//!
//! GBATEK, *DS Keypad*: `4000136h - NDS7 - EXTKEYIN`, bit 7 is "Hinge/folded (0=Open, 1=Closed)",
//! and "The hinge generates an interrupt request (there seems to be no way to disable this,
//! unlike as for all other IRQ sources), however, the interrupt execution can be disabled in IE
//! register". GBATEK, *DS Interrupts*: request bit 22, NDS7 only, "Screens unfolding" — the
//! request is raised when the lid opens, not when it closes.

mod common;

use common::{ARM7_ENTRY, ArmAsm, SCRATCH, SPIN, image};
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;
use tendy_nds::irq;

/// Where the ARM7 writes its lid readings, clear of the ARM9's slot.
const SCRATCH7: u32 = SCRATCH + 0x10;
/// The ARM7's `IF` request flags.
const ARM7_IF: u32 = 0x0400_0214;
/// The ARM7's user IRQ handler pointer and stack (GBATEK, *NDS7 Memory Map*).
const ARM7_POINTER: u32 = 0x0380_FFFC;
const ARM7_SP_IRQ: u32 = 0x0380_FF00;
/// Where the user handler sits: word `0x40`, past the set-up code.
const HANDLER_WORD: usize = 0x40;

/// `swi #number`, ARM state: the number sits in bits 16-23 of the comment field.
const fn swi(number: u32) -> u32 {
    0xEF00_0000 | (number << 16)
}

/// The ARM7 program: every iteration stores `EXTKEYIN` at `SCRATCH7` and `IF` at `SCRATCH7 + 4`.
fn read_loop() -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(1, 0x0400_0136); // EXTKEYIN
    asm.ldr_lit(3, SCRATCH7);
    asm.label("again");
    asm.word(0xE1D1_20B0); // ldrh r2, [r1]
    asm.word(0xE1C3_20B0); // strh r2, [r3]
    asm.ldr_lit(1, ARM7_IF);
    asm.ldr(2, 1, 0);
    asm.str(2, 3, 4);
    asm.ldr_lit(1, 0x0400_0136);
    asm.b("again");
    asm.finish()
}

fn half(machine: &Nds, addr: u32) -> u16 {
    let ram = machine.main_ram();
    let at = (addr - 0x0200_0000) as usize;
    u16::from_le_bytes([ram[at], ram[at + 1]])
}

fn word(machine: &Nds, addr: u32) -> u32 {
    let ram = machine.main_ram();
    let at = (addr - 0x0200_0000) as usize;
    u32::from_le_bytes(ram[at..at + 4].try_into().unwrap())
}

#[test]
fn the_hinge_bit_reads_closed_while_closed_and_open_again_after() {
    let mut machine = Nds::new(image(&[SPIN], &read_loop())).unwrap();
    machine.run_frame();
    assert_eq!(
        half(&machine, SCRATCH7),
        0x007F,
        "open: X and Y up, pen up, hinge open"
    );
    assert_eq!(
        word(&machine, SCRATCH7 + 4) & irq::LID,
        0,
        "nothing has asked for the hinge interrupt yet"
    );

    machine.set_lid(true);
    machine.run_frame();
    assert_eq!(
        half(&machine, SCRATCH7),
        0x00FF,
        "closed: bit 7 is the hinge, 1 while folded"
    );
    assert_eq!(
        word(&machine, SCRATCH7 + 4) & irq::LID,
        0,
        "closing the lid asks for no interrupt: bit 22 is screens unfolding"
    );

    machine.set_lid(false);
    machine.run_frame();
    assert_eq!(half(&machine, SCRATCH7), 0x007F, "open again");
    assert_ne!(
        word(&machine, SCRATCH7 + 4) & irq::LID,
        0,
        "opening the lid sets request bit 22 (GBATEK, DS Interrupts)"
    );
}

/// The user handler: store `mark` at `SCRATCH`, acknowledge request bit 22, return through `bx lr`.
fn hinge_handler() -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, SCRATCH);
    asm.ldr_lit(1, 0x77);
    asm.str(1, 0, 0);
    asm.ldr_lit(2, ARM7_IF);
    asm.ldr_lit(1, irq::LID);
    asm.str(1, 2, 0);
    asm.word(0xE12F_FF1E); // bx lr
    asm.finish()
}

/// An ARM7 program that enables the requests in `ie`, sets `IME`, opens the IRQ handler pointer
/// and `sp_irq`, then waits in `Halt` (`swi #06h`) for an enabled interrupt. It counts each
/// return from `Halt` at `SCRATCH + 8`.
fn halting_program(ie: u32) -> Vec<u32> {
    let handler_at = ARM7_ENTRY + 4 * HANDLER_WORD as u32;
    let mut asm = ArmAsm::new();
    asm.ldr_lit(1, handler_at);
    asm.ldr_lit(2, ARM7_POINTER);
    asm.str(1, 2, 0);
    asm.ldr_lit(2, 0x0400_0208);
    asm.ldr_lit(1, 1);
    asm.str(1, 2, 0); // IME = 1
    asm.ldr_lit(2, 0x0400_0210);
    asm.ldr_lit(1, ie);
    asm.str(1, 2, 0); // IE
    asm.ldr_lit(2, 0x0400_0004);
    asm.ldr_lit(1, 0x0008);
    asm.word(0xE1C2_10B0); // strh r1, [r2]: DISPSTAT V-Blank IRQ enabled
    asm.word(0xE321_F0D2); // msr cpsr_c, #0xD2: IRQ mode, interrupts masked
    asm.ldr_lit(13, ARM7_SP_IRQ);
    asm.word(0xE321_F013); // msr cpsr_c, #0x13: Supervisor, interrupts open
    asm.ldr_lit(5, SCRATCH + 8);
    asm.label("again");
    asm.word(swi(0x06)); // Halt
    asm.ldr(0, 5, 0);
    asm.word(0xE280_0001); // add r0, r0, #1
    asm.str(0, 5, 0);
    asm.b("again");
    let mut words = asm.finish();
    assert!(words.len() <= HANDLER_WORD, "set-up overruns the handler");
    words.resize(HANDLER_WORD, SPIN);
    words.extend(hinge_handler());
    words
}

#[test]
fn opening_the_lid_wakes_halt_when_the_hinge_request_is_enabled() {
    let mut machine = Nds::new(image(&[SPIN], &halting_program(irq::LID))).unwrap();
    machine.run_frame();
    assert_eq!(
        word(&machine, SCRATCH),
        0,
        "no interrupt before the lid moves"
    );

    machine.set_lid(true);
    machine.run_frame();
    assert_eq!(
        word(&machine, SCRATCH),
        0,
        "closing the lid raises no request"
    );
    assert_eq!(
        word(&machine, SCRATCH + 8),
        0,
        "the ARM7 stays halted while the lid is closed"
    );

    machine.set_lid(false);
    machine.run_frame();
    assert_eq!(
        word(&machine, SCRATCH),
        0x77,
        "opening the lid set IF.22, the enabled request woke the ARM7 and its handler ran"
    );
}

#[test]
fn opening_the_lid_does_not_wake_halt_without_the_request_enabled() {
    // IE names another request (GBA-Slot, bit 13) and leaves the hinge (bit 22) disabled; the
    // request flag is still raised by the hardware, but the CPU must ignore it
    // (GBATEK, DS Keypad: "the interrupt execution can be disabled in IE register").
    let mut machine = Nds::new(image(&[SPIN], &halting_program(irq::GBA_SLOT))).unwrap();
    machine.run_frame();
    machine.set_lid(true);
    machine.run_frame();
    machine.set_lid(false);
    machine.run_frame();
    assert_eq!(
        word(&machine, SCRATCH),
        0,
        "IE has no hinge bit: the ARM7 did not take the interrupt"
    );
    assert_eq!(word(&machine, SCRATCH + 8), 0, "and did not wake from Halt");
    assert_ne!(
        machine.bus().irq_flags(Side::Arm7) & irq::LID,
        0,
        "the request itself is unconditional: GBATEK says there is no way to disable it"
    );
}
