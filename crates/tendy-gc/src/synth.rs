//! Synthetic GameCube inputs, built byte by byte: a DOL with a hand-assembled PowerPC text
//! section, and a minimal disc image that carries it.
//!
//! Nothing here is copied from a game, a ROM or an IPL; every byte is produced by this file. That
//! is the point: the boot and audio tests must prove boot, DOL parsing, the CPU and the AID path
//! with zero borrowed bytes.

use crate::boot::GC_MAGIC;

/// Where every synthetic DOL's text section is linked and where the CPU starts.
pub(crate) const ENTRY: u32 = 0x8000_3100;
/// Where the boot program's data section lives (MEM1's second megabyte).
pub(crate) const DATA_VADDR: u32 = 0x8020_0000;
/// The scratch address the boot program stores its marker to (and reloads from).
pub(crate) const SCRATCH_VADDR: u32 = 0x8000_2000;
/// `lis r3, 0x8000; ori r3, r3, 0x1234` leaves this in r3.
pub(crate) const EXPECTED_R3: u32 = 0x8000_1234;

/// The boot program: eight instructions, six real ones and a final `b .`.
///
/// ```text
/// 0x80003100  lis  r3, 0x8000      ; r3 = 0x80000000
/// 0x80003104  ori  r3, r3, 0x1234  ; r3 = 0x80001234
/// 0x80003108  lis  r4, 0x8000
/// 0x8000310C  ori  r4, r4, 0x2000  ; r4 = 0x80002000
/// 0x80003110  stw  r3, 0(r4)       ; store the marker
/// 0x80003114  lwz  r5, 0(r4)       ; reload it
/// 0x80003118  addi r5, r5, 1       ; r5 = marker + 1
/// 0x8000311C  b    .               ; spin forever
/// ```
pub(crate) fn boot_program() -> [u32; 8] {
    [
        0x3C60_8000, // lis r3, 0x8000
        0x6063_1234, // ori r3, r3, 0x1234
        0x3C80_8000, // lis r4, 0x8000
        0x6084_2000, // ori r4, r4, 0x2000
        0x9064_0000, // stw r3, 0(r4)
        0x80A4_0000, // lwz r5, 0(r4)
        0x38A5_0001, // addi r5, r5, 1
        0x4800_0000, // b .
    ]
}

/// The AID program: put the audio interface at its default 48 kHz, point the audio DMA at a block
/// in MEM1, then start it and spin. Every register it touches is a real MMIO register the CPU may
/// write (`06-gamecube.md` §6: the adapter owns no emulated hardware).
///
/// ```text
/// 0x80003100  lis  r3, 0xCC00
/// 0x80003104  ori  r3, r3, 0x6C00  ; AI control = 0xCC006C00
/// 0x80003108  lis  r4, 0x0000      ; rate bit 6 clear: 48 kHz, no interrupt
/// 0x8000310C  stw  r4, 0(r3)
/// 0x80003110  lis  r3, 0xCC00
/// 0x80003114  ori  r3, r3, 0x5030  ; AID start address = 0xCC005030
/// 0x80003118  lis  r4, 0x8020      ; 0x80200000, the data section below
/// 0x8000311C  stw  r4, 0(r3)
/// 0x80003120  lis  r3, 0xCC00
/// 0x80003124  ori  r3, r3, 0x5036  ; AID control = 0xCC005036
/// 0x80003128  lis  r4, 0x0000
/// 0x8000312C  ori  r4, r4, 0x9770  ; play (bit 15) | 6000 blocks (0x1770)
/// 0x80003130  sth  r4, 0(r3)
/// 0x80003134  b    .
/// ```
pub(crate) fn audio_program() -> [u32; 14] {
    [
        0x3C60_CC00, // lis r3, 0xCC00
        0x6063_6C00, // ori r3, r3, 0x6C00
        0x3C80_0000, // lis r4, 0x0000
        0x9083_0000, // stw r4, 0(r3)
        0x3C60_CC00, // lis r3, 0xCC00
        0x6063_5030, // ori r3, r3, 0x5030
        0x3C80_8020, // lis r4, 0x8020
        0x9083_0000, // stw r4, 0(r3)
        0x3C60_CC00, // lis r3, 0xCC00
        0x6063_5036, // ori r3, r3, 0x5036
        0x3C80_0000, // lis r4, 0x0000
        0x6084_9770, // ori r4, r4, 0x9770
        0xB083_0000, // sth r4, 0(r3)
        0x4800_0000, // b .
    ]
}

