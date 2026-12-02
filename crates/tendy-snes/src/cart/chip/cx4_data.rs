//! The CX4's 3 KiB data ROM: a flat table of 1 024 little-endian 24-bit entries, the file the
//! owner supplies through the firmware rule (spec `docs/specs/snes/05-cx4.md` §2.5, §3.6).
//!
//! Nothing here synthesises the table and nothing ships it. fullsnes "CX4ROM (3Kbytes) (1024
//! values of 24bit each)" gives the shape and "CX4 CPU Misc" the byte order ("All values are
//! little-endian (opcodes, I/O Ports, cx4rom-ROM-Image, etc)").

/// 1 024 entries of three bytes: 3 072 bytes, the only length a data ROM can have.
pub const DATA_ROM_BYTES: usize = 3 * 1024;
/// The number of 24-bit values in that file.
pub const DATA_ROM_ENTRIES: usize = 1024;

/// The entries of a data ROM, or `None` when the file is not 3 072 bytes.
pub fn parse(data_rom: &[u8]) -> Option<[u32; DATA_ROM_ENTRIES]> {
    if data_rom.len() != DATA_ROM_BYTES {
        return None;
    }
    let mut entries = [0u32; DATA_ROM_ENTRIES];
    for (entry, bytes) in entries.iter_mut().zip(data_rom.as_chunks::<3>().0) {
        *entry = u32::from(bytes[0]) | u32::from(bytes[1]) << 8 | u32::from(bytes[2]) << 16;
    }
    Some(entries)
}
