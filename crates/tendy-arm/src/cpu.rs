//! The ARM core: register file, banks, pipeline, exceptions and the per-instruction step.
//!
//! Moved from `tendy-gba/src/cpu.rs` in M25 DS.S1 (issue #235). The instruction decoders live in
//! [`crate::arm`] and [`crate::thumb`]; this module owns everything they share. The differences
//! between the GBA's ARM7TDMI and the DS's ARM946E-S are the [`Isa`] flag and [`Cpu::cp15`]; with
//! `Isa::Armv4T` and no CP15 the core is the one the GBA's gate has always run.

use crate::bus::Bus;
use crate::cp15::Cp15;
use crate::version::Isa;

/// CPSR mode field: User.
pub const MODE_USR: u32 = 0x10;
/// CPSR mode field: Fast Interrupt.
pub const MODE_FIQ: u32 = 0x11;
/// CPSR mode field: Interrupt.
pub const MODE_IRQ: u32 = 0x12;
/// CPSR mode field: Supervisor.
pub const MODE_SVC: u32 = 0x13;
/// CPSR mode field: Abort.
pub const MODE_ABT: u32 = 0x17;
/// CPSR mode field: Undefined.
pub const MODE_UND: u32 = 0x1B;
/// CPSR mode field: System.
pub const MODE_SYS: u32 = 0x1F;
/// The mode field of the CPSR.
pub const MODE_MASK: u32 = 0x1F;

/// CPSR bit 31, Negative.
pub const FLAG_N: u32 = 1 << 31;
/// CPSR bit 30, Zero.
pub const FLAG_Z: u32 = 1 << 30;
/// CPSR bit 29, Carry.
pub const FLAG_C: u32 = 1 << 29;
/// CPSR bit 28, Overflow.
pub const FLAG_V: u32 = 1 << 28;

/// The ARMv5TE `Q` flag: sticky saturation, set by the `QADD` family and the DSP instructions, and
/// cleared only by software. It is not in [`FLAGS`], which is the arithmetic NZCV set.
pub const FLAG_Q: u32 = 1 << 27;
/// CPSR bit 7, IRQ disable.
pub const FLAG_I: u32 = 1 << 7;
/// CPSR bit 6, FIQ disable.
pub const FLAG_F: u32 = 1 << 6;
/// CPSR bit 5, Thumb state.
pub const FLAG_T: u32 = 1 << 5;
/// The four condition flags together, the ones an `S`-less instruction must not disturb.
pub const FLAGS: u32 = FLAG_N | FLAG_Z | FLAG_C | FLAG_V;

/// The undefined instruction vector (GBATEK, *Exception Vectors*: "BASE+04h").
pub const VECTOR_UND: u32 = 0x04;
/// The software interrupt vector: "BASE+08h".
pub const VECTOR_SWI: u32 = 0x08;

/// The ARM's Prefetch Abort vector — where an ARM9 `BKPT` goes.
pub const VECTOR_ABT: u32 = 0x0C;
/// The IRQ vector: "BASE+18h".
pub const VECTOR_IRQ: u32 = 0x18;
/// The FIQ vector: "BASE+1Ch".
pub const VECTOR_FIQ: u32 = 0x1C;

/// Register banks: one per privileged mode, plus the user/system pair, which is one set of
/// registers seen through two names.
pub const BANK_FIQ: usize = 0;
pub const BANK_IRQ: usize = 1;
pub const BANK_SVC: usize = 2;
pub const BANK_ABT: usize = 3;
pub const BANK_UND: usize = 4;
pub const BANK_USER: usize = 5;
/// How many register banks there are, and how many `SPSR`s (the user bank has none).
pub const BANK_COUNT: usize = 6;

