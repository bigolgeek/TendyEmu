//! The GBA's ARM7TDMI: `tendy-arm`'s interpreter with the boot state this machine hands a cartridge.
//!
//! M25 DS.S1 moved the decoder and the core into `tendy-arm` (issue #235). Everything a cartridge can
//! observe is still implemented there; this module keeps the two facts that are the *Advance's* and not
//! the instruction set's: the CPSR and the three stack pointers the boot sequence leaves behind, and
//! the ARMv4T instruction-set version.
//!
//! [`Cpu`] dereferences to [`tendy_arm::Cpu`], so `cpu.r[0]`, `cpu.cpsr`, `cpu.step(bus)` and every
//! helper method the BIOS and the debugger use are the core's own.

use std::ops::{Deref, DerefMut};

use tendy_arm::Cpu as Core;

pub use tendy_arm::cpu::{
    BANK_ABT, BANK_COUNT, BANK_FIQ, BANK_IRQ, BANK_SVC, BANK_UND, BANK_USER, FLAG_C, FLAG_F,
    FLAG_I, FLAG_N, FLAG_Q, FLAG_T, FLAG_V, FLAG_Z, FLAGS, MODE_ABT, MODE_FIQ, MODE_IRQ, MODE_MASK,
    MODE_SVC, MODE_SYS, MODE_UND, MODE_USR, VECTOR_ABT, VECTOR_FIQ, VECTOR_IRQ, VECTOR_SWI,
    VECTOR_UND,
};

/// `SP_svc` after the boot sequence (GBATEK, *Default memory usage at 03007FXX*: "SP_svc=03007FE0h").
pub const SP_SVC: u32 = 0x0300_7FE0;
/// `SP_irq` after the boot sequence: "SP_irq=03007FA0h".
pub const SP_IRQ: u32 = 0x0300_7FA0;
/// `SP_usr` (and `SP_sys`) after the boot sequence: "SP_usr=03007F00h".
pub const SP_USR: u32 = 0x0300_7F00;

/// The CPSR a cartridge's first instruction sees: ARM state, System mode, FIQ masked.
///
/// GBATEK, *GBA Cartridge Header*, under the entry-point table: "Note: With all entry points, the
/// CPU is initially set into system mode." *SWI 00h - SoftReset* describes the state the reset
/// restores the same way: it "initializes system, supervisor, and irq stack pointers, sets R0-R12,
/// LR_svc, SPSR_svc, LR_irq, and SPSR_irq to zero, and enters system mode", with the table
/// `GBA 3007FE0h 3007FA0h 3007F00h` for `sp_svc`, `sp_irq`, `sp_sys`.
///
/// So System mode is not a detail: on hardware the cartridge's ordinary call chain runs on
/// `SP_sys` (`$03007F00`), and the 64-byte supervisor area (*Default memory usage at 03007FXX*:
/// "3007FA0h 64 Default area for SP_svc Supervisor Stack (4 words/time)") is used only by the
/// BIOS's own SWI frames, while the 160-byte interrupt area below it holds `SP_irq`'s frames.
/// Booting into SVC instead put both on one pointer: cartridges that never touch the CPSR ran
/// their whole stack down through the interrupt reservation, and four of them died on
/// the first V-Blank.
///
/// **IRQs are unmasked.** G1 masked them; the public BIOS suite says otherwise, because
/// `bios.gba`'s third test sets `DISPSTAT`'s V-Blank enable, `IE` and `IME` and expects its handler
/// to run without ever touching the CPSR — which can only be true if the boot sequence left IRQs
/// enabled. FIQ stays masked, which is unobservable: "the FIQ signal is shortcut to VDD35… there is
/// no way to generate a FIQ by hardware" (GBATEK, *GBA Interrupt Control*).
pub const POST_BOOT_CPSR: u32 = MODE_SYS | FLAG_F;

/// The GBA's CPU. Field access and every instruction step go straight to the shared core.
#[derive(Clone, Debug)]
pub struct Cpu {
    /// The ARM core shared with the DS.
    pub core: Core,
}

impl Cpu {
    /// The boot sequence's state: ARMv4T, System mode, the three stack pointers the BIOS leaves.
    pub fn new() -> Cpu {
        let mut cpu = Cpu { core: Core::new() };
        cpu.core.cpsr = POST_BOOT_CPSR;
        // GBATEK, *Default memory usage at 03007FXX*: the boot sequence leaves a stack pointer in each
        // of the three modes a cartridge runs in, and `SP_usr` (`SP_sys`) is the live one — "The three
        // stack pointers are initially initialized at the TOP of the respective areas: SP_svc=03007FE0h,
        // SP_irq=03007FA0h, SP_usr=03007F00h". The supervisor pair is parked in its bank, not left
        // zeroed, so a cartridge that does switch to SVC still finds the documented stack: on hardware
        // this area is 64 bytes and serves the BIOS's own SWI frames.
        cpu.core.bank_sp_lr[BANK_USER] = [SP_USR, 0];
        cpu.core.bank_sp_lr[BANK_IRQ] = [SP_IRQ, 0];
        cpu.core.bank_sp_lr[BANK_SVC] = [SP_SVC, 0];
        cpu.core.r[13] = SP_USR;
        cpu
    }

    /// The state the boot sequence hands a cartridge: ARM state, System mode, `SP_sys` live, and `PC`
    /// at the entry point the header's branch names.
    pub fn post_boot(entry_point: u32) -> Cpu {
        let mut cpu = Cpu::new();
        cpu.core.r[15] = entry_point;
        cpu
    }

    /// The ARM7TDMI's reset state: Supervisor mode, ARM state, IRQ and FIQ masked, every register
    /// clear and `PC` at `$00000000` (ARM DDI 0084D, *Reset*: the processor starts in Supervisor
    /// mode with both interrupt masks set). A supplied BIOS image boots from here, and its own code
    /// sets the stacks and switches mode; without one the built-in BIOS starts at
    /// [`Cpu::post_boot`] instead.
    pub fn reset() -> Cpu {
        let mut cpu = Cpu { core: Core::new() };
        cpu.core.cpsr = MODE_SVC | FLAG_I | FLAG_F;
        cpu.core.r = [0; 16];
        cpu.core.bank_sp_lr = [[0; 2]; BANK_COUNT];
        cpu
    }

    /// One instruction, through the shared core.
    pub fn step(&mut self, bus: &mut crate::bus::Bus) -> u32 {
        self.core.step(bus)
    }
}

impl Deref for Cpu {
    type Target = Core;

    fn deref(&self) -> &Core {
        &self.core
    }
}

impl DerefMut for Cpu {
    fn deref_mut(&mut self) -> &mut Core {
        &mut self.core
    }
}

impl Default for Cpu {
    fn default() -> Cpu {
        Cpu::new()
    }
}
