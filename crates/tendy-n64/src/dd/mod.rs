//! 64DD disks: geometry, LBA mapping and the three containers (`01-addons.md` §4.2, §4.7).
//!
//! A disk holds 4,316 blocks of 85 user sectors. A block's length comes from the physical zone
//! it sits in, 19,720 bytes on the outside down to 9,520 at the centre, and the disk type, 0 to
//! 6, decides the order the zones are crossed: head 0 from the outside in, then head 1 from the
//! inside out, the ROM area first and the RAM area after it. Every track carries two blocks, the
//! odd tracks in swapped order, and every zone keeps twelve tracks the driver never addresses.
//!
//! The same disk travels in three files:
//!
//! - `.ndd`, the retail dump: every block in LBA order, 0x3DEC800 = 64,931,840 bytes.
//! - the MAME image: the disk in physical order, head 0 then head 1, defect and spare tracks
//!   included, 0x435B0C0 = 70,627,520 bytes.
//! - `.d64`, the SDK master: a 0x200-byte header (system data, disk ID, destination code), then
//!   the blocks from LBA 24 on, each at its own length, 0x3D79140 = 64,459,072 bytes.
//!
//! The geometry and the system area are the 64DD wiki's (Disk Specification, System Area, Disk
//! Format (SDK)); the three containers are written here from that documentation.

pub mod drive;
pub mod ipl;

use tendy_core::DiskFormat;

/// How many blocks the drive addresses: 2,158 tracks of two.
pub const BLOCKS: usize = 0x10DC;

/// The system area's blocks, ahead of the first one libleo numbers.
pub const SYSTEM_BLOCKS: usize = 24;

/// The user sectors in a block; a track adds four C2 sectors and one gap.
pub const SECTORS_PER_BLOCK: usize = 85;

/// A retail dump's length, and this module's canonical image.
pub const RETAIL_BYTES: usize = 0x03DE_C800;

/// A MAME image's length.
pub const DUMP_BYTES: usize = 0x0435_B0C0;

/// The header a `.d64` master puts before its data.
pub const MASTER_HEADER: usize = 0x200;

/// A `.d64` master's length: every block from LBA 24 on, each at its own length.
pub const MASTER_BYTES: usize = MASTER_HEADER + RETAIL_BYTES - SYSTEM_BLOCKS * ZONE_BLOCKS[0];

/// A sector's length by physical zone: head 0's zones 0-7, then head 1's zones 1-8.
pub const ZONE_SECTORS: [u16; 16] = [
    232, 216, 208, 192, 176, 160, 144, 128, 216, 208, 192, 176, 160, 144, 128, 112,
];

/// A block's length by physical zone: 85 user sectors.
pub const ZONE_BLOCKS: [usize; 16] = [
    19_720, 18_360, 17_680, 16_320, 14_960, 13_600, 12_240, 10_880, 18_360, 17_680, 16_320, 14_960,
    13_600, 12_240, 10_880, 9_520,
];

/// The tracks in each zone of a head, the twelve the driver never addresses included.
pub const ZONE_TRACKS: [u16; 8] = [158, 158, 149, 149, 149, 149, 149, 114];

/// The tracks every zone reserves at the end the driver reads away from.
pub const RESERVED_TRACKS: usize = 12;