/// The register file, the status registers and the banks the modes keep.
///
/// Every field is public: the machine's save state is written field by field rather than through a
/// trait, and the tests in `tests/gba.rs` drive the core by hand.
#[derive(Clone, Debug)]
pub struct Cpu {
    /// `R0-R15` of the running mode. Banked registers are swapped in and out of these slots on a
    /// mode change; `R15` always holds the address of the next instruction.
    pub r: [u32; 16],
    /// The current program status register: N/Z/C/V, the IRQ and FIQ masks, Thumb state, mode.
    pub cpsr: u32,
    /// One saved status register per bank — the `SPSR` of each mode that has one. `spsr[2]` is
    /// `SPSR_svc` whether or not the CPU is in SVC mode.
    pub spsr: [u32; BANK_COUNT],
    /// `R13`/`R14` of each bank: the copies that are *not* live. A mode change writes the live pair
    /// here and reads the new mode's pair into [`Cpu::r`]. Index 5 is the user/system pair.
    pub bank_sp_lr: [[u32; 2]; BANK_COUNT],
    /// `R8`-`R12` of FIQ mode, the five registers only FIQ has its own copy of.
    pub fiq_r8_r12: [u32; 5],
    /// `R8`-`R12` of the user bank, parked here while FIQ mode is live. They are the same registers
    /// FIQ mode's copy is separate from, which is why both sets have to be held.
    pub user_r8_r12: [u32; 5],
    /// True between a BIOS `Halt`/`Stop` and the next interrupt: the core waits rather than fetching,
    /// and [`Cpu::step`] charges a cycle without executing anything.
    pub halted: bool,
    /// The comment field of the last software interrupt the core did not service itself, so a caller
    /// can say *which* BIOS call stopped it rather than only that one did.
    pub swi: Option<u32>,
    /// How many software interrupts have been executed. The public suites' failure path is the only
    /// code in them that issues one, so zero here means "no test reported a failure" — the gate the
    /// brief describes by watching the digits, which the suites overwrite with their own scratch.
    pub swi_calls: u64,
    /// Instructions retired since power-on. "How fast is the core" is a question about this number
    /// and the wall clock, not a feeling.
    pub instructions: u64,
    /// The instruction-set version: ARMv4T on the ARM7TDMI, ARMv5TE on the ARM946E-S.
    pub isa: Isa,
    /// CP15 and the TCMs. `None` on the ARM7TDMI, which has neither.
    pub cp15: Option<Cp15>,
    /// Opcodes a store overwrote after the pipeline had already fetched them: `(address, the old
    /// opcode, the `instructions` count of the step that runs it)`. See [`Cpu::step`].
    stale: [(u32, u32, u64); 2],
    /// The last `instructions` count any [`Cpu::stale`] entry is due at: `pipelined` skips the
    /// two-entry scan while the counter is past it.
    stale_due: u64,
}

impl Cpu {
    /// Power-on: every register zero, Supervisor mode, ARM state, IRQ and FIQ masked.
    ///
    /// This is the ARM7TDMI's reset state (ARM DDI 0084D, *Reset*: "the processor starts in
    /// Supervisor mode with both interrupt masks set"). The GBA's boot sequence and the DS's both
    /// build on it; the machine-specific stacks are set by the machine, not here.
    pub fn new() -> Cpu {
        Cpu {
            r: [0; 16],
            cpsr: MODE_SVC | FLAG_I | FLAG_F,
            spsr: [0; BANK_COUNT],
            bank_sp_lr: [[0; 2]; BANK_COUNT],
            fiq_r8_r12: [0; 5],
            user_r8_r12: [0; 5],
            halted: false,
            swi: None,
            swi_calls: 0,
            instructions: 0,
            isa: Isa::Armv4T,
            cp15: None,
            stale: [(0, 0, 0); 2],
            stale_due: 0,
        }
    }

    /// The DS's ARM9: ARMv5TE, with CP15 and its 32 KiB/16 KiB TCMs.
    pub fn arm946e() -> Cpu {
        let mut cpu = Cpu::new();
        cpu.isa = Isa::Armv5Te;
        cpu.cp15 = Some(Cp15::new());
        cpu
    }

    /// True in Thumb state (`CPSR` bit 5).
    pub fn thumb(&self) -> bool {
        self.cpsr & FLAG_T != 0
    }

    /// Switch instruction sets, as `BX` does.
    pub fn set_thumb(&mut self, thumb: bool) {
        if thumb {
            self.cpsr |= FLAG_T;
        } else {
            self.cpsr &= !FLAG_T;
        }
    }

    /// The CPSR's mode field.
    pub fn mode(&self) -> u32 {
        self.cpsr & MODE_MASK
    }

    /// The address of the next instruction: `R15` after the fetch.
    pub fn pc(&self) -> u32 {
        self.r[15]
    }

    /// The program counter as the executing instruction sees it: the address of the instruction plus
    /// eight bytes in ARM state, plus four in Thumb (the ARM7TDMI's three-stage pipeline).
    pub fn pc_value(&self) -> u32 {
        self.pc_read()
    }

    /// What an instruction reads for `R15`: its own address plus 8 (ARM) or plus 4 (Thumb).
    pub fn pc_read(&self) -> u32 {
        self.r[15] + if self.thumb() { 2 } else { 4 }
    }

