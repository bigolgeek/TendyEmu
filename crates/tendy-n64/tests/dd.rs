//! 64DD geometry and the three disk containers (`01-addons.md` §4.2, slice D1).
//!
//! Every image here is built from literals in code; no external disk file is read. The sizes
//! pinned below are the ones REVIEW.md finding 1 flagged: `0x3DEC800` is 64,931,840 bytes, not
//! 64,802,816.

use tendy_core::DiskFormat;
use tendy_n64::DdDisk;
use tendy_n64::dd::{
    self, BLOCKS, DUMP_BYTES, DUMP_ZONE_START, Error, MASTER_BYTES, RAM_START, RESERVED_TRACKS,
    RETAIL_BYTES, Region, SECTORS_PER_BLOCK, SYSTEM_BLOCKS, ZONE_BLOCKS, ZONE_END, ZONE_SECTORS,
    ZONE_TO_PHYS, ZONE_TRACKS, block_len, retail_offset, retail_offsets,
};

/// The canonical retail size, in decimal and hex, as REVIEW finding 1 demands.
#[test]
fn the_two_disk_sizes_are_pinned() {
    assert_eq!(RETAIL_BYTES, 0x3DEC800);
    assert_eq!(RETAIL_BYTES, 64_931_840);
    assert_eq!(DUMP_BYTES, 0x435B0C0);
    assert_eq!(DUMP_BYTES, 70_627_520);
    assert_eq!(MASTER_BYTES, 0x3D79140);
    assert_eq!(
        MASTER_BYTES,
        RETAIL_BYTES - SYSTEM_BLOCKS * ZONE_BLOCKS[0] + 0x200
    );
}

/// The sector table scales to the 85-user-sector block, which scales to a retail disk.
#[test]
fn blocks_are_eighty_five_sectors_of_their_zone() {
    for (zone, &sector) in ZONE_SECTORS.iter().enumerate() {
        assert_eq!(
            ZONE_BLOCKS[zone],
            SECTORS_PER_BLOCK * usize::from(sector),
            "zone {zone}"
        );
    }
    // 1,175 tracks a head, twelve reserved in every zone, two blocks a track, two heads.
    let usable: usize = ZONE_TRACKS
        .iter()
        .map(|&t| usize::from(t) - RESERVED_TRACKS)
        .sum();
    assert_eq!(usable * 2 * 2, BLOCKS);
    let physical: usize = (0..16)
        .map(|zone| (usize::from(ZONE_TRACKS[zone % 8]) - RESERVED_TRACKS) * 2 * ZONE_BLOCKS[zone])
        .sum();
    assert_eq!(physical, RETAIL_BYTES);
}

/// Every zone boundary of every disk type lands on the documented block, with no gap and no
/// overlap: this is the "geometry tests" acceptance in one sweep.
#[test]
fn every_zone_boundary_of_every_type_is_at_its_documented_offset() {
    for disk_type in 0..7u8 {
        let offsets = retail_offsets(disk_type).expect("a disk type");
        assert_eq!(offsets.len(), BLOCKS + 1);
        assert_eq!(offsets[0], 0);
        assert_eq!(
            offsets[BLOCKS], RETAIL_BYTES,
            "type {disk_type} fills the dump"
        );

        for lba in 0..BLOCKS {
            assert_eq!(
                offsets[lba + 1] - offsets[lba],
                block_len(disk_type, lba).expect("an LBA of the disk"),
                "type {disk_type} LBA {lba}"
            );
            assert_eq!(retail_offset(disk_type, lba), Some(offsets[lba]));
        }

        for zone in 0..16 {
            let end = usize::from(ZONE_END[disk_type as usize][zone]);
            let start = if zone == 0 {
                0
            } else {
                usize::from(ZONE_END[disk_type as usize][zone - 1])
            };
            let pzone = usize::from(ZONE_TO_PHYS[disk_type as usize][zone]);
            assert_eq!(
                offsets[end] - offsets[start],
                (end - start) * ZONE_BLOCKS[pzone],
                "type {disk_type} zone {zone}"
            );
            // Every block in the zone has that zone's length.
            for lba in start..end {
                assert_eq!(block_len(disk_type, lba), Some(ZONE_BLOCKS[pzone]));
            }
        }
    }
}