/// Where each virtual zone ends, in blocks, by disk type.
pub const ZONE_END: [[u16; 16]; 7] = [
    [
        0x0124, 0x0248, 0x035A, 0x047E, 0x05A2, 0x06B4, 0x07C6, 0x08D8, 0x09EA, 0x0AB6, 0x0B82,
        0x0C94, 0x0DA6, 0x0EB8, 0x0FCA, 0x10DC,
    ],
    [
        0x0124, 0x0248, 0x035A, 0x046C, 0x057E, 0x06A2, 0x07C6, 0x08D8, 0x09EA, 0x0AFC, 0x0BC8,
        0x0C94, 0x0DA6, 0x0EB8, 0x0FCA, 0x10DC,
    ],
    [
        0x0124, 0x0248, 0x035A, 0x046C, 0x057E, 0x0690, 0x07A2, 0x08C6, 0x09EA, 0x0AFC, 0x0C0E,
        0x0CDA, 0x0DA6, 0x0EB8, 0x0FCA, 0x10DC,
    ],
    [
        0x0124, 0x0248, 0x035A, 0x046C, 0x057E, 0x0690, 0x07A2, 0x08B4, 0x09C6, 0x0AEA, 0x0C0E,
        0x0D20, 0x0DEC, 0x0EB8, 0x0FCA, 0x10DC,
    ],
    [
        0x0124, 0x0248, 0x035A, 0x046C, 0x057E, 0x0690, 0x07A2, 0x08B4, 0x09C6, 0x0AD8, 0x0BEA,
        0x0D0E, 0x0E32, 0x0EFE, 0x0FCA, 0x10DC,
    ],
    [
        0x0124, 0x0248, 0x035A, 0x046C, 0x057E, 0x0690, 0x07A2, 0x086E, 0x0980, 0x0A92, 0x0BA4,
        0x0CB6, 0x0DC8, 0x0EEC, 0x1010, 0x10DC,
    ],
    [
        0x0124, 0x0248, 0x035A, 0x046C, 0x057E, 0x0690, 0x07A2, 0x086E, 0x093A, 0x0A4C, 0x0B5E,
        0x0C70, 0x0D82, 0x0E94, 0x0FB8, 0x10DC,
    ],
];

/// The physical zone each virtual zone is, by disk type.
pub const ZONE_TO_PHYS: [[u8; 16]; 7] = [
    [0, 1, 2, 9, 8, 3, 4, 5, 6, 7, 15, 14, 13, 12, 11, 10],
    [0, 1, 2, 3, 10, 9, 8, 4, 5, 6, 7, 15, 14, 13, 12, 11],
    [0, 1, 2, 3, 4, 11, 10, 9, 8, 5, 6, 7, 15, 14, 13, 12],
    [0, 1, 2, 3, 4, 5, 12, 11, 10, 9, 8, 6, 7, 15, 14, 13],
    [0, 1, 2, 3, 4, 5, 6, 13, 12, 11, 10, 9, 8, 7, 15, 14],
    [0, 1, 2, 3, 4, 5, 6, 7, 14, 13, 12, 11, 10, 9, 8, 15],
    [0, 1, 2, 3, 4, 5, 6, 7, 15, 14, 13, 12, 11, 10, 9, 8],
];

/// The block each disk type's RAM area starts at; a type 6 disk has none, so it starts at the end.
pub const RAM_START: [u16; 7] = [0x05A2, 0x07C6, 0x09EA, 0x0C0E, 0x0E32, 0x1010, 0x10DC];

/// Where each physical zone starts in a MAME image.
pub const DUMP_ZONE_START: [usize; 16] = {
    let mut starts = [0usize; 16];
    let mut at = 0;
    let mut zone = 0;
    while zone < 16 {
        starts[zone] = at;
        at += ZONE_TRACKS[zone % 8] as usize * 2 * ZONE_BLOCKS[zone];
        zone += 1;
    }
    starts
};

/// A retail system record's length, repeated over every sector of its block.
const RECORD: usize = 0xE8;

/// A development system record's length, repeated over the 192-byte sectors of its block.
const DEV_RECORD: usize = 0xC0;

/// The blocks a retail disk's system data sits in.
const RETAIL_SLOTS: [usize; 4] = [0, 1, 8, 9];

/// The blocks a development disk's system data sits in.
const DEV_SLOTS: [usize; 4] = [2, 3, 10, 11];