    /// What the parts of an instruction that read `R15` one fetch later see: plus 12 in ARM state.
    ///
    /// DDI 0084D 4.5.5: "The PC value will be the address of the instruction, plus 8 or 12 bytes […]
    /// If a register is used to specify the shift amount the PC will be 12 bytes ahead." 4.9.4:
    /// "When R15 is the source register (Rd) of a register store (STR) instruction, the stored value
    /// will be address of the instruction plus 12." 4.11.1: "Whenever R15 is stored to memory the
    /// stored value is the address of the STM instruction plus 12." In Thumb the same rules land six
    /// bytes past the instruction, which is this expression with the two-byte pipeline.
    pub fn pc_read_late(&self) -> u32 {
        self.r[15] + if self.thumb() { 4 } else { 8 }
    }

    /// A register operand: `R15` reads as the pipelined program counter, everything else as stored.
    pub fn reg(&self, index: usize) -> u32 {
        if index == 15 {
            self.pc_read()
        } else {
            self.r[index]
        }
    }

    /// A register operand read one fetch later, as `STR`'s source and a register-shifted operand
    /// are. See [`Cpu::pc_read_late`].
    pub fn reg_late(&self, index: usize) -> u32 {
        if index == 15 {
            self.pc_read_late()
        } else {
            self.r[index]
        }
    }

    /// Write a register. A write to `R15` is a branch, and is aligned: GBATEK, *Mis-aligned PC/R15* —
    /// "For ARM code […] R15 is forcibly aligned by clearing the lower two bits. For THUMB code […]
    /// by clearing the lower bit."
    pub fn write_reg(&mut self, index: usize, value: u32) {
        if index == 15 {
            self.branch_to(value);
        } else {
            self.r[index] = value;
        }
    }

    /// Jump, aligning the target to the instruction set's width.
    pub fn branch_to(&mut self, target: u32) {
        self.r[15] = if self.thumb() {
            target & !1
        } else {
            target & !3
        };
    }

    /// A register as a *user-bank* transfer sees it, for the `^` of an `LDM`/`STM` whose list does
    /// not name `R15` (DDI 0084D 4.11.4: "the User bank registers are transferred rather than the
    /// register bank corresponding to the current mode").
    pub fn read_user_reg(&self, index: usize) -> u32 {
        match index {
            8..=12 => {
                if self.mode() == MODE_FIQ {
                    self.user_r8_r12[index - 8]
                } else {
                    self.r[index]
                }
            }
            13 | 14 => self.bank_sp_lr[BANK_USER][index - 13],
            15 => self.pc_read_late(),
            _ => self.r[index],
        }
    }

    /// Write a user-bank register, the other half of the `^` above.
    pub fn write_user_reg(&mut self, index: usize, value: u32) {
        match index {
            8..=12 => {
                if self.mode() == MODE_FIQ {
                    self.user_r8_r12[index - 8] = value;
                } else {
                    self.r[index] = value;
                }
            }
            13 | 14 => self.bank_sp_lr[BANK_USER][index - 13] = value,
            15 => self.branch_to(value),
            _ => self.r[index] = value,
        }
    }

    /// The bank a mode's registers live in. USR, SYS and any value the mode field does not name share
    /// the user bank, which is what the hardware does with a reserved mode.
    pub fn bank_of(mode: u32) -> usize {
        match mode {
            MODE_FIQ => BANK_FIQ,
            MODE_IRQ => BANK_IRQ,
            MODE_SVC => BANK_SVC,
            MODE_ABT => BANK_ABT,
            MODE_UND => BANK_UND,
            _ => BANK_USER,
        }
    }

    /// Swap the live `R13`/`R14` (and FIQ's `R8`-`R12`) for the new mode's.
    fn switch_banks(&mut self, old: u32, new: u32) {
        let old = Cpu::bank_of(old);
        let new = Cpu::bank_of(new);
        if old == new {
            return;
        }
        self.bank_sp_lr[old] = [self.r[13], self.r[14]];
        if old == BANK_FIQ {
            for (index, slot) in self.fiq_r8_r12.iter_mut().enumerate() {
                *slot = self.r[8 + index];
            }
            for (index, slot) in self.user_r8_r12.iter().enumerate() {
                self.r[8 + index] = *slot;
            }
        }
        [self.r[13], self.r[14]] = self.bank_sp_lr[new];
        if new == BANK_FIQ {
            for (index, slot) in self.user_r8_r12.iter_mut().enumerate() {
                *slot = self.r[8 + index];
            }
            for (index, slot) in self.fiq_r8_r12.iter().enumerate() {
                self.r[8 + index] = *slot;
            }
        }
    }