/// The seven types place the RAM area where the system area says, and type 6 has none.
#[test]
fn every_type_places_its_ram_area() {
    for disk_type in 0..7u8 {
        let start = usize::from(RAM_START[disk_type as usize]);
        assert!(start <= BLOCKS);
        assert_eq!(
            block_len(disk_type, start.saturating_sub(1)).is_some(),
            start > 0
        );
        if disk_type < 6 {
            assert!(start < BLOCKS, "type {disk_type} has RAM blocks");
        }
    }
    assert_eq!(RAM_START[6] as usize, BLOCKS);
}

/// The MAME image is 2,158 tracks of two blocks: head 0 then head 1, twice 1,175 tracks.
#[test]
fn the_mame_image_is_physical_order_to_the_byte() {
    assert_eq!(
        ZONE_TRACKS.iter().map(|&t| usize::from(t)).sum::<usize>(),
        1_175
    );
    assert_eq!(
        DUMP_ZONE_START,
        [
            0x0, 0x5F15E0, 0xB79D00, 0x10801A0, 0x1523720, 0x1963D80, 0x1D414C0, 0x20BBCE0,
            0x23196E0, 0x28A1E00, 0x2DF5DC0, 0x3299340, 0x36D99A0, 0x3AB70E0, 0x3E31900, 0x4149200,
        ]
    );
    for zone in 0..16 {
        let end = if zone == 15 {
            DUMP_BYTES
        } else {
            DUMP_ZONE_START[zone + 1]
        };
        assert_eq!(
            end - DUMP_ZONE_START[zone],
            usize::from(ZONE_TRACKS[zone % 8]) * 2 * ZONE_BLOCKS[zone],
            "zone {zone}"
        );
        // Every virtual zone is one physical zone: its blocks are that zone's usable tracks' two.
        let pzone = usize::from(ZONE_TO_PHYS[0][zone]);
        let last = if zone == 15 {
            BLOCKS
        } else {
            usize::from(ZONE_END[0][zone])
        };
        let first = if zone == 0 {
            0
        } else {
            usize::from(ZONE_END[0][zone - 1])
        };
        assert_eq!(
            last - first,
            (usize::from(ZONE_TRACKS[pzone % 8]) - RESERVED_TRACKS) * 2,
            "zone {zone}"
        );
    }
}

/// One synthetic disk, written as all three containers, reads back to the same blocks.
#[test]
fn one_disk_reads_the_same_in_all_three_containers() {
    let disk_type = 3;
    let ndd = synthetic_retail(disk_type);
    let disk = DdDisk::parse(ndd).expect("a retail dump");
    assert_eq!(disk.format(), DiskFormat::Ndd);
    assert_eq!(disk.disk_type(), disk_type);
    assert_eq!(disk.id(), *b"DEMO");

    let dump = disk.to_mame().expect("a retail disk converts");
    assert_eq!(dump.len(), DUMP_BYTES);
    let from_dump = DdDisk::parse(dump).expect("a physical dump");
    let physical = DiskFormat::Mame;
    assert_eq!(from_dump.format(), physical);

    let d64 = master_from(&disk);
    assert_eq!(d64.len(), MASTER_BYTES);
    let from_d64 = DdDisk::parse(d64).expect("an SDK master");
    assert_eq!(from_d64.format(), DiskFormat::D64);

    for lba in [
        0, 1, 8, 9, 14, 15, 24, 25, 291, 292, 584, 1000, 1441, 1442, 3085, 3086, 4315,
    ] {
        let want = disk.block(lba).expect("an LBA of the disk");
        assert_block_eq(from_dump.block(lba), want, &format!("dump LBA {lba}"));
        assert_block_eq(from_d64.block(lba), want, &format!("d64 LBA {lba}"));
    }
}