/// What can be wrong with a disk image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The image is not one of the three containers.
    BadSize(usize),
    /// The image is a container, but no copy of its system data reads.
    NoSystemData,
    /// The system data reads but describes a disk the geometry cannot hold.
    Malformed(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::BadSize(bytes) => write!(
                f,
                "a 64DD image is a retail dump (0x3DEC800 bytes), a physical dump \
                 (0x435B0C0), or an SDK master (0x3D79140); this is 0x{bytes:X}"
            ),
            Error::NoSystemData => f.write_str("no copy of this disk's system data reads"),
            Error::Malformed(why) => write!(f, "this disk's system data is malformed: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// Which market a disk was pressed for, from the first word of its system data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    /// `E848D316`.
    Japan,
    /// `2263EE56`.
    Usa,
    /// All zeros: a development disk.
    Development,
}

impl Region {
    /// The region a system record's first word names, or `None` for any other word.
    fn from_word(word: u32) -> Option<Self> {
        match word {
            0xE848_D316 => Some(Self::Japan),
            0x2263_EE56 => Some(Self::Usa),
            0 => Some(Self::Development),
            _ => None,
        }
    }

    /// Whether this is a development disk, whose system records are 192 bytes and sit in
    /// blocks 2, 3, 10 and 11.
    pub fn is_development(self) -> bool {
        self == Self::Development
    }
}

/// A disk's system data: region, type, IPL and defect tracks (`01-addons.md` §4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemArea {
    /// The disk's region.
    pub region: Region,
    /// The disk's type, 0 to 6.
    pub disk_type: u8,
    /// The blocks the IPL loads, from LBA 24 on.
    pub ipl_blocks: u16,
    /// Where the IPL wants to run.
    pub ipl_address: u32,
    /// Where each physical zone's defect list ends in [`defects`](Self::defects).
    pub defect_ends: [u8; 16],
    /// Each zone's defect tracks, counted from the zone's outer track.
    pub defects: Vec<u8>,
}

impl SystemArea {
    /// Reads one system record, as the first sector of a system block holds it: the region, the
    /// disk type, the IPL, and the defect table. `None` for bytes that are no such record.
    fn from_record(record: &[u8], development: bool) -> Option<Self> {
        let region = Region::from_word(u32::from_be_bytes(record.get(..4)?.try_into().ok()?))?;
        if region.is_development() != development {
            return None;
        }
        let record = record.get(..if development { DEV_RECORD } else { RECORD })?;
        // $04 is the format type, always $10; $05's low nibble is the disk type.
        if record[4] != 0x10 {
            return None;
        }
        let disk_type = record[5] & 0x0F;
        if disk_type > 6 {
            return None;
        }
        let ipl_blocks = u16::from_be_bytes([record[6], record[7]]);
        let ipl_address = u32::from_be_bytes(record[0x1C..0x20].try_into().ok()?);
        let defect_ends: [u8; 16] = record[8..0x18].try_into().ok()?;
        // The list runs to $E0 on a retail record; a development record ends at $C0.
        let list_end = if development { record.len() } else { 0xE0 };
        let defects = record.get(0x20..list_end)?.to_vec();
        Some(Self {
            region,
            disk_type,
            ipl_blocks,
            ipl_address,
            defect_ends,
            defects,
        })
    }

    /// Reads the record a system block holds, checking it repeats over the block's sectors as
    /// the drive writes it.
    fn parse(block: &[u8], development: bool) -> Option<Self> {
        let area = Self::from_record(block, development)?;
        let record_len = if development { DEV_RECORD } else { RECORD };
        let record = block.get(..record_len)?;
        (1..SECTORS_PER_BLOCK)
            .all(|sector| block.get(sector * record_len..(sector + 1) * record_len) == Some(record))
            .then_some(area)
    }

    /// This zone's defect tracks, from the cumulative counts at `$08`.
    fn defects_in(&self, pzone: usize) -> Result<&[u8], Error> {
        let from = if pzone == 0 {
            0
        } else {
            usize::from(self.defect_ends[pzone - 1])
        };
        let to = usize::from(self.defect_ends[pzone]);
        if to < from {
            return Err(Error::Malformed("a defect count runs backwards"));
        }
        self.defects
            .get(from..to)
            .ok_or(Error::Malformed("a defect list runs past its table"))
    }