    /// Write the whole CPSR, banking if the mode field changed.
    fn set_cpsr(&mut self, value: u32) {
        self.switch_banks(self.mode(), value & MODE_MASK);
        self.cpsr = value;
    }

    /// `MSR`: write the fields the instruction selected, and carry out a change of mode.
    ///
    /// The `T` bit is not writable through `MSR` (GBATEK: "The T-bit may not be changed; for
    /// THUMB/ARM switching use BX instruction"), and in User mode only the flags byte may change —
    /// on ARMv5TE that byte includes the sticky `Q` bit, which software clears with `MSR`.
    pub fn write_cpsr_fields(&mut self, value: u32, mask: u32) {
        let mut mask = mask & !FLAG_T;
        if self.mode() == MODE_USR {
            mask &= FLAGS | if self.isa.is_v5() { FLAG_Q } else { 0 };
        }
        let value = (self.cpsr & !mask) | (value & mask);
        self.set_cpsr(value);
    }

    /// The `SPSR` of a mode, or `None` for User and System mode, where there is none.
    pub fn spsr_of(&self, mode: u32) -> Option<u32> {
        match Cpu::bank_of(mode) {
            BANK_USER => None,
            bank => Some(self.spsr[bank]),
        }
    }

    /// Take an exception: save the return address and the status register, enter `mode` in ARM state
    /// with IRQs masked (and FIQs too, for FIQ), and jump to `vector`.
    ///
    /// GBATEK, *Actions performed by CPU when entering an exception*. `vector` is an offset into the
    /// vector table; the ARM9's CP15 can move the table to `FFFF0000h` (control bit 13).
    pub fn enter_exception(&mut self, mode: u32, vector: u32, return_address: u32) {
        let old = self.cpsr;
        let bank = Cpu::bank_of(mode);
        if bank != BANK_USER {
            self.spsr[bank] = old;
        }
        let mut cpsr = (old & !(MODE_MASK | FLAG_T)) | mode | FLAG_I;
        if mode == MODE_FIQ {
            cpsr |= FLAG_F;
        }
        self.switch_banks(old & MODE_MASK, mode);
        self.cpsr = cpsr;
        self.r[14] = return_address;
        self.r[15] = self.vector_base().wrapping_add(vector);
    }

    /// Where the exception vectors start: `00000000h`, or `FFFF0000h` when CP15's control bit 13 is
    /// set (the ARM946E-S's high-vector mode).
    pub fn vector_base(&self) -> u32 {
        match &self.cp15 {
            Some(cp15) if cp15.high_vectors() => 0xFFFF_0000,
            _ => 0,
        }
    }

    /// Return from an exception: `CPSR = SPSR_<mode>`. Does nothing in User mode, which has no saved
    /// status register.
    pub fn restore_cpsr(&mut self) {
        if let Some(spsr) = self.spsr_of(self.mode()) {
            self.set_cpsr(spsr);
        }
    }

    /// An instruction the core does not implement: the Undefined Instruction trap. `R14_und` is the
    /// address of the next instruction, which is where `R15` already points, so a handler returns
    /// with `MOVS PC, R14`.
    pub fn undefined_instruction(&mut self) -> u32 {
        let return_address = self.r[15];
        self.enter_exception(MODE_UND, VECTOR_UND, return_address);
        // GBATEK, *Undefined Instruction*: "Execution time: 2S+1I+1N." — four cycles, not five.
        // Every caller (both instruction sets) returns this figure unchanged.
        4
    }

    /// Is the interrupt now due? `IME` gates everything, `IE & IF` is the request (the bus answers
    /// both through [`Bus::irq_pending`]), and the CPSR's `I` bit masks it.
    pub fn pending_interrupt<B: Bus>(&self, bus: &B) -> bool {
        bus.irq_pending() && self.cpsr & FLAG_I == 0
    }

    /// Take the interrupt [`Cpu::pending_interrupt`] said was due.
    ///
    /// `R14_irq` is the address of the *next* instruction plus four, so the handler's
    /// `SUBS PC, R14, #4` continues after the instruction that was interrupted — the offset the
    /// pipeline forces on every exception return.
    pub fn take_interrupt(&mut self) -> u32 {
        let return_address = self.r[15].wrapping_add(4);
        self.enter_exception(MODE_IRQ, VECTOR_IRQ, return_address);
        7
    }

