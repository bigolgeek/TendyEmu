// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/memory/.
//
// Upstream notice (src/core/memory/dma.cpp at that commit):
//
//     Copyright 2019-2026 Hydr8gon
//
//     This file is part of NooDS.
//
//     NooDS is free software: you can redistribute it and/or modify it
//     under the terms of the GNU General Public License as published by
//     the Free Software Foundation, either version 3 of the License, or
//     (at your option) any later version.
//
//     NooDS is distributed in the hope that it will be useful, but
//     WITHOUT ANY WARRANTY; without even the implied warranty of
//     MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the GNU
//     General Public License for more details.
//
//     You should have received a copy of the GNU General Public License
//     along with NooDS. If not, see <https://www.gnu.org/licenses/>.
//! The DS's eight DMA channels: four on each CPU, their registers, and what one store means.
//!
//! GBATEK, *DS DMA Transfers*: "The DS includes four DMA channels for each CPU ... working more or
//! less the same as on GBA", with the SAD and DAD registers widened to 32 bits and the word count
//! expanded to 21 bits. The control half of the register keeps the GBA's layout, shifted up:
//!
//! ```text
//! bits 0-20   word count (0 means the field's maximum: 200000h, or 4000h on the ARM7's DMA0-2)
//! bits 21-22  destination control (0 increment, 1 decrement, 2 fixed, 3 increment/reload)
//! bits 23-24  source control (0 increment, 1 decrement, 2 fixed, 3 prohibited)
//! bit  25     repeat
//! bit  26     transfer type (0 = 16-bit units, 1 = 32-bit)
//! bits 27-29  start timing (NDS9: 0 immediately, 1 V-Blank, 2 H-Blank, 3+ the display, the two
//!             cartridge slots and the geometry FIFO; NDS7: bit 27 unused, so 0 and 1 as the GBA,
//!             2 the DS cartridge, 3 wireless or the GBA slot)
//! bit  30     interrupt when the transfer ends
//! bit  31     enable — clearing to zero on the last unit unless the repeat bit keeps it
//! ```
//!
//! The GBA's "Game Pak DRQ" bit is gone; on the NDS9 the DS uses that place for the third start
//! timing bit (GBATEK: "The gamepak bit (Bit 27) has been removed (on the NDS9 the bit is used to
//! expand the mode setting to 3bits)").
//!
//! **Where the state lives.** The registers are the I/O page's bytes; the walking source,
//! destination and counter are live state ([`Channel`]) that only the transfer changes, and they
//! reload from the registers when the enable bit rises from 0 to 1 — "the hardware does NOT change
//! the content of these registers during or after the transfer".
//!
//! Start timings that are events (the display's and the cartridge slots') call
//! [`crate::bus::Bus::trigger_dma`]. The geometry FIFO's timing is different: `GXSTAT` bit 25 is a
//! request *level*, so a channel in [`GEOMETRY_MODE`] also moves from its control store while the
//! FIFO has room, in bursts of at most [`GEOMETRY_BURST`] units (GBATEK, "GXFIFO Access via DMA").

use crate::bus::Side;

/// How many channels each CPU has.
pub const CHANNELS: usize = 4;

/// `DMA0SAD`'s offset in the I/O page.
pub const BASE: usize = 0xB0;
/// The stride from one channel's block to the next: SAD, DAD, CNT.
pub const STRIDE: usize = 12;
/// The control/count register's offset inside a channel's block.
pub const CNT: usize = 8;
/// `DMA0FILL`'s offset: sixteen bytes of fill data the channels can read as a fixed source.
pub const FILL_BASE: usize = 0xE0;

/// The word-count field.
pub const COUNT_MASK: u32 = 0x001F_FFFF;
/// Destination control, bits 21-22.
pub const DEST_SHIFT: u32 = 21;
/// Source control, bits 23-24.
pub const SOURCE_SHIFT: u32 = 23;
/// Bit 25: repeat the transfer on every trigger instead of ending.
pub const REPEAT: u32 = 1 << 25;
/// Bit 26: 32-bit units instead of 16-bit.
pub const WORD_UNITS: u32 = 1 << 26;
/// The start-timing field, bits 27-29.
pub const MODE_SHIFT: u32 = 27;
/// Bit 30: request an interrupt when the transfer ends.
pub const IRQ: u32 = 1 << 30;
/// Bit 31: enabled.
pub const ENABLE: u32 = 1 << 31;
/// The NDS9 start timing that serves the geometry FIFO's "less than half full" request (GBATEK,
/// "GXFIFO Access via DMA").
pub const GEOMETRY_MODE: u32 = 7;
/// How many units one geometry-FIFO request moves at most: GBATEK, "the DMA does then write 112
/// words to the GXFIFO register (or less, if the remaining transfer length gets zero)".
pub const GEOMETRY_BURST: u32 = 112;