    /// Where a block sits in a MAME image: its physical zone and the track within that zone.
    ///
    /// Head 0 reads a zone from its outer track, so the block's track counts in from the outer
    /// edge; head 1 reads from the inner track, so it counts out from the zone's last track. A
    /// defect track the count lands on shifts the block to the next track, as the drive does.
    fn mame_offset(&self, lba: usize) -> Result<usize, Error> {
        let disk_type = usize::from(self.disk_type);
        let vzone = zone_of(self.disk_type, lba).expect("an LBA of the disk");
        let pzone = usize::from(ZONE_TO_PHYS[disk_type][vzone]);
        let start = if vzone == 0 {
            0
        } else {
            usize::from(ZONE_END[disk_type][vzone - 1])
        };
        let step = (lba - start) >> 1;
        let tracks = usize::from(ZONE_TRACKS[pzone % 8]);
        let mut track = if pzone > 7 {
            tracks - RESERVED_TRACKS - 1 - step
        } else {
            step
        };
        for &defect in self.defects_in(pzone)? {
            if usize::from(defect) > track {
                break;
            }
            track += 1;
        }
        if track >= tracks {
            return Err(Error::Malformed(
                "a defect table pushes a block off its zone",
            ));
        }
        // Odd tracks hold their second block first.
        let which = usize::from(matches!(lba & 3, 1 | 2));
        Ok(DUMP_ZONE_START[pzone] + (track * 2 + which) * ZONE_BLOCKS[pzone])
    }
}

/// The virtual zone an LBA is in, for a disk type.
pub fn zone_of(disk_type: u8, lba: usize) -> Option<usize> {
    let ends = ZONE_END.get(usize::from(disk_type))?;
    if lba >= BLOCKS {
        return None;
    }
    Some(
        ends.iter()
            .position(|&end| lba < usize::from(end))
            .expect("every LBA is in a zone"),
    )
}

/// A block's length on a disk of this type.
pub fn block_len(disk_type: u8, lba: usize) -> Option<usize> {
    let zone = zone_of(disk_type, lba)?;
    Some(ZONE_BLOCKS[usize::from(ZONE_TO_PHYS[usize::from(disk_type)][zone])])
}

/// Where a block starts in a retail dump of a disk of this type.
pub fn retail_offset(disk_type: u8, lba: usize) -> Option<usize> {
    let kind = usize::from(disk_type);
    let ends = ZONE_END.get(kind)?;
    let zone = zone_of(disk_type, lba)?;
    let mut at = 0;
    for earlier in 0..zone {
        let from = if earlier == 0 {
            0
        } else {
            usize::from(ends[earlier - 1])
        };
        let blocks = usize::from(ends[earlier]) - from;
        at += blocks * ZONE_BLOCKS[usize::from(ZONE_TO_PHYS[kind][earlier])];
    }
    let from = if zone == 0 {
        0
    } else {
        usize::from(ends[zone - 1])
    };
    Some(at + (lba - from) * ZONE_BLOCKS[usize::from(ZONE_TO_PHYS[kind][zone])])
}

/// Where every block starts in a retail dump of a disk of this type, and where the last ends.
pub fn retail_offsets(disk_type: u8) -> Option<Vec<usize>> {
    if usize::from(disk_type) >= ZONE_END.len() {
        return None;
    }
    let mut offsets = Vec::with_capacity(BLOCKS + 1);
    let mut at = 0;
    for lba in 0..BLOCKS {
        offsets.push(at);
        at += block_len(disk_type, lba).expect("an LBA of the disk");
    }
    offsets.push(at);
    Some(offsets)
}

