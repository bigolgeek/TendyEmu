//! Nintendo 64 RDRAM Interface (RI) registers (`0x0470_0000..=0x047F_FFFF`)
//! (n64brew, "RDRAM Interface").

use crate::state::{StateError, StateReader, StateWriter};

/// RDRAM Interface (RI) register block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ri {
    /// `0x00`: `RI_MODE` (bits `3:0`).
    pub mode: u32,
    /// `0x04`: `RI_CONFIG` (bits `6:0`).
    pub config: u32,
    /// `0x08`: `RI_CURRENT_LOAD` (write-only trigger).
    pub current_load: u32,
    /// `0x0C`: `RI_SELECT` (bits `6:0`; 0 at cold reset, `0x14` after IPL3 init).
    pub select: u32,
    /// `0x10`: `RI_REFRESH` (bits `19:0`).
    pub refresh: u32,
    /// `0x14`: `RI_LATENCY` (bits `3:0`).
    pub latency: u32,
    /// `0x18`: `RI_RERROR` (bits `1:0`, cleared on write).
    pub rerror: u32,
    /// `0x1C`: `RI_WERROR` (cleared on write).
    pub werror: u32,
}

impl Ri {
    /// Creates RI registers in cold-reset state (`select == 0` so IPL3 runs RDRAM sizing).
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets RI registers to cold-reset state.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Populates post-IPL3 RI defaults used by HLE boot (`boot_hle_ipl3`).
    pub fn set_post_ipl3_defaults(&mut self) {
        self.mode = 0x0E;
        self.config = 0x40;
        self.current_load = 0;
        self.select = 0x14;
        self.refresh = 0x0006_3634;
        self.latency = 0x05;
        self.rerror = 0;
        self.werror = 0;
    }

    /// Reads an RI register (`paddr` in `0x0470_0000..=0x047F_FFFF`).
    pub fn read_u32(&self, paddr: u32) -> u32 {
        match paddr & 0x1C {
            0x00 => self.mode & 0x0F,
            0x04 => self.config & 0x7F,
            0x08 => 0,
            0x0C => self.select & 0x7F,
            0x10 => self.refresh & 0x000F_FFFF,
            0x14 => self.latency & 0x0F,
            0x18 => self.rerror & 0x03,
            0x1C => 0,
            _ => 0,
        }
    }

    /// Writes an RI register (`paddr` in `0x0470_0000..=0x047F_FFFF`).
    pub fn write_u32(&mut self, paddr: u32, val: u32) {
        match paddr & 0x1C {
            0x00 => self.mode = val & 0x0F,
            0x04 => self.config = val & 0x7F,
            0x08 => self.current_load = val,
            0x0C => self.select = val & 0x7F,
            0x10 => self.refresh = val & 0x000F_FFFF,
            0x14 => self.latency = val & 0x0F,
            0x18 => self.rerror = 0,
            0x1C => self.werror = 0,
            _ => {}
        }
    }

    /// Writes all RI registers.
    pub fn save_state(&self, w: &mut StateWriter) {
        for v in [
            self.mode,
            self.config,
            self.current_load,
            self.select,
            self.refresh,
            self.latency,
            self.rerror,
            self.werror,
        ] {
            w.u32(v);
        }
    }

    /// Reads all RI registers into a fresh `Ri`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        Ok(Self {
            mode: r.u32()?,
            config: r.u32()?,
            current_load: r.u32()?,
            select: r.u32()?,
            refresh: r.u32()?,
            latency: r.u32()?,
            rerror: r.u32()?,
            werror: r.u32()?,
        })
    }
}