    /// Execute one instruction. Returns the cycles it cost; the caller advances the clock so that a
    /// step taken by a debugger and a step taken by the frame loop charge the machine the same way.
    ///
    /// The cost is the core's own (`S`/`N`/`I` at one cycle each) plus whatever the instruction's
    /// memory accesses owed on top of that — [`Bus::waits`], which the bus fills as it is read
    /// and written and this takes as soon as the instruction is done.
    pub fn step<B: Bus>(&mut self, bus: &mut B) -> u32 {
        bus.begin_instruction(self);
        // A store to `HALTCNT` stops the CPU between instructions (GBATEK, *4000301h - HALTCNT*).
        // Taking it here rather than inside the store keeps the write inside its own instruction.
        if bus.take_halt_request() {
            self.halted = true;
        }
        // An `IntrWait` finishes here, between instructions, when the flag it watches has arrived:
        // the call's caller is already past the `SWI`, so all that is left is to wake the CPU.
        bus.poll_before_interrupt(self);
        if self.pending_interrupt(bus) {
            self.halted = false;
            let cycles = self.take_interrupt();
            return cycles + bus.waits();
        }
        // Work the interrupt cut short (`RegisterRamReset`'s clears, a block copy) runs here, before
        // the caller's instruction after the `SWI`.
        bus.poll_after_interrupt(self);
        if self.halted {
            // A halted core waits for any enabled interrupt, whether or not the CPSR lets it in and
            // whether or not `IME` is set: "the state of CPUs IRQ disable bit in CPSR register, and
            // the IME register are don't care, Halt passes through even if either one has disabled
            // interrupts" (GBATEK, *BIOS Halt Functions*). A BIOS wait is not `Halt`, though, and
            // only its watched flag releases it — that is the bus's `stays_halted`.
            if bus.stays_halted(self) {
                return 1;
            }
            self.halted = false;
        }
        if bus.in_bios(self.r[15]) {
            // An address inside an implemented BIOS means one of the documented operations, not
            // bytes to execute. With an image the bus answers `None` and the region is ordinary code.
            if let Some(cycles) = bus.bios_step(self) {
                return cycles + bus.waits();
            }
        }
        self.instructions += 1;
        // The three-stage pipeline has already fetched the two opcodes after this one, so a store
        // that overwrites them must not change what runs: GBATEK, *GBA Cart Protections* (Classic
        // NES Series): "CPU pipeline (selfmodifying code that shall NOT affect prefetched opcodes)".
        // Only RAM can be overwritten, so only code running from RAM pays for the look-ahead.
        let (pc, size) = (self.r[15], if self.thumb() { 2 } else { 4 });
        let mask = if size == 2 { 0xFFFF } else { u32::MAX };
        let ahead = |bus: &mut B| {
            [
                bus.peek_pipeline(pc.wrapping_add(size)).unwrap_or(0) & mask,
                bus.peek_pipeline(pc.wrapping_add(2 * size)).unwrap_or(0) & mask,
            ]
        };
        let before = bus
            .peek_pipeline(pc.wrapping_add(size))
            .is_some()
            .then(|| ahead(bus));
        let core = if self.thumb() {
            self.step_thumb(bus)
        } else {
            self.step_arm(bus)
        };
        if let Some(before) = before {
            // A branch refills the pipeline from memory, so only straight-line flow keeps it.
            if self.r[15] == pc.wrapping_add(size) {
                let after = ahead(bus);
                for slot in 0..2 {
                    if before[slot] != after[slot] {
                        let at = pc.wrapping_add(size * (slot as u32 + 1));
                        let due = self.instructions + 1 + slot as u64;
                        self.stale[slot] = (at, before[slot], due);
                        self.stale_due = self.stale_due.max(due);
                    }
                }
            }
        }
        core + bus.waits()
    }

    /// `fetched`, unless the pipeline held an older opcode for `pc` that a store has since replaced.
    #[inline]
    pub fn pipelined(&self, pc: u32, fetched: u32) -> u32 {
        if self.instructions > self.stale_due {
            return fetched;
        }
        self.stale
            .iter()
            .find(|&&(at, _, due)| at == pc && due == self.instructions)
            .map_or(fetched, |&(_, old, _)| old)
    }

    /// A software interrupt: the number picks a BIOS call, which the bus implements.
    ///
    /// GBATEK, *How BIOS Processes SWIs*: "SWIs can be called from both within THUMB and ARM mode. In
    /// ARM mode, only the upper 8bit of the 24bit comment field are interpreted" — a Thumb `SWI 06h`
    /// and an ARM `SWI 60000h` are the same call.
    ///
    /// The instruction's own cost is charged by the bus's [`Bus::swi`], because that is where the
    /// machine decides what a software interrupt means here.
    pub fn software_interrupt<B: Bus>(&mut self, comment: u32, bus: &mut B) -> u32 {
        self.swi_calls += 1;
        bus.swi(self, comment)
    }

