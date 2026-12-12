//! The shared harness: a cartridge image around two hand-assembled programs.
//!
//! Tests use hand-assembled ARM/Thumb words only — no DS BIOS, firmware or commercial ROM is ever
//! committed, and the image is synthetic: a header, an ARM9 segment at `$200` and an ARM7 segment
//! at `$600`, each word placed by the test.

#![allow(dead_code)]

pub const ARM9_ENTRY: u32 = 0x0200_0000;
pub const ARM7_ENTRY: u32 = 0x0238_0000;
/// Where both programs read and write in main RAM.
pub const SCRATCH: u32 = 0x0200_1000;

/// `ldr rd, [pc, #imm]` where `literal` is the index of the word holding the value and `insn` the
/// index of the load itself, both in words from the segment's start.
pub const fn ldr_pc(rd: u32, insn: usize, literal: usize) -> u32 {
    let imm = (literal as u32).wrapping_sub(insn as u32 + 2) * 4;
    0xE59F_0000 | (rd << 12) | imm
}

/// `mov rd, #imm` for an 8-bit immediate.
pub const fn mov(rd: u32, imm: u32) -> u32 {
    0xE3A0_0000 | (rd << 12) | imm
}

/// `lsl rd, rd, #shift`.
pub const fn lsl_self(rd: u32, shift: u32) -> u32 {
    0xE1A0_0000 | (rd << 12) | (shift << 7) | rd
}

/// `b .`
pub const SPIN: u32 = 0xEAFF_FFFE;

/// A cartridge image: header, an ARM9 segment at `$200`, an ARM7 segment at `$600`.
pub fn image(arm9: &[u32], arm7: &[u32]) -> Vec<u8> {
    let mut rom = vec![0u8; 0xA00];
    rom[..12].copy_from_slice(b"TENDY TEST  ");
    rom[0x0C..0x10].copy_from_slice(b"TDTE");
    rom[0x10..0x12].copy_from_slice(b"01");
    rom[0x20..0x24].copy_from_slice(&0x200u32.to_le_bytes());
    rom[0x24..0x28].copy_from_slice(&ARM9_ENTRY.to_le_bytes());
    rom[0x28..0x2C].copy_from_slice(&ARM9_ENTRY.to_le_bytes());
    rom[0x2C..0x30].copy_from_slice(&0x400u32.to_le_bytes());
    rom[0x30..0x34].copy_from_slice(&0x600u32.to_le_bytes());
    rom[0x34..0x38].copy_from_slice(&ARM7_ENTRY.to_le_bytes());
    rom[0x38..0x3C].copy_from_slice(&ARM7_ENTRY.to_le_bytes());
    rom[0x3C..0x40].copy_from_slice(&0x400u32.to_le_bytes());
    rom[0x84..0x86].copy_from_slice(&0x200u16.to_le_bytes());
    for (index, word) in arm9.iter().enumerate() {
        rom[0x200 + index * 4..0x204 + index * 4].copy_from_slice(&word.to_le_bytes());
    }
    for (index, word) in arm7.iter().enumerate() {
        rom[0x600 + index * 4..0x604 + index * 4].copy_from_slice(&word.to_le_bytes());
    }
    rom[0x15C..0x15E].copy_from_slice(&tendy_nds::header::LOGO_CHECKSUM.to_le_bytes());
    let crc = tendy_nds::header::crc16(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
    rom
}