/// Compares two blocks and reports the first byte that differs.
fn assert_block_eq(got: Option<&[u8]>, want: &[u8], label: &str) {
    let got = got.expect("a block");
    assert_eq!(got.len(), want.len(), "{label}: block length");
    if let Some(at) = got.iter().zip(want).position(|(a, b)| a != b) {
        panic!(
            "{label}: differs at {at:#X}, {:#04X} against {:#04X}",
            got[at], want[at]
        );
    }
}

/// Every block of a synthetic disk survives the MAME round trip, not just the sampled ones.
#[test]
fn every_block_survives_the_mame_round_trip() {
    let disk = DdDisk::parse(synthetic_retail(0)).expect("a retail dump");
    let dump = disk.to_mame().expect("a retail disk converts");
    let back = DdDisk::parse(dump).expect("a physical dump");
    for lba in 0..BLOCKS {
        assert_eq!(back.block(lba), disk.block(lba), "LBA {lba}");
    }
}

/// Bytes that are no container are refused, and so is a dump with no system data.
#[test]
fn images_that_are_not_disks_are_refused() {
    assert!(matches!(
        DdDisk::parse(vec![0; 0x40_0000]),
        Err(Error::BadSize(_))
    ));
    assert_eq!(
        DdDisk::parse(vec![0; RETAIL_BYTES]).err(),
        Some(Error::NoSystemData)
    );
    // A MAME-sized image with no system data is refused too, before any conversion.
    assert_eq!(
        DdDisk::parse(vec![0; DUMP_BYTES]).err(),
        Some(Error::NoSystemData)
    );
}

/// The geometry functions refuse types and LBAs outside the disk.
#[test]
fn geometry_refuses_what_is_not_on_the_disk() {
    assert_eq!(block_len(7, 0), None);
    assert_eq!(retail_offsets(7), None);
    assert_eq!(block_len(0, BLOCKS), None);
    assert_eq!(retail_offset(0, BLOCKS), None);
    assert_eq!(dd::zone_of(0, BLOCKS), None);
    for disk_type in 0..7u8 {
        assert_eq!(dd::zone_of(disk_type, BLOCKS - 1), Some(15));
    }
}

/// A disk's first block is always zone 0's, 19,720 bytes; its last is its zone's.
#[test]
fn the_first_and_last_blocks_have_their_zone_lengths() {
    for disk_type in 0..7u8 {
        assert_eq!(
            block_len(disk_type, 0),
            Some(19_720),
            "type {disk_type} first"
        );
        let pzone = usize::from(ZONE_TO_PHYS[disk_type as usize][15]);
        assert_eq!(
            block_len(disk_type, BLOCKS - 1),
            Some(ZONE_BLOCKS[pzone]),
            "type {disk_type} last"
        );
    }
}

/// A system record with a valid region, type and defect table, followed by zero sectors.
fn record(disk_type: u8, region: u32) -> Vec<u8> {
    let mut record = vec![0u8; 0xE8];
    record[..4].copy_from_slice(&region.to_be_bytes());
    record[4] = 0x10;
    record[5] = 0x10 | disk_type;
    record[6..8].copy_from_slice(&1u16.to_be_bytes()); // one IPL block
    record[0x1C..0x20].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    record[0xE6..0xE8].copy_from_slice(&0xFFFFu16.to_be_bytes()); // no RAM blocks
    record
}

/// A development system record: the region word is zero, and the record is 192 bytes.
fn dev_record(disk_type: u8) -> Vec<u8> {
    let mut record = vec![0u8; 0xC0];
    record[4] = 0x10;
    record[5] = 0x10 | disk_type;
    record[6..8].copy_from_slice(&1u16.to_be_bytes());
    record[0x1C..0x20].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    record
}