    // ---------------------------------------------------- memory accesses and the coprocessor

    /// True when either TCM answers data accesses at `addr`.
    fn tcm_maps(&self, addr: u32) -> bool {
        self.cp15.as_ref().is_some_and(|cp15| {
            cp15.itcm_data_index(addr).is_some() || cp15.dtcm_data_index(addr).is_some()
        })
    }

    /// A byte read, through the TCMs first. Where both map an address the instruction TCM wins, as
    /// on the ARM946E-S.
    pub fn load8<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u8 {
        if let Some(cp15) = &self.cp15 {
            if let Some(index) = cp15.itcm_data_index(addr) {
                return cp15.itcm[index];
            }
            if let Some(index) = cp15.dtcm_data_index(addr) {
                return cp15.dtcm[index];
            }
        }
        bus.read8(addr)
    }

    /// A halfword read. A TCM access is two byte accesses, so an unaligned address reads the two
    /// bytes it names rather than the aligned pair a bus might return.
    pub fn load16<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u16 {
        if self.tcm_maps(addr) {
            let low = self.load8(bus, addr);
            let high = self.load8(bus, addr.wrapping_add(1));
            return u16::from_le_bytes([low, high]);
        }
        bus.read16(addr)
    }

    /// A word read. A TCM access reads the aligned word and rotates it right by the address's low
    /// bits — the ARMv5 unaligned `LDR` rule.
    pub fn load32<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        if self.tcm_maps(addr) {
            let aligned = addr & !3;
            let bytes = [
                self.load8(bus, aligned),
                self.load8(bus, aligned.wrapping_add(1)),
                self.load8(bus, aligned.wrapping_add(2)),
                self.load8(bus, aligned.wrapping_add(3)),
            ];
            return u32::from_le_bytes(bytes).rotate_right(8 * (addr & 3));
        }
        bus.read32(addr)
    }

    /// A byte write. Write-only TCM load mode still takes writes.
    pub fn store8<B: Bus>(&mut self, bus: &mut B, addr: u32, value: u8) {
        if let Some(cp15) = &mut self.cp15 {
            if let Some(index) = cp15.itcm_write_index(addr) {
                cp15.itcm[index] = value;
                return;
            }
            if let Some(index) = cp15.dtcm_write_index(addr) {
                cp15.dtcm[index] = value;
                return;
            }
        }
        bus.write8(addr, value);
    }

    pub fn store16<B: Bus>(&mut self, bus: &mut B, addr: u32, value: u16) {
        let mapped = self.cp15.as_mut().is_some_and(|cp15| {
            cp15.itcm_write_index(addr).is_some() || cp15.dtcm_write_index(addr).is_some()
        });
        if mapped {
            // GBATEK, *Mis-aligned STR,STRH,STM,LDM,LDRD,STRD,PUSH,POP*: "The mis-aligned low
            // bit(s) are ignored, the memory access goes to a forcibly aligned (rounded-down)
            // memory address". The TCMs are internal to the core, so the alignment happens here;
            // the bus keeps the full address so an 8-bit save window can pick its byte lane.
            let addr = addr & !1;
            let bytes = value.to_le_bytes();
            self.store8(bus, addr, bytes[0]);
            self.store8(bus, addr.wrapping_add(1), bytes[1]);
            return;
        }
        bus.write16(addr, value);
    }

    pub fn store32<B: Bus>(&mut self, bus: &mut B, addr: u32, value: u32) {
        let mapped = self.cp15.as_mut().is_some_and(|cp15| {
            cp15.itcm_write_index(addr).is_some() || cp15.dtcm_write_index(addr).is_some()
        });
        if mapped {
            // Same forced alignment as `store16`.
            let addr = addr & !3;
            let bytes = value.to_le_bytes();
            for (offset, byte) in bytes.into_iter().enumerate() {
                self.store8(bus, addr.wrapping_add(offset as u32), byte);
            }
            return;
        }
        bus.write32(addr, value);
    }

    /// An opcode fetch: the instruction TCM if it maps `addr`, the bus otherwise.
    pub fn fetch16<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u16 {
        if let Some(cp15) = &self.cp15
            && let Some(index) = cp15.itcm_fetch_index(addr)
        {
            let high = (index + 1) & (cp15.itcm.len() - 1);
            return u16::from_le_bytes([cp15.itcm[index], cp15.itcm[high]]);
        }
        bus.fetch16(addr)
    }

    pub fn fetch32<B: Bus>(&mut self, bus: &mut B, addr: u32) -> u32 {
        if let Some(cp15) = &self.cp15
            && let Some(index) = cp15.itcm_fetch_index(addr)
        {
            let len = cp15.itcm.len();
            let bytes = [
                cp15.itcm[index],
                cp15.itcm[(index + 1) & (len - 1)],
                cp15.itcm[(index + 2) & (len - 1)],
                cp15.itcm[(index + 3) & (len - 1)],
            ];
            return u32::from_le_bytes(bytes);
        }
        bus.fetch32(addr)
    }

    /// `MCR`/`MRC` to CP15, and the Undefined trap for every other coprocessor access — an ARM7TDMI
    /// has no coprocessor at all, and an ARM946E-S has only CP15.
    ///
    /// The condition in bits 31-28 was already honoured by the caller (ARM ARM, *The condition
    /// field*: almost all ARM instructions, coprocessor instructions included, are conditional;
    /// only cond=1111 is the unconditional space, which reaches here as `MCR2`/`MRC2` — ARM ARM,
    /// *Unconditional instruction extension space*, Table A3-7). Bits 27-24 = 1110 with bit 4 set
    /// select `MCR`/`MRC` (ARM ARM, *MCR*/*MRC* instruction encodings).
    pub fn coprocessor(&mut self, op: u32) -> u32 {
        let cp = (op >> 8) & 0xF;
        let is_mcr_mrc = (op >> 24) & 0xF == 0xE && op & 0x10 != 0;
        if !is_mcr_mrc || cp != 15 || self.cp15.is_none() {
            return self.undefined_instruction();
        }
        let op1 = (op >> 21) & 7;
        let crn = (op >> 16) & 0xF;
        let rd = ((op >> 12) & 0xF) as usize;
        let op2 = (op >> 5) & 7;
        let crm = op & 0xF;
        if op & (1 << 20) != 0 {
            // MRC: Rd = CP15 register. If Rd is R15 the condition flags are updated from bits
            // 31-28 of the value and the other 28 bits are ignored (ARM ARM, *MRC*: "If R15 is
            // specified for <Rd>, the condition code flags are updated instead of a general-purpose
            // register"; N=data[31], Z=data[30], C=data[29], V=data[28]).
            let value = match &self.cp15 {
                Some(cp15) => cp15.read(op1, crn, crm, op2),
                None => 0,
            };
            if rd == 15 {
                self.set_flag(FLAG_N, value & FLAG_N != 0);
                self.set_flag(FLAG_Z, value & FLAG_Z != 0);
                self.set_flag(FLAG_C, value & FLAG_C != 0);
                self.set_flag(FLAG_V, value & FLAG_V != 0);
            } else {
                self.write_reg(rd, value);
            }
        } else {
            let value = self.reg(rd);
            let mut wait_for_interrupt = false;
            if let Some(cp15) = &mut self.cp15 {
                wait_for_interrupt = cp15.write(op1, crn, crm, op2, value);
            }
            if wait_for_interrupt {
                // Wait For Interrupt halts the core until an enabled interrupt is requested — the
                // same halt `HALTCNT` and the BIOS `Halt` use (GBATEK, ARM CP15 cache commands).
                self.halted = true;
            }
        }
        3
    }

    // ------------------------------------------------------------- conditions and flags

    /// Evaluate an ARM condition code against the flags. `0xF` is `NV`, never true on ARMv4.
    pub fn condition(&self, cond: u32) -> bool {
        let n = self.cpsr & FLAG_N != 0;
        let z = self.cpsr & FLAG_Z != 0;
        let c = self.cpsr & FLAG_C != 0;
        let v = self.cpsr & FLAG_V != 0;
        match cond {
            0x0 => z,
            0x1 => !z,
            0x2 => c,
            0x3 => !c,
            0x4 => n,
            0x5 => !n,
            0x6 => v,
            0x7 => !v,
            0x8 => c && !z,
            0x9 => !c || z,
            0xA => n == v,
            0xB => n != v,
            0xC => !z && n == v,
            0xD => z || n != v,
            0xE => true,
            _ => false,
        }
    }

    /// Set or clear one CPSR flag.
    pub fn set_flag(&mut self, flag: u32, set: bool) {
        if set {
            self.cpsr |= flag;
        } else {
            self.cpsr &= !flag;
        }
    }

    /// Set N and Z from a result.
    pub fn set_nz(&mut self, value: u32) {
        self.set_flag(FLAG_N, value & 0x8000_0000 != 0);
        self.set_flag(FLAG_Z, value == 0);
    }

    /// `a + b + carry_in`, returning the result, the carry out and the overflow — the three things an
    /// `S` instruction needs. Nothing is written; the caller decides whether to keep it.
    pub fn add_flags(&self, a: u32, b: u32, carry_in: bool) -> (u32, bool, bool) {
        let c = u32::from(carry_in);
        let (sum, one) = a.overflowing_add(b);
        let (sum, two) = sum.overflowing_add(c);
        let overflow = (a ^ sum) & (b ^ sum) & 0x8000_0000 != 0;
        (sum, one || two, overflow)
    }

    /// `a - b - !carry_in`, returning the result, the carry out (a subtraction's carry is "no
    /// borrow") and the overflow.
    pub fn sub_flags(&self, a: u32, b: u32, carry_in: bool) -> (u32, bool, bool) {
        let borrow = u32::from(!carry_in);
        let (diff, one) = a.overflowing_sub(b);
        let (diff, two) = diff.overflowing_sub(borrow);
        let overflow = (a ^ b) & (a ^ diff) & 0x8000_0000 != 0;
        (diff, !(one || two), overflow)
    }

    // ---------------------------------------------------------------- the barrel shifter

    /// A shift by an immediate field, returning the result and the carry out.
    ///
    /// The zero amounts are the special ones (DDI 0084D 4.5.1; GBATEK, *Zero Shift Amount*):
    /// `LSL #0` moves nothing and leaves the carry alone, `LSR #0` is `LSR #32`, `ASR #0` is
    /// `ASR #32`, and `ROR #0` is `RRX`, which shifts the old carry in at the top.
    pub fn shift_by_immediate(
        &self,
        value: u32,
        kind: u32,
        amount: u32,
        carry_in: bool,
    ) -> (u32, bool) {
        match (kind, amount) {
            (0, 0) => (value, carry_in),
            (0, n) => (value << n, (value >> (32 - n)) & 1 != 0),
            (1, 0) => (0, value & 0x8000_0000 != 0),
            (1, n) => (value >> n, (value >> (n - 1)) & 1 != 0),
            (2, 0) => (((value as i32) >> 31) as u32, value & 0x8000_0000 != 0),
            (2, n) => (((value as i32) >> n) as u32, (value >> (n - 1)) & 1 != 0),
            (3, 0) => ((value >> 1) | (u32::from(carry_in) << 31), value & 1 != 0),
            (_, n) => (value.rotate_right(n), (value >> (n - 1)) & 1 != 0),
        }
    }

    /// A shift whose amount is in a register. Only the low byte counts, and 32 and above are the
    /// documented extensions (DDI 0084D 4.5.2): `LSL #32` gives zero with bit 0 as the carry, more
    /// gives zero and no carry; `LSR #32` uses bit 31; `ASR` saturates on bit 31; `ROR` folds the
    /// amount back into 1-32.
    pub fn shift_by_register(
        &self,
        value: u32,
        kind: u32,
        amount: u32,
        carry_in: bool,
    ) -> (u32, bool) {
        let n = amount & 0xFF;
        if n == 0 {
            return (value, carry_in);
        }
        match kind {
            0 if n < 32 => (value << n, (value >> (32 - n)) & 1 != 0),
            0 if n == 32 => (0, value & 1 != 0),
            0 => (0, false),
            1 if n < 32 => (value >> n, (value >> (n - 1)) & 1 != 0),
            1 if n == 32 => (0, value & 0x8000_0000 != 0),
            1 => (0, false),
            2 if n < 32 => (((value as i32) >> n) as u32, (value >> (n - 1)) & 1 != 0),
            2 => (((value as i32) >> 31) as u32, value & 0x8000_0000 != 0),
            _ => {
                let n = n % 32;
                if n == 0 {
                    (value, value & 0x8000_0000 != 0)
                } else {
                    (value.rotate_right(n), (value >> (n - 1)) & 1 != 0)
                }
            }
        }
    }

    /// How many internal cycles a multiply takes, from the multiplier's significant bytes: "m=1 for
    /// Bit 31-8, m=2 for Bit 31-16, m=3 for Bit 31-24, and m=4 otherwise" (GBATEK).
    pub fn multiply_cycles(value: u32, signed: bool) -> u32 {
        let significant = |shift: u32| {
            let top = if signed {
                ((value as i32) >> shift) as u32
            } else {
                value >> shift
            };
            top == 0 || (signed && top == u32::MAX >> shift)
        };
        if significant(8) {
            1
        } else if significant(16) {
            2
        } else if significant(24) {
            3
        } else {
            4
        }
    }
}

impl Default for Cpu {
    fn default() -> Cpu {
        Cpu::new()
    }
}
