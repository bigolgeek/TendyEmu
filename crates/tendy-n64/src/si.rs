//! Serial Interface (SI) registers, 64-byte PIF RAM <-> RDRAM DMA, SI interrupt through MI,
//! and the four controller ports (`0x0480_0000..=0x048F_FFFF`) (n64brew, "Serial Interface").

use crate::controller::{ControllerPort, NUM_PORTS, PakKind};
use crate::mi::{Mi, MiInterrupt};
use crate::pif::{JoybusDevice, PIF_CMD_CHALLENGE, PIF_CMD_JOYBUS, PIF_CMD_OFFSET, Pif};
use crate::rdram::Rdram;
use crate::save::CartSave;
use crate::state::{StateError, StateReader, StateWriter};

/// CPU cycle budget for a 64-byte SI DMA transfer (`RDRAM <-> PIF RAM`).
pub const SI_DMA_CYCLES: u64 = 1_500;

/// `SI_STATUS` bit 0: DMA transfer currently in progress.
pub const SI_STATUS_DMA_BUSY: u32 = 1 << 0;
/// `SI_STATUS` bit 1: direct PIF IO read in progress.
pub const SI_STATUS_IO_BUSY: u32 = 1 << 1;
/// `SI_STATUS` bit 3: DMA/IO collision error.
pub const SI_STATUS_DMA_ERROR: u32 = 1 << 3;
/// `SI_STATUS` bit 12: SI interrupt pending (mirrors `MI_INTERRUPT.SI`, cleared on any write).
pub const SI_STATUS_INTERRUPT: u32 = 1 << 12;

/// Direction of an active 64-byte SI DMA transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiDmaDirection {
    /// `SI_PIF_AD_RD64B` (`0x0480_0004`): PIF RAM -> RDRAM.
    PifToRdram,
    /// `SI_PIF_AD_WR64B` (`0x0480_0010`): RDRAM -> PIF RAM (+ Joybus execution).
    RdramToPif,
}

/// Serial Interface (SI) registers, DMA state, and four controller ports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Si {
    /// `0x00`: `SI_DRAM_ADDR` (24-bit 8-byte-aligned RDRAM address).
    pub dram_addr: u32,
    /// Last PIF address written to `SI_PIF_AD_RD64B` / `SI_PIF_AD_WR64B`.
    pub pif_addr: u32,
    /// `SI_STATUS` bit 0: DMA currently in flight.
    pub dma_busy: bool,
    /// `SI_STATUS` bit 1: IO read busy flag.
    pub io_busy: bool,
    /// `SI_STATUS` bit 3: DMA collision error flag.
    pub dma_error: bool,
    /// `SI_STATUS` bit 12: SI interrupt pending latch.
    pub interrupt: bool,
    /// Direction of active DMA.
    pub dma_dir: SiDmaDirection,
    /// CPU cycles remaining until the active SI DMA finishes.
    pub dma_cycles_remaining: u64,
    /// Four controller ports mapped to PIF Joybus channels `0..=3`.
    pub controllers: [ControllerPort; NUM_PORTS],
}

impl Default for Si {
    fn default() -> Self {
        Self::new()
    }
}

impl Si {
    /// Creates an SI controller in power-on state: port 0 connected with a Controller Pak,
    /// ports `1..=3` disconnected (`NoDevice`).
    pub fn new() -> Self {
        Self {
            dram_addr: 0,
            pif_addr: 0,
            dma_busy: false,
            io_busy: false,
            dma_error: false,
            interrupt: false,
            dma_dir: SiDmaDirection::PifToRdram,
            dma_cycles_remaining: 0,
            controllers: [
                ControllerPort::new(true, PakKind::ControllerPak),
                ControllerPort::disconnected(),
                ControllerPort::disconnected(),
                ControllerPort::disconnected(),
            ],
        }
    }

    /// Resets SI registers and transient controller state while preserving attached pads/paks
    /// and Controller Pak memory contents across console reset.
    pub fn reset(&mut self) {
        self.dram_addr = 0;
        self.pif_addr = 0;
        self.dma_busy = false;
        self.io_busy = false;
        self.dma_error = false;
        self.interrupt = false;
        self.dma_dir = SiDmaDirection::PifToRdram;
        self.dma_cycles_remaining = 0;
        for port in &mut self.controllers {
            port.reset();
        }
    }

    /// Current value of `SI_STATUS` (`0x0480_0018`).
    #[inline]
    pub const fn status(&self) -> u32 {
        let mut s = 0u32;
        if self.dma_busy {
            s |= SI_STATUS_DMA_BUSY;
        }
        if self.io_busy {
            s |= SI_STATUS_IO_BUSY;
        }
        if self.dma_error {
            s |= SI_STATUS_DMA_ERROR;
        }
        if self.interrupt {
            s |= SI_STATUS_INTERRUPT;
        }
        s
    }

    /// Reads an SI register (`0x0480_0000..=0x048F_FFFF`).
    pub fn read_u32(&self, paddr: u32) -> u32 {
        match paddr & 0x1C {
            0x00 => self.dram_addr,
            0x18 => self.status(),
            _ => 0,
        }
    }

