//! The SA-1's Super MMC: four bank registers, each mapping one 1 MiB ROM block into a LoROM and a
//! HiROM window.
//!
//! fullsnes "SNES Cart SA-1 Memory Control": "2220h SNES CXB - Set Super MMC Bank C - Hirom
//! C0h-CFh / LoRom 00h-1Fh (W) 2221h SNES DXB - Set Super MMC Bank D - Hirom D0h-DFh / LoRom
//! 20h-3Fh (W) 2222h SNES EXB - Set Super MMC Bank E - Hirom E0h-EFh / LoRom 80h-9Fh (W) 2223h
//! SNES FXB - Set Super MMC Bank F - Hirom F0h-FFh / LoRom A0h-BFh (W) 0-2 Select 1Mbyte ROM-Bank
//! (0..7) 3-6 Not used (should be 0) 7 Map 1Mbyte ROM-Bank (0=To HiRom, 1=To LoRom and HiRom) If
//! LoRom mapping is disabled (bit7=0), then first 2 MByte of ROM are mapped to 00h-3Fh, and next
//! 2 MByte to 80h-BFh. The registers do affect both SNES and SA-1 mapping."
//!
//! The disabled LoROM window shows the fixed slice the quoted sentence gives: window 0 the first
//! MiB, window 1 the second, window 2 the third, window 3 the fourth. Whether one register's bit 7
//! disables its LoROM window or all four is `UNVERIFIED:` and this model is per window (spec 02
//! §2.5).

/// The four bank registers `$2220`-`$2223`.
#[derive(Clone)]
pub struct Mmc {
    /// `$2220`, window 0: banks `$00-$1F` (LoROM) and `$C0-$CF` (HiROM).
    pub cx: u8,
    /// `$2221`, window 1: banks `$20-$3F` and `$D0-$DF`.
    pub dx: u8,
    /// `$2222`, window 2: banks `$80-$9F` and `$E0-$EF`.
    pub ex: u8,
    /// `$2223`, window 3: banks `$A0-$BF` and `$F0-$FF`.
    pub fx: u8,
}

impl Mmc {
    /// Power-on: `$2220-$2223` = `00h, 01h, 02h, 03h` (fullsnes "SNES Cart SA-1 I/O Map").
    pub fn new() -> Mmc {
        Mmc {
            cx: 0x00,
            dx: 0x01,
            ex: 0x02,
            fx: 0x03,
        }
    }

    fn register(&self, window: usize) -> u8 {
        match window {
            0 => self.cx,
            1 => self.dx,
            2 => self.ex,
            _ => self.fx,
        }
    }

    /// The offset inside the padded image a LoROM window address maps to.
    ///
    /// `bank` is one of `$00-$1F`, `$20-$3F`, `$80-$9F` or `$A0-$BF`, and `offset` is
    /// `$8000-$FFFF`; the caller has already checked both.
    pub fn lorom(&self, bank: u8, offset: u16, rom_mask: usize) -> usize {
        let window = if bank < 0x40 {
            usize::from(bank >> 5)
        } else {
            usize::from((bank - 0x80) >> 5) + 2
        };
        let reg = self.register(window);
        let base = if reg & 0x80 != 0 {
            usize::from(reg & 0x07) << 20
        } else {
            window << 20
        };
        (base | (usize::from(bank & 0x1F) << 15) | (usize::from(offset) & 0x7FFF)) & rom_mask
    }

    /// The offset inside the padded image a HiROM window address maps to.
    ///
    /// `bank` is one of `$C0-$FF`; bit 7 of the register does not gate this window — the table in
    /// the module docs gives `$C0-$CF` the register's block unconditionally.
    pub fn hirom(&self, bank: u8, offset: u16, rom_mask: usize) -> usize {
        let window = usize::from((bank - 0xC0) >> 4);
        let reg = self.register(window);
        let base = usize::from(reg & 0x07) << 20;
        (base | (usize::from(bank & 0x0F) << 16) | usize::from(offset)) & rom_mask
    }
}

impl Default for Mmc {
    fn default() -> Mmc {
        Mmc::new()
    }
}