/// A 64DD disk, held as a retail dump whatever container it came in.
#[derive(Clone)]
pub struct Disk {
    image: Vec<u8>,
    format: DiskFormat,
    system: SystemArea,
    /// The drive wrote a block since the image was read or last taken.
    dirty: bool,
}

impl Disk {
    /// Reads an image in any of the three containers, choosing by length and system data.
    pub fn parse(image: Vec<u8>) -> Result<Self, Error> {
        match image.len() {
            RETAIL_BYTES => Self::from_ndd(image),
            DUMP_BYTES => Self::from_mame(image),
            _ => Self::from_master(image),
        }
    }

    /// Reads a retail dump.
    fn from_ndd(image: Vec<u8>) -> Result<Self, Error> {
        let system = system_data(&image)?;
        Ok(Self {
            image,
            format: DiskFormat::Ndd,
            system,
            dirty: false,
        })
    }

    /// Reads a MAME image, putting its blocks back in LBA order.
    fn from_mame(image: Vec<u8>) -> Result<Self, Error> {
        let system = system_data(&image)?;
        if system.region.is_development() {
            return Err(Error::Malformed("a development disk has no MAME layout"));
        }
        let mut retail = vec![0u8; RETAIL_BYTES];
        for lba in 0..BLOCKS {
            let len = block_len(system.disk_type, lba).expect("an LBA of the disk");
            let at = system.mame_offset(lba)?;
            let from = image
                .get(at..at + len)
                .ok_or(Error::Malformed("a defect table runs past the image"))?;
            let to = retail_offset(system.disk_type, lba).expect("an LBA of the disk");
            retail[to..to + len].copy_from_slice(from);
        }
        Ok(Self {
            image: retail,
            format: DiskFormat::Mame,
            system,
            dirty: false,
        })
    }

    /// Reads an SDK master: a 0x200 header, then every block from LBA 24 on.
    fn from_master(image: Vec<u8>) -> Result<Self, Error> {
        let image_len = image.len();
        if image_len != MASTER_BYTES {
            return Err(Error::BadSize(image_len));
        }
        let header = image.get(..MASTER_HEADER).expect("a master has its header");
        let system = SystemArea::from_record(header, false)
            .or_else(|| SystemArea::from_record(header, true))
            .ok_or(Error::NoSystemData)?;
        let development = system.region.is_development();
        let record_len = if development { DEV_RECORD } else { RECORD };
        let mut retail = vec![0u8; RETAIL_BYTES];
        // The system data repeats over its block's sectors, with the retail markers the SDK
        // master leaves off: format type $10 and the $10 over the disk type.
        let mut record = header[..record_len].to_vec();
        record[4] = 0x10;
        record[5] = 0x10 | system.disk_type;
        let slots = if development { DEV_SLOTS } else { RETAIL_SLOTS };
        for slot in slots {
            let at = retail_offset(system.disk_type, slot).expect("a system block");
            for sector in 0..SECTORS_PER_BLOCK {
                let from = at + sector * record_len;
                retail[from..from + record_len].copy_from_slice(&record);
            }
        }
        // The disk ID repeats over the sectors of blocks 14 and 15.
        let id = header.get(0x100..0x1E8).ok_or(Error::NoSystemData)?;
        for slot in [14usize, 15] {
            let at = retail_offset(system.disk_type, slot).expect("a disk ID block");
            for sector in 0..SECTORS_PER_BLOCK {
                let from = at + sector * ZONE_SECTORS[0] as usize;
                retail[from..from + RECORD].copy_from_slice(id);
            }
        }
        let mut at = MASTER_HEADER;
        for lba in SYSTEM_BLOCKS..BLOCKS {
            let block_bytes = block_len(system.disk_type, lba).expect("an LBA of the disk");
            let to = retail_offset(system.disk_type, lba).expect("an LBA of the disk");
            let from = image
                .get(at..at + block_bytes)
                .ok_or(Error::BadSize(image_len))?;
            retail[to..to + block_bytes].copy_from_slice(from);
            at += block_bytes;
        }
        Ok(Self {
            image: retail,
            format: DiskFormat::D64,
            system,
            dirty: false,
        })
    }

