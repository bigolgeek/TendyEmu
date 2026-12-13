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

/// Where a hand-built IPL ROM's code starts: the console's reset vector is `0xFFF0_0100`, whose
/// physical address is `0x3FF0_0100` — `0x100` into the 2 MiB IPL window.
pub(crate) const IPL_CODE_OFFSET: usize = 0x100;
/// The marker the synthetic IPL stores. Different from [`EXPECTED_R3`] so a test can tell which
/// program ran: the disc's executable or the IPL.
pub(crate) const IPL_MARKER: u32 = 0x8000_4321;

/// An IPL ROM with `text` at the reset vector and zeroes before it, the shape the core fetches
/// from: nothing here is Nintendo's; every byte is produced by this file.
pub(crate) fn build_ipl(text: &[u32]) -> Vec<u8> {
    let mut ipl = vec![0u8; IPL_CODE_OFFSET];
    for word in text {
        ipl.extend_from_slice(&word.to_be_bytes());
    }
    ipl
}

/// The IPL program: the same shape as [`boot_program`] with its own marker, so the boot-menu test
/// sees the IPL's store rather than the disc's.
///
/// ```text
/// 0xFFF00100  lis  r3, 0x8000
/// 0xFFF00104  ori  r3, r3, 0x4321  ; r3 = 0x80004321, the IPL's marker
/// 0xFFF00108  lis  r4, 0x8000
/// 0xFFF0010C  ori  r4, r4, 0x2000  ; r4 = 0x80002000
/// 0xFFF00110  stw  r3, 0(r4)       ; store the marker
/// 0xFFF00114  b    .               ; spin forever
/// ```
pub(crate) fn ipl_program() -> [u32; 6] {
    [
        0x3C60_8000, // lis r3, 0x8000
        0x6063_4321, // ori r3, r3, 0x4321
        0x3C80_8000, // lis r4, 0x8000
        0x6084_2000, // ori r4, r4, 0x2000
        0x9064_0000, // stw r3, 0(r4)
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

/// The AID data: one full latch cycle — the 6,000 blocks `audio_program` starts the DMA with —
/// with every block carrying the same eight stereo frames `(0x2000 + i, 0x1000 + i)`, so a drained
/// buffer shows the values and their order wherever in the cycle it lands.
///
/// The section is a whole cycle on purpose: a 32-byte one would stream MEM1's zeros for all but the
/// first block, and a test could not tell the disc's audio from silence.
pub(crate) fn audio_data() -> Vec<u32> {
    let block: [u32; 8] = std::array::from_fn(|i| (0x1000 + i as u32) << 16 | (0x2000 + i as u32));
    (0..6_000).flat_map(|_| block).collect()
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
    build_disc_with(dol, false)
}

/// [`build_disc`] under a chosen six-byte disc ID: a multi-disc title's second disc, which must be
/// a different disc to the one already in the drive (`06-gamecube.md` §11 S10's `swap_disc`).
pub(crate) fn build_disc_with_id(dol: &[u8], id: &[u8; 6]) -> Vec<u8> {
    build_disc_id(dol, false, id)
}

/// A disc whose main-executable field names a DOL header with a section and no entry point: the
/// boot cannot use it, so it has to read the file table and find `boot.dol` there.
pub(crate) fn build_disc_behind_the_table(dol: &[u8]) -> Vec<u8> {
    build_disc_with(dol, true)
}

fn build_disc_with(dol: &[u8], decoy: bool) -> Vec<u8> {
    build_disc_id(dol, decoy, b"GSPE01")
}

fn build_disc_id(dol: &[u8], decoy: bool, id: &[u8; 6]) -> Vec<u8> {
    const FST_OFFSET: usize = 0x440 + 0x2000 + 0x2000;
    const FST_LEN: usize = 34; // two 12-byte entries + "\0boot.dol\0"
    // The decoy DOL header: 0x100 bytes and its four-byte section.
    const DECOY_LEN: usize = 0x104;

    let decoy_offset = FST_OFFSET + FST_LEN;
    let dol_offset = decoy_offset + if decoy { DECOY_LEN } else { 0 };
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
    disc[0x00..0x06].copy_from_slice(id); // game code + maker code
    disc[0x1C..0x20].copy_from_slice(&GC_MAGIC);
    disc[0x20..0x26].copy_from_slice(b"SYNTH\0"); // game name
    let main = if decoy { decoy_offset } else { dol_offset };
    disc[0x420..0x424].copy_from_slice(&(main as u32).to_be_bytes());
    disc[0x424..0x428].copy_from_slice(&(FST_OFFSET as u32).to_be_bytes());
    disc[0x428..0x42C].copy_from_slice(&(FST_LEN as u32).to_be_bytes());
    disc[FST_OFFSET..FST_OFFSET + FST_LEN].copy_from_slice(&fst);
    if decoy {
        // One text section at 0x100 relative to this header, and no entry point at 0xE0.
        disc[decoy_offset..decoy_offset + 4].copy_from_slice(&0x100u32.to_be_bytes());
        disc[decoy_offset + 0x90..decoy_offset + 0x94].copy_from_slice(&4u32.to_be_bytes());
    }
    disc.extend_from_slice(dol);
    disc
}

/// A minimal RVZ v1 container around `disc`: one raw-data entry covering the whole image and one
/// group storing it verbatim, with no compression and no partitions (`06-gamecube.md` §2: the
/// container's own header decides the codec, block size and partition table). The first `$80`
/// bytes sit both in the image and in H2's disc-header copy, which is where Dolphin puts them.
pub(crate) fn build_rvz(disc: &[u8]) -> Vec<u8> {
    const H2: usize = 0x48;
    const HEADER_LEN: usize = 0x48 + 0xD0 + 4;
    const RAW_ENTRY: usize = 0x18;
    const GROUP_ENTRY: usize = 0x0C;

    let raw_off = HEADER_LEN;
    let groups_off = raw_off + RAW_ENTRY;
    let data_off = groups_off + GROUP_ENTRY;
    let size = disc.len() as u32;

    let mut rvz = vec![0u8; data_off];
    rvz[0..4].copy_from_slice(&[b'R', b'V', b'Z', 0x01]);
    // H1: the image's own size, which is what the reader reports as the disc's.
    rvz[0x24..0x2C].copy_from_slice(&(disc.len() as u64).to_be_bytes());
    // H2.
    rvz[H2..H2 + 4].copy_from_slice(&1u32.to_be_bytes()); // disc type: GameCube
    rvz[H2 + 0x04..H2 + 0x08].copy_from_slice(&0u32.to_be_bytes()); // compression: none
    rvz[H2 + 0x0C..H2 + 0x10].copy_from_slice(&0x20_0000u32.to_be_bytes()); // 2 MiB, Dolphin's default
    rvz[H2 + 0x10..H2 + 0x10 + 0x80].copy_from_slice(&disc[..0x80]);
    rvz[H2 + 0x90..H2 + 0x94].copy_from_slice(&0u32.to_be_bytes()); // no partitions
    rvz[H2 + 0xB4..H2 + 0xB8].copy_from_slice(&1u32.to_be_bytes()); // one raw-data entry
    rvz[H2 + 0xB8..H2 + 0xC0].copy_from_slice(&(raw_off as u64).to_be_bytes());
    rvz[H2 + 0xC0..H2 + 0xC4].copy_from_slice(&(RAW_ENTRY as u32).to_be_bytes());
    rvz[H2 + 0xC4..H2 + 0xC8].copy_from_slice(&1u32.to_be_bytes()); // one group
    rvz[H2 + 0xC8..H2 + 0xD0].copy_from_slice(&(groups_off as u64).to_be_bytes());
    rvz[H2 + 0xD0..H2 + 0xD4].copy_from_slice(&(GROUP_ENTRY as u32).to_be_bytes());
    // The raw-data entry: nominal offset 0, the whole image, group 0 of 1.
    rvz[raw_off + 0x08..raw_off + 0x10].copy_from_slice(&(disc.len() as u64).to_be_bytes());
    rvz[raw_off + 0x14..raw_off + 0x18].copy_from_slice(&1u32.to_be_bytes());
    // The group: stored offset >> 2, stored size, no RVZ packing.
    rvz[groups_off..groups_off + 4].copy_from_slice(&((data_off as u32) >> 2).to_be_bytes());
    rvz[groups_off + 4..groups_off + 8].copy_from_slice(&size.to_be_bytes());
    rvz.extend_from_slice(disc);
    rvz
}
