//! The bus the 65816 core runs over.
//!
//! The core is one implementation for two processors: the S-CPU, over [`Bus`], and later the SA-1
//! (a second 65C816 in the cartridge), over its own decoder. It is **monomorphised**, never a
//! trait object: `Cpu::step<B: CpuBus>` — no `dyn`, no allocation, no virtual call — so the
//! S-CPU's code is the code it was before the trait existed.
//!
//! [`CpuBus`] carries exactly what the core used to reach into `Bus` for: an access and its cost,
//! a cost-free `peek`, internal cycles, the clock, the two interrupt inputs, the exception vector,
//! and the diagnosis ring's hooks. The S-CPU's NMI edge detector and latch live here, in
//! `impl CpuBus for Bus`, because they are the S-CPU's own state (`NMITIMEN`, `RDNMI`, the latch),
//! not the core's.

use crate::FAST_ACCESS;
use crate::addr::Addr;
use crate::bus::Bus;
use crate::cpu::Vector;

/// The machine a [`crate::cpu::Cpu`] steps over.
pub trait CpuBus {
    /// One bus access: serves `addr` and charges its cost to the clock.
    fn read(&mut self, addr: Addr) -> u8;

    /// One bus store: serves it at the start of the access, then charges its cost.
    fn write(&mut self, addr: Addr, value: u8);

    /// The same decode as [`CpuBus::read`], with no cost and no stall: DMA, HDMA and the core's
    /// trace snapshot use this.
    fn peek(&mut self, addr: Addr) -> u8;

    /// `cycles` internal cycles, charged at the machine's own rate.
    fn idle(&mut self, cycles: u32);

    /// The machine's clock now, in master ticks.
    fn now(&self) -> u64;

    /// Samples the NMI input at an instruction boundary: sets `line` to the input's current level
    /// and returns true when the CPU's latch asks for the NMI at this boundary.
    fn poll_nmi(&mut self, line: &mut bool) -> bool;

    /// The IRQ input, as a level.
    fn irq_line(&mut self) -> bool;

    /// The exception vector of `vector`'s kind, for the CPU in emulation (`e`) or native mode.
    fn vector(&mut self, vector: Vector, e: bool) -> u16;

    // ---- the diagnosis hooks: no-ops on a machine with no log ----

    /// True when the machine keeps a read or write ring, so the core stamps the instruction.
    fn logging(&self) -> bool {
        false
    }

    /// Names the instruction the next read or write belongs to.
    fn set_writer(&mut self, _writer: (u8, u16)) {}

    /// The width of the operand read about to happen.
    fn set_read_width(&mut self, _width: u8) {}

    /// The width of the store about to happen.
    fn set_write_width(&mut self, _width: u8) {}
}

impl CpuBus for Bus {
    fn read(&mut self, addr: Addr) -> u8 {
        Bus::read(self, addr)
    }

    fn write(&mut self, addr: Addr, value: u8) {
        Bus::write(self, addr, value)
    }

    fn peek(&mut self, addr: Addr) -> u8 {
        Bus::peek(self, addr)
    }

    fn idle(&mut self, cycles: u32) {
        for _ in 0..cycles {
            self.tick(FAST_ACCESS);
        }
    }

    fn now(&self) -> u64 {
        self.master
    }

    /// The NMI input is `NMITIMEN.7 AND RDNMI.7`; the CPU's internal latch is set on its 0-to-1
    /// and cleared when the NMI is taken (fullsnes "SNES PPU Interrupts": "The CPU includes
    /// another internal NMI flag, which gets set when [4200h].7 AND [4210h].7 changes from 0-to-1,
    /// and gets cleared when the NMI gets executed"). Deriving the edge here, from the level,
    /// is what lets a cartridge clear and re-enable NMI during v-blank and see it run again.
    ///
    /// A `$4200` store raises its edge on the store's own final cycle, and the interrupt check
    /// runs just before that cycle (Anomie, S-CPU §Interrupts), so the store's instruction
    /// cannot see it: the NMI lands after the *next* instruction — fullsnes' latch is "cleared
    /// when the NMI gets executed (which should happen around after the next opcode)".
    /// `CpuIo::write` marks that store; latch it now and take it at the following boundary.
    /// Every other edge keeps this boundary: the v-blank one (`Bus::vblank`), and a pending
    /// latch that a DMA's clock stop deferred to the first instruction after the transfer.
    fn poll_nmi(&mut self, line: &mut bool) -> bool {
        let nmi_src = self.io.nmitimen & 0x80 != 0 && (self.io.nmi_flag || self.cart.nmi());
        let store_edge = self.io.nmi_write_edge;
        self.io.nmi_write_edge = false;
        if (nmi_src && !*line) || store_edge {
            self.nmi_latch = true;
        }
        *line = nmi_src;
        if self.nmi_latch && !store_edge {
            self.nmi_latch = false;
            true
        } else {
            false
        }
    }

    fn irq_line(&mut self) -> bool {
        self.irq_pending()
    }

    fn vector(&mut self, vector: Vector, e: bool) -> u16 {
        let addr = vector.address(e);
        let lo = Bus::read(self, Addr::new(0, addr));
        let hi = Bus::read(self, Addr::new(0, addr.wrapping_add(1)));
        u16::from_le_bytes([lo, hi])
    }

    fn logging(&self) -> bool {
        self.write_log.is_some() || self.read_log.is_some()
    }

    fn set_writer(&mut self, writer: (u8, u16)) {
        self.writer = writer;
    }

    fn set_read_width(&mut self, width: u8) {
        self.read_width = width;
    }

    fn set_write_width(&mut self, width: u8) {
        self.write_width = width;
    }
}