    /// The container this disk was read from.
    pub fn format(&self) -> DiskFormat {
        self.format
    }

    /// The disk's system data.
    pub fn system(&self) -> &SystemArea {
        &self.system
    }

    /// The disk's type, 0 to 6.
    pub fn disk_type(&self) -> u8 {
        self.system.disk_type
    }

    /// The disk's four ASCII ID bytes, from the first sector of block 14.
    pub fn id(&self) -> [u8; 4] {
        let at = retail_offset(self.system.disk_type, 14).expect("a disk ID block");
        self.image[at..at + 4].try_into().expect("four bytes")
    }

    /// The disk as a retail dump holds it: every block in LBA order.
    pub fn retail(&self) -> &[u8] {
        &self.image
    }

    /// One block's bytes.
    pub fn block(&self, lba: usize) -> Option<&[u8]> {
        let len = block_len(self.system.disk_type, lba)?;
        let at = retail_offset(self.system.disk_type, lba)?;
        self.image.get(at..at + len)
    }

    /// One block's length.
    pub fn block_len(&self, lba: usize) -> Option<usize> {
        block_len(self.system.disk_type, lba)
    }

    /// One block's bytes, to write into. The drive is what refuses a ROM-area write (`§4.4`);
    /// this is the RAM area's store, and every call is a write the save path has to keep.
    pub fn block_mut(&mut self, lba: usize) -> Option<&mut [u8]> {
        let len = block_len(self.system.disk_type, lba)?;
        let at = retail_offset(self.system.disk_type, lba)?;
        self.dirty = true;
        self.image.get_mut(at..at + len)
    }

    /// Whether the drive wrote a block since the image was read or last taken.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// The image to save, if the drive wrote since the last call. Taking it clears the flag, so a
    /// second call is free; `None` when there is nothing to write.
    pub fn take_body(&mut self) -> Option<Vec<u8>> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        Some(self.image.clone())
    }

    /// A cheap name for the disk: its region, type and ID. The drive's state records it so a state
    /// taken with another disk is refused by name; the disk's bytes are not in the state, because
    /// the disk is the one piece of media that stays outside it (`§4.4`).
    pub fn signature(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let bytes = self
            .id()
            .into_iter()
            .chain([self.disk_type(), u8::from(self.system.region.is_development())]);
        for byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        }
        hash
    }

    /// The disk in a MAME image's layout: physical order, defect and spare tracks zero.
    pub fn to_mame(&self) -> Result<Vec<u8>, Error> {
        if self.system.region.is_development() {
            return Err(Error::Malformed("a development disk has no MAME layout"));
        }
        let mut out = vec![0u8; DUMP_BYTES];
        for lba in 0..BLOCKS {
            let len = block_len(self.system.disk_type, lba).expect("an LBA of the disk");
            let at = self.system.mame_offset(lba)?;
            let from = retail_offset(self.system.disk_type, lba).expect("an LBA of the disk");
            out[at..at + len].copy_from_slice(&self.image[from..from + len]);
        }
        Ok(out)
    }
}

/// The system data of an image whose system blocks are all in the first zone, where both
/// layouts put them at the same offset.
fn system_data(image: &[u8]) -> Result<SystemArea, Error> {
    let block = |slot: usize| image.get(slot * ZONE_BLOCKS[0]..(slot + 1) * ZONE_BLOCKS[0]);
    for slot in RETAIL_SLOTS {
        if let Some(area) = block(slot).and_then(|bytes| SystemArea::parse(bytes, false)) {
            return Ok(area);
        }
    }
    for slot in DEV_SLOTS {
        if let Some(area) = block(slot).and_then(|bytes| SystemArea::parse(bytes, true)) {
            return Ok(area);
        }
    }
    Err(Error::NoSystemData)
}
