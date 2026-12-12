//! What an ARM core needs from the machine it runs in.
//!
//! The GBA's `Bus` and the DS's two CPUs' buses implement this. Everything the core does to memory
//! goes through it; the hooks at the bottom are the places where those machines differ, and each
//! defaults to the ARM core's own behaviour so a bare test bus only has to answer reads and writes.

use crate::cpu::Cpu;

/// The memory and machine state behind one CPU.
pub trait Bus {
    fn read8(&mut self, addr: u32) -> u8;
    fn read16(&mut self, addr: u32) -> u16;
    fn read32(&mut self, addr: u32) -> u32;
    fn write8(&mut self, addr: u32, value: u8);
    fn write16(&mut self, addr: u32, value: u16);
    fn write32(&mut self, addr: u32, value: u32);

    /// An opcode fetch: the same bytes as [`Bus::read16`]/[`Bus::read32`], but priced as a fetch.
    ///
    /// The two are separate because a machine can make them cost different amounts: the GBA's
    /// Game Pak prefetch buffer only helps opcode fetches (see `tendy-gba`'s `bus.rs`).
    fn fetch16(&mut self, addr: u32) -> u16;
    fn fetch32(&mut self, addr: u32) -> u32;

    /// The opcode the pipeline already holds at `addr`, for self-modifying-code emulation; `None`
    /// when code cannot run from there. Only the GBA implements this.
    fn peek_pipeline(&self, _addr: u32) -> Option<u32> {
        None
    }

    /// Start of an instruction: the GBA zeroes its wait bill and latches the BIOS read-protection
    /// region here.
    fn begin_instruction(&mut self, _cpu: &Cpu) {}

    /// The wait cycles this instruction's memory accesses added on top of the core's own `S`/`N`/`I`
    /// count. The machine zeroes the bill at the start of the next instruction, so the value stays
    /// readable after the step returns — the GBA's save state records it, and has since its first version.
    fn waits(&self) -> u32 {
        0
    }

    /// Take a pending "halt the CPU" request made by a store (`HALTCNT` on the GBA).
    fn take_halt_request(&mut self) -> bool {
        false
    }

    /// Between instructions, before an interrupt is considered (`IntrWait`'s wake-up).
    fn poll_before_interrupt(&mut self, _cpu: &mut Cpu) {}

    /// Between instructions, after an interrupt was not taken (`RegisterRamReset`/copy completion).
    fn poll_after_interrupt(&mut self, _cpu: &mut Cpu) {}

    /// Is an interrupt asserted and master-enabled?
    fn irq_pending(&self) -> bool;

    /// Is any interrupt asserted, whether or not it is master-enabled? This is what wakes a halted
    /// core: halt ignores both the CPSR's `I` bit and `IME`.
    fn irq_requested(&self) -> bool;

    /// A halted core stays halted: a BIOS `IntrWait` watches one flag, so an unrelated request does
    /// not release the caller at `bios.wait_pc`.
    fn stays_halted(&self, _cpu: &Cpu) -> bool {
        !self.irq_requested()
    }

    /// Is `addr` inside an implemented BIOS, where the core runs the machine's own code rather than
    /// fetching from memory?
    fn in_bios(&self, _addr: u32) -> bool {
        false
    }

    /// One step of that BIOS code, if `cpu` is parked in it.
    fn bios_step(&mut self, _cpu: &mut Cpu) -> Option<u32> {
        None
    }

    /// A software interrupt. The default takes the architectural SVC exception; the GBA replaces it
    /// with a BIOS call, and the DS will do the same with its own HLE BIOS.
    fn swi(&mut self, cpu: &mut Cpu, _comment: u32) -> u32 {
        let return_address = cpu.r[15];
        cpu.enter_exception(crate::cpu::MODE_SVC, crate::cpu::VECTOR_SWI, return_address);
        3
    }
}