/// One AID block: eight stereo frames of `(left, right)`, right halfword first, as the core's
/// `decode_aid_block` reads them. Frame `i` carries `(0x2000 + i, 0x1000 + i)`, so a drained
/// buffer shows both the values and their order.
pub(crate) fn audio_data() -> [u32; 8] {
    let word = |i: u32| (0x1000 + i) << 16 | (0x2000 + i);
    std::array::from_fn(|i| word(i as u32))
}

/// A DOL with one text section at [`ENTRY`] and, when `data` is non-empty, one data section at
/// [`DATA_VADDR`]. BSS is zero.
pub(crate) fn build_dol(text: &[u32], data: &[u32]) -> Vec<u8> {
    let header_len = 0x100usize;
    let text_bytes = text.len() * 4;
    let mut dol = vec![0u8; header_len];

    // Text section 0: file offset at 0x00 (the header takes 0x100 itself), vaddr at 0x48,
    // size at 0x90.
    dol[0x00..0x04].copy_from_slice(&(header_len as u32).to_be_bytes());
    dol[0x48..0x4C].copy_from_slice(&ENTRY.to_be_bytes());
    dol[0x90..0x94].copy_from_slice(&(text_bytes as u32).to_be_bytes());
    // BSS is empty; entry point at 0xE0.
    dol[0xE0..0xE4].copy_from_slice(&ENTRY.to_be_bytes());

    for word in text {
        dol.extend_from_slice(&word.to_be_bytes());
    }

    if !data.is_empty() {
        let data_offset = header_len + text_bytes;
        // Data section 0: file offset at 0x1C, vaddr at 0x64, size at 0xAC.
        dol[0x1C..0x20].copy_from_slice(&(data_offset as u32).to_be_bytes());
        dol[0x64..0x68].copy_from_slice(&DATA_VADDR.to_be_bytes());
        dol[0xAC..0xB0].copy_from_slice(&((data.len() * 4) as u32).to_be_bytes());
        for word in data {
            dol.extend_from_slice(&word.to_be_bytes());
        }
    }
    dol
}

/// A minimal raw GameCube disc that carries `dol` as its main executable.
///
/// Layout: 0x440-byte header, 0x2000-byte header info, 0x2000-byte apploader, the file table,
/// then the DOL. The header fields the core's reader needs: the GC magic at 0x1C,
/// `offset_main_executable` at 0x420, `offset_filesystem` at 0x424, `filesystem_size` at 0x428.
pub(crate) fn build_disc(dol: &[u8]) -> Vec<u8> {
    const FST_OFFSET: usize = 0x440 + 0x2000 + 0x2000;
    const FST_LEN: usize = 34; // two 12-byte entries + "\0boot.dol\0"

    let dol_offset = FST_OFFSET + FST_LEN;
    let mut fst = [0u8; FST_LEN];
    // Entry 0: root directory, name offset 0, its last entry is entry 2.
    fst[0] = 1;
    fst[8..12].copy_from_slice(&2u32.to_be_bytes());
    // Entry 1: file, name "boot.dol" (offset 1 in the string table), offset, size.
    fst[13..16].copy_from_slice(&[0, 0, 1]);
    fst[16..20].copy_from_slice(&(dol_offset as u32).to_be_bytes());
    fst[20..24].copy_from_slice(&(dol.len() as u32).to_be_bytes());
    // String table: the root's empty name, then "boot.dol".
    fst[24..34].copy_from_slice(b"\0boot.dol\0");

    let mut disc = vec![0u8; dol_offset];
    disc[0x00..0x04].copy_from_slice(b"GSPE"); // game code: GameCube, region E (NTSC)
    disc[0x04..0x06].copy_from_slice(b"01"); // maker code
    disc[0x1C..0x20].copy_from_slice(&GC_MAGIC);
    disc[0x20..0x26].copy_from_slice(b"SYNTH\0"); // game name
    disc[0x420..0x424].copy_from_slice(&(dol_offset as u32).to_be_bytes());
    disc[0x424..0x428].copy_from_slice(&(FST_OFFSET as u32).to_be_bytes());
    disc[0x428..0x42C].copy_from_slice(&(FST_LEN as u32).to_be_bytes());
    disc[FST_OFFSET..FST_OFFSET + FST_LEN].copy_from_slice(&fst);
    disc.extend_from_slice(dol);
    disc
}
