//! The DS's HLE BIOS (`05-ds.md`, slice A): the IRQ entry both CPUs reach through their BIOS window,
//! and the software interrupts a retail title makes at start-up.
//!
//! Hand-assembled programs only: no BIOS image and no commercial ROM is ever committed. Every
//! program here runs on the machine exactly as a title's would, so a test fails when the *machine*
//! is missing a BIOS, not when a helper is.

mod common;

use common::{ArmAsm, SCRATCH, SPIN, image, mov};
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::Side;

/// `msr cpsr_c, #imm` for an 8-bit immediate.
const fn msr_cpsr_c(imm: u32) -> u32 {
    0xE321_F000 | imm
}

/// The ARM9's set-up: high vectors on (control register bit 13, which is what puts the IRQ vector
/// at `$FFFF0018`; libnds does the same), then `r0 = $0B000000 | $0A` (DTCM base `$0B000000`, size
/// field 5, so 16 KiB) written to the DTCM region register.
const SET_DTCM: [u32; 6] = [
    0xEE11_0F10, // mrc p15, 0, r0, c1, c0, 0
    0xE380_0A02, // orr r0, r0, #$2000
    0xEE01_0F10, // mcr p15, 0, r0, c1, c0, 0
    0xE3A0_040B, // mov r0, #$0B000000   (imm 0x0B, rotate 4*2 = 8)
    0xE380_000A, // orr r0, r0, #$0A
    0xEE09_0F11, // mcr p15, 0, r0, c9, c1, 0
];

/// Where the handler sits in either program: word `0x40`, past the set-up code.
const HANDLER_WORD: usize = 0x40;

/// The IRQ handler a title would install: store `mark` at `where_`, acknowledge request bit 0 in
/// `IF`, and return to the BIOS stub that called it. `bx lr` is how a libnds handler leaves.
fn handler(where_: u32, mark: u32) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, where_);
    asm.word(mov(1, mark));
    asm.str(1, 0, 0);
    asm.ldr_lit(2, 0x0400_0214);
    asm.word(mov(1, 1));
    asm.str(1, 2, 0);
    asm.word(0xE12F_FF1E); // bx lr
    asm.finish()
}

/// A program that installs `handler_at` as the user IRQ handler through `pointer`, enables request
/// bit 0 and the master enable, drops to a Supervisor mode with IRQs open, then spins.
///
/// `sp_irq` is the stack the BIOS stub pushes onto — a title sets it before it enables anything.
/// `setup` runs first, for the ARM9's DTCM.
fn irq_program(
    setup: &[u32],
    pointer: u32,
    handler_at: u32,
    sp_irq: u32,
    handler: &[u32],
) -> Vec<u32> {
    let mut asm = ArmAsm::new();
    for word in setup {
        asm.word(*word);
    }
    asm.ldr_lit(1, handler_at);
    asm.ldr_lit(2, pointer);
    asm.str(1, 2, 0); // the user handler pointer
    asm.ldr_lit(2, 0x0400_0208);
    asm.word(mov(1, 1));
    asm.str(1, 2, 0); // IME = 1
    asm.ldr_lit(2, 0x0400_0210);
    asm.str(1, 2, 0); // IE = request bit 0
    asm.word(msr_cpsr_c(0xD2)); // IRQ mode, interrupts masked
    asm.ldr_lit(13, sp_irq);
    asm.word(msr_cpsr_c(0x13)); // Supervisor, interrupts open
    asm.label("spin");
    asm.b("spin");
    let mut words = asm.finish();
    assert!(words.len() <= HANDLER_WORD, "set-up code overruns the handler");
    words.resize(HANDLER_WORD, SPIN);
    words.extend(handler);
    words
}

#[test]
fn an_arm7_irq_reaches_the_user_handler_through_the_bios_stub() {
    // The handler sits at the ARM7's segment + 0x100; the pointer lives at `$0380FFFC`, which
    // GBATEK, *NDS7 Memory Map*, names as "[3FFFFFCh aka 380FFFCh]".
    let handler_at = 0x0238_0000 + 4 * HANDLER_WORD as u32;
    let arm7 = irq_program(
        &[],
        0x0380_FFFC,
        handler_at,
        0x0380_FF00,
        &handler(SCRATCH, 0x77),
    );
    let mut machine = Nds::new(image(&[SPIN], &arm7)).unwrap();

    machine.bus().raise(Side::Arm7, 1);
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x1000],
        0x77,
        "the ARM7's handler ran: `$00000018` led to it"
    );
}

#[test]
fn an_arm9_irq_reaches_the_user_handler_through_the_bios_stub() {
    // The ARM9's pointer sits at DTCM + `$3FFC` (GBATEK, *NDS9 Memory Map*: "The IRQ handler
    // redirects to [DTCM+3FFCh]"), wherever the title put the DTCM — here `$0B000000`, 16 KiB.
    let handler_at = 0x0200_0000 + 4 * HANDLER_WORD as u32;
    let arm9 = irq_program(
        &SET_DTCM,
        0x0B00_3FFC,
        handler_at,
        0x0B00_3F00,
        &handler(SCRATCH + 4, 0x88),
    );
    let mut machine = Nds::new(image(&arm9, &[SPIN])).unwrap();

    machine.bus().raise(Side::Arm9, 1);
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x1004],
        0x88,
        "the ARM9's handler ran: `$FFFF0018` led to it"
    );
}