    /// Writes an SI register (`0x0480_0000..=0x048F_FFFF`).
    pub fn write_u32(&mut self, paddr: u32, val: u32, mi: &mut Mi) {
        match paddr & 0x1C {
            0x00 => self.dram_addr = val & 0x00FF_FFF8,
            0x04 => self.start_dma(SiDmaDirection::PifToRdram, val),
            0x10 => self.start_dma(SiDmaDirection::RdramToPif, val),
            0x18 => {
                self.interrupt = false;
                self.dma_error = false;
                mi.clear(MiInterrupt::Si);
            }
            _ => {}
        }
    }

    fn start_dma(&mut self, dir: SiDmaDirection, pif_addr: u32) {
        if self.dma_busy {
            self.dma_error = true;
            return;
        }
        self.pif_addr = pif_addr;
        self.dma_dir = dir;
        self.dma_busy = true;
        self.dma_cycles_remaining = SI_DMA_CYCLES;
    }

    /// CPU cycles until the active SI DMA completes, or `u64::MAX` when idle.
    #[inline]
    pub const fn next_event_cycles(&self) -> u64 {
        if self.dma_busy {
            if self.dma_cycles_remaining > 0 {
                self.dma_cycles_remaining
            } else {
                1
            }
        } else {
            u64::MAX
        }
    }

    /// Advances active SI DMA by `cycles` CPU cycles, performing the 64-byte PIF RAM <-> RDRAM
    /// transfer and running Joybus on PIF-RAM write DMA.
    pub fn tick(
        &mut self,
        cycles: u64,
        rdram: &mut Rdram,
        pif: &mut Pif,
        save: &mut CartSave,
        mi: &mut Mi,
    ) {
        if !self.dma_busy {
            return;
        }
        if cycles < self.dma_cycles_remaining {
            self.dma_cycles_remaining -= cycles;
            return;
        }

        self.dma_cycles_remaining = 0;
        self.complete_dma(rdram, pif, save, mi);
    }

    fn complete_dma(&mut self, rdram: &mut Rdram, pif: &mut Pif, save: &mut CartSave, mi: &mut Mi) {
        match self.dma_dir {
            SiDmaDirection::RdramToPif => {
                for (i, slot) in pif.ram.iter_mut().enumerate() {
                    *slot = rdram.dma_read_u8(self.dram_addr.wrapping_add(i as u32));
                }
                // `WR64B` with `0x3F & 0x01` configures the Joybus frame in PIF RAM and clears
                // the trigger bit; the actual Joybus handshakes run when `RD64B` reads PIF RAM
                // back (n64brew, "PIF-NUS", "Serial Interface").
                pif.ram[PIF_CMD_OFFSET] &= !PIF_CMD_JOYBUS;
            }
            SiDmaDirection::PifToRdram => {
                // `RD64B` runs the pending PIF command before copying PIF RAM back into RDRAM:
                // - `0x02` executes the CIC-6105 30-nibble challenge-response at `0x30..=0x3E` and
                //   clears bit `0x02` (n64brew, "PIF-NUS", "CIC-NUS").
                // - Otherwise, if checksum bits `0x20`/`0x40` are clear, Joybus executes across
                //   channels `0..=4` (including repeat polls issued without another `WR64B`).
                if (pif.ram[PIF_CMD_OFFSET] & PIF_CMD_CHALLENGE) != 0 {
                    pif.process_cic6105_challenge();
                } else if (pif.ram[PIF_CMD_OFFSET] & 0x60) == 0 {
                    let eeprom = save.eeprom_mut().map(|dev| dev as &mut dyn JoybusDevice);
                    pif.process_joybus_with(&mut self.controllers, eeprom);
                }
                for (i, &byte) in pif.ram.iter().enumerate() {
                    rdram.dma_write_u8(self.dram_addr.wrapping_add(i as u32), byte);
                }
            }
        }

        self.dma_busy = false;
        self.interrupt = true;
        mi.raise(MiInterrupt::Si);
    }

    /// Writes SI registers and active DMA state (controllers are saved in their own section).
    pub fn save_regs_state(&self, w: &mut StateWriter) {
        w.u32(self.dram_addr);
        w.u32(self.pif_addr);
        w.bool(self.dma_busy);
        w.bool(self.io_busy);
        w.bool(self.dma_error);
        w.bool(self.interrupt);
        w.u8(match self.dma_dir {
            SiDmaDirection::PifToRdram => 0,
            SiDmaDirection::RdramToPif => 1,
        });
        w.u64(self.dma_cycles_remaining);
    }

    /// Reads SI registers and active DMA state into a fresh `Si` with default controllers.
    pub fn load_regs_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let dram_addr = r.u32()?;
        let pif_addr = r.u32()?;
        let dma_busy = r.bool()?;
        let io_busy = r.bool()?;
        let dma_error = r.bool()?;
        let interrupt = r.bool()?;
        let dma_dir = match r.u8()? {
            0 => SiDmaDirection::PifToRdram,
            1 => SiDmaDirection::RdramToPif,
            _ => return Err(StateError::BadValue),
        };
        let dma_cycles_remaining = r.u64()?;
        Ok(Self {
            dram_addr,
            pif_addr,
            dma_busy,
            io_busy,
            dma_error,
            interrupt,
            dma_dir,
            dma_cycles_remaining,
            controllers: [
                ControllerPort::disconnected(),
                ControllerPort::disconnected(),
                ControllerPort::disconnected(),
                ControllerPort::disconnected(),
            ],
        })
    }
}