/// True for an I/O offset inside a channel's register block.
pub fn owns(offset: usize) -> bool {
    (BASE..BASE + CHANNELS * STRIDE).contains(&offset)
}

/// The channel an I/O offset belongs to.
pub fn channel(offset: usize) -> usize {
    (offset - BASE) / STRIDE
}

/// The start timing the control word selects.
pub fn mode(cnt: u32) -> u32 {
    (cnt >> MODE_SHIFT) & 7
}

/// The unit size in bytes: 4 when bit 26 is set, 2 otherwise.
pub fn unit(cnt: u32) -> u32 {
    if cnt & WORD_UNITS != 0 { 4 } else { 2 }
}

/// Destination control: 0 increment, 1 decrement, 2 fixed, 3 increment and reload.
pub fn dest_control(cnt: u32) -> u32 {
    (cnt >> DEST_SHIFT) & 3
}

/// Source control: 0 increment, 1 decrement, 2 fixed (3 is prohibited).
pub fn source_control(cnt: u32) -> u32 {
    (cnt >> SOURCE_SHIFT) & 3
}

/// True when the channel repeats on every trigger.
pub fn repeat(cnt: u32) -> bool {
    cnt & REPEAT != 0
}

/// True when the channel asks for an interrupt at the end of a transfer.
pub fn irq(cnt: u32) -> bool {
    cnt & IRQ != 0
}

/// True while the channel is enabled.
pub fn enabled(cnt: u32) -> bool {
    cnt & ENABLE != 0
}

/// One channel's walking state: where it is reading, where it is writing, and how many units are
/// left. None of it is a register a program can read back; it reloads from the registers when the
/// channel is started.
#[derive(Clone, Copy, Debug, Default)]
pub struct Channel {
    pub src: u32,
    pub dst: u32,
    pub remaining: u32,
}

/// One CPU's four channels.
#[derive(Clone, Copy, Debug, Default)]
pub struct Dma {
    pub ch: [Channel; CHANNELS],
}

impl Dma {
    pub fn new() -> Dma {
        Dma::default()
    }
}

/// The address masks one CPU's channel applies to its registers. The ARM9 reaches all 28 bits;
/// the ARM7's channel 0 source and channels 0-2 destinations stop at 27 (GBATEK, *Source and
/// Destination Address and Word Count Registers*, and the DS's own note that the ARM7 keeps the
/// GBA's restrictions).
pub fn masks(side: Side, channel: usize) -> (u32, u32, u32) {
    match side {
        Side::Arm9 => (0x0FFF_FFFF, 0x0FFF_FFFF, COUNT_MASK),
        Side::Arm7 => {
            let src = if channel == 0 {
                0x07FF_FFFF
            } else {
                0x0FFF_FFFF
            };
            let dst = if channel == 3 {
                0x0FFF_FFFF
            } else {
                0x07FF_FFFF
            };
            let count = if channel == 3 { COUNT_MASK } else { 0x3FFF };
            (src, dst, count)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_control_word_decodes_the_way_the_register_table_says() {
        // Enable, 32-bit, repeat, IRQ, immediate, both addresses incrementing, ten units.
        let cnt = 10 | (3 << 21) | (1 << 23) | REPEAT | WORD_UNITS | IRQ | ENABLE;
        assert_eq!(mode(cnt), 0);
        assert_eq!(unit(cnt), 4);
        assert_eq!(dest_control(cnt), 3);
        assert_eq!(source_control(cnt), 1);
        assert!(repeat(cnt) && irq(cnt) && enabled(cnt));
        assert_eq!(cnt & COUNT_MASK, 10);

        let vblank = 1 << MODE_SHIFT;
        assert_eq!(mode(vblank), 1);
    }

    #[test]
    fn the_register_block_owns_a_channel_a_dozen_bytes_long() {
        assert!(!owns(BASE - 1));
        assert!(owns(BASE));
        for channel in 0..CHANNELS {
            assert!(owns(BASE + channel * STRIDE + CNT + 3));
            assert_eq!(super::channel(BASE + channel * STRIDE + CNT), channel);
        }
        assert!(!owns(BASE + CHANNELS * STRIDE));
        assert!(!owns(FILL_BASE), "the fill registers are not a channel");
    }

    #[test]
    fn the_arm7_keeps_the_gbas_narrower_registers() {
        let (src, dst, count) = masks(Side::Arm9, 0);
        assert_eq!((src, dst, count), (0x0FFF_FFFF, 0x0FFF_FFFF, COUNT_MASK));
        let (src, dst, count) = masks(Side::Arm7, 0);
        assert_eq!((src, dst, count), (0x07FF_FFFF, 0x07FF_FFFF, 0x3FFF));
        let (src, dst, count) = masks(Side::Arm7, 3);
        assert_eq!((src, dst, count), (0x0FFF_FFFF, 0x0FFF_FFFF, COUNT_MASK));
    }
}