/// A retail dump holding nothing but one record repeated over the given system blocks, and an
/// ID of `DEVL`.
fn retail_with(record: &[u8], slots: &[usize]) -> Vec<u8> {
    let mut image = vec![0u8; RETAIL_BYTES];
    let offsets = retail_offsets(0).expect("a disk type");
    for &slot in slots {
        let at = offsets[slot];
        for sector in 0..SECTORS_PER_BLOCK {
            let from = at + sector * record.len();
            image[from..from + record.len()].copy_from_slice(record);
        }
    }
    let mut id = [0u8; 0xE8];
    id[..4].copy_from_slice(b"DEVL");
    for slot in [14usize, 15] {
        let at = offsets[slot];
        for sector in 0..SECTORS_PER_BLOCK {
            let from = at + sector * 0xE8;
            image[from..from + 0xE8].copy_from_slice(&id);
        }
    }
    image
}

/// The region word names the market: retail system data sits in blocks 0, 1, 8 and 9, a
/// development disk's in blocks 2, 3, 10 and 11, and any other word is no disk (§4.2).
#[test]
fn the_region_word_names_the_market() {
    let japan = DdDisk::parse(retail_with(&record(0, 0xE848_D316), &[0, 1, 8, 9]));
    assert_eq!(japan.expect("a Japan dump").system().region, Region::Japan);
    let usa = DdDisk::parse(retail_with(&record(0, 0x2263_EE56), &[0, 1, 8, 9]));
    assert_eq!(usa.expect("a USA dump").system().region, Region::Usa);
    let dev = DdDisk::parse(retail_with(&dev_record(0), &[2, 3, 10, 11]));
    let dev = dev.expect("a development dump");
    assert_eq!(dev.system().region, Region::Development);
    assert_eq!(dev.id(), *b"DEVL");
    assert_eq!(
        DdDisk::parse(retail_with(&record(0, 0x1234_5678), &[0, 1, 8, 9])).err(),
        Some(Error::NoSystemData)
    );
}

/// A retail dump of a synthetic disk: every block carries its LBA, the system data and disk ID
/// sit where the drive reads them.
fn synthetic_retail(disk_type: u8) -> Vec<u8> {
    let mut image = vec![0u8; RETAIL_BYTES];
    let offsets = retail_offsets(disk_type).expect("a disk type");
    for lba in 0..BLOCKS {
        let block = &mut image[offsets[lba]..offsets[lba + 1]];
        block[0] = lba as u8;
        block[1] = (lba >> 8) as u8;
        block[2] = 0x5A;
    }
    let system = record(disk_type, 0xE848_D316); // Japan
    for slot in [0usize, 1, 8, 9] {
        let at = offsets[slot];
        for sector in 0..SECTORS_PER_BLOCK {
            let from = at + sector * 0xE8;
            image[from..from + 0xE8].copy_from_slice(&system);
        }
    }
    let mut id = [0u8; 0xE8];
    id[..4].copy_from_slice(b"DEMO");
    id[4] = 1; // version
    for slot in [14usize, 15] {
        let at = offsets[slot];
        for sector in 0..SECTORS_PER_BLOCK {
            let from = at + sector * 0xE8;
            image[from..from + 0xE8].copy_from_slice(&id);
        }
    }
    image
}

/// An SDK master of a synthetic disk: the header, then every block from LBA 24 on.
fn master_from(disk: &DdDisk) -> Vec<u8> {
    let mut master = vec![0u8; MASTER_BYTES];
    let system = disk.block(0).expect("system block 0");
    master[..0xE8].copy_from_slice(&system[..0xE8]);
    master[5] = disk.disk_type(); // a master holds the type without the $10 marker
    let id = disk.block(14).expect("disk ID block");
    master[0x100..0x1E8].copy_from_slice(&id[..0xE8]);
    let mut at = 0x200;
    for lba in SYSTEM_BLOCKS..BLOCKS {
        let block = disk.block(lba).expect("an LBA of the disk");
        master[at..at + block.len()].copy_from_slice(block);
        at += block.len();
    }
    assert_eq!(at, MASTER_BYTES);
    master
}
