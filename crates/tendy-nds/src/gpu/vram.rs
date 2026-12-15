// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/memory/.
//
// Upstream notice (src/core/memory/memory.cpp at that commit):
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
//! VRAM as nine banks and a mapping, not as one flat block (`05-ds.md` §6.1).
//!
//! GBATEK, *DS Memory Control - VRAM*: the 656 KiB of VRAM are nine banks (A-D 128 KiB, E 64 KiB,
//! F and G 16 KiB, H 32 KiB, I 16 KiB) and each `VRAMCNT` register says where its bank appears.
//! Nothing has a fixed address: the same bank can be Engine A's background today and the ARM7's
//! RAM tomorrow, and two banks can overlap one address, in which case reads OR their bytes and a
//! write lands in both.
//!
//! The address space this maps:
//!
//! ```text
//! $06000000-$061FFFFF  Engine A backgrounds (32 slots of 16 KiB)
//! $06200000-$063FFFFF  Engine B backgrounds (8 slots)
//! $06400000-$065FFFFF  Engine A objects (16 slots)
//! $06600000-$067FFFFF  Engine B objects (8 slots)
//! $06800000-$06FFFFFF  the capture unit and the raw VRAM display (64 slots)
//! $06000000-$063FFFFF  the same addresses on the ARM7, as two banks of 128 KiB
//! ```

/// Sizes of banks A to I, and where each one starts in the flat buffer below.
const BANK_AT: [usize; 9] = [
    0x0_0000, 0x2_0000, 0x4_0000, 0x6_0000, 0x8_0000, 0x9_0000, 0x9_4000, 0x9_8000, 0xA_0000,
];
/// The whole of VRAM, which is also §10's state block size for it.
pub const VRAM_LEN: usize = 0xA_4000;

/// NooDS's `VramMapping` holds at most seven pointers; more than that never happens in practice.
const MAX_REGIONS: usize = 7;

/// A run of one bank that a mapping slot points at: a 16 KiB slice, or a whole bank.
#[derive(Clone, Copy, Default)]
struct Region {
    base: u32,
    len: u32,
}

/// One addressable slot: the banks that answer at it, in the order they were mapped.
#[derive(Clone, Copy, Default)]
struct Mapping {
    regions: [Region; MAX_REGIONS],
    count: u8,
}

impl Mapping {
    fn add(&mut self, base: usize, len: usize) {
        if (self.count as usize) < MAX_REGIONS {
            self.regions[self.count as usize] = Region {
                base: base as u32,
                len: len as u32,
            };
            self.count += 1;
        }
    }

    /// A byte at `at` (the offset within the slot): overlapping mappings OR their bytes.
    fn read(&self, banks: &[u8], at: usize) -> u8 {
        let mut value = 0;
        for region in &self.regions[..self.count as usize] {
            if (at as u32) < region.len {
                value |= banks[region.base as usize + at];
            }
        }
        value
    }

    /// A byte at `at`: every mapping under the address takes the write.
    fn write(&self, banks: &mut [u8], at: usize, value: u8) {
        for region in &self.regions[..self.count as usize] {
            if (at as u32) < region.len {
                banks[region.base as usize + at] = value;
            }
        }
    }
}

/// The nine banks, their `VRAMCNT` bytes, and the tables the mapping rebuilds.
pub struct Vram {
    banks: Box<[u8]>,
    /// `VRAMCNT_A` to `VRAMCNT_I`: bit 7 enables a bank, bits 0-2 pick its use, bits 3-4 its
    /// offset within that use.
    pub cnt: [u8; 9],
    eng_a_bg: [Mapping; 32],
    eng_b_bg: [Mapping; 8],
    eng_a_obj: [Mapping; 16],
    eng_b_obj: [Mapping; 8],
    lcdc: [Mapping; 64],
    vram7: [Mapping; 2],
    /// Engine A's extended palettes: backgrounds 0-3 and the object palette, each an 8 KiB
    /// region of one bank, or nothing when the bank is elsewhere.
    eng_a_ext: [Option<u32>; 5],
    eng_b_ext: [Option<u32>; 5],
    /// The 3D engine's texture memory: one whole bank a slot, banks A to D, 128 KiB each.
    tex3d: [Option<u32>; 4],
    /// The 3D engine's palette memory: 16 KiB slots from bank E's four, then F and G.
    pal3d: [Option<u32>; 6],
    /// `VRAMSTAT`: bit 0 says bank C serves the ARM7, bit 1 bank D.
    pub stat: u8,
}

impl Vram {
    pub fn new() -> Vram {
        Vram {
            banks: vec![0; VRAM_LEN].into_boxed_slice(),
            cnt: [0; 9],
            eng_a_bg: [Mapping::default(); 32],
            eng_b_bg: [Mapping::default(); 8],
            eng_a_obj: [Mapping::default(); 16],
            eng_b_obj: [Mapping::default(); 8],
            lcdc: [Mapping::default(); 64],
            vram7: [Mapping::default(); 2],
            eng_a_ext: [None; 5],
            eng_b_ext: [None; 5],
            tex3d: [None; 4],
            pal3d: [None; 6],
            stat: 0,
        }
    }

    /// A store to `VRAMCNT_A` to `VRAMCNT_I`: remember it and rebuild the mapping.
    pub fn write_cnt(&mut self, index: usize, value: u8) {
        if index < 9 {
            // NooDS's `writeVramCnt`: which bits each bank has depends on the bank. A and B have
            // no MST bit 2, E has neither offset nor bit 2, H and I have no offset.
            const MASKS: [u8; 9] = [0x9B, 0x9B, 0x9F, 0x9F, 0x87, 0x9F, 0x9F, 0x83, 0x83];
            self.cnt[index] = value & MASKS[index];
            self.remap();
        }
    }

    /// The bytes of one bank, for a test or a state block.
    pub fn bank(&self, index: usize) -> &[u8] {
        &self.banks[BANK_AT[index]..BANK_AT[index] + BANK_SIZES[index]]
    }

    pub fn bank_mut(&mut self, index: usize) -> &mut [u8] {
        let at = BANK_AT[index];
        &mut self.banks[at..at + BANK_SIZES[index]]
    }

    /// An extended palette region: `slot` 0-3 is a background, 4 the objects.
    pub fn ext_palette(&self, engine: usize, slot: usize) -> Option<&[u8]> {
        let ext = if engine == 0 {
            &self.eng_a_ext
        } else {
            &self.eng_b_ext
        };
        ext[slot].map(|base| &self.banks[base as usize..base as usize + 0x2000])
    }

    pub fn read8(&self, addr: u32, arm7: bool) -> u8 {
        if arm7 {
            return self.vram7[((addr & 0x3_FFFF) >> 17) as usize]
                .read(&self.banks, (addr & 0x1_FFFF) as usize);
        }
        match addr & 0xFFE0_0000 {
            0x0600_0000 => self.eng_a_bg[((addr & 0x7_FFFF) >> 14) as usize]
                .read(&self.banks, (addr & 0x3FFF) as usize),
            0x0620_0000 => self.eng_b_bg[((addr & 0x1_FFFF) >> 14) as usize]
                .read(&self.banks, (addr & 0x3FFF) as usize),
            0x0640_0000 => self.eng_a_obj[((addr & 0x3_FFFF) >> 14) as usize]
                .read(&self.banks, (addr & 0x3FFF) as usize),
            0x0660_0000 => self.eng_b_obj[((addr & 0x1_FFFF) >> 14) as usize]
                .read(&self.banks, (addr & 0x3FFF) as usize),
            _ => self.lcdc[((addr & 0xF_FFFF) >> 14) as usize]
                .read(&self.banks, (addr & 0x3FFF) as usize),
        }
    }

    pub fn write8(&mut self, addr: u32, value: u8, arm7: bool) {
        if arm7 {
            let slot = ((addr & 0x3_FFFF) >> 17) as usize;
            let at = (addr & 0x1_FFFF) as usize;
            self.vram7[slot].write(&mut self.banks, at, value);
            return;
        }
        let (map, at) = match addr & 0xFFE0_0000 {
            0x0600_0000 => (
                &mut self.eng_a_bg[((addr & 0x7_FFFF) >> 14) as usize],
                (addr & 0x3FFF) as usize,
            ),
            0x0620_0000 => (
                &mut self.eng_b_bg[((addr & 0x1_FFFF) >> 14) as usize],
                (addr & 0x3FFF) as usize,
            ),
            0x0640_0000 => (
                &mut self.eng_a_obj[((addr & 0x3_FFFF) >> 14) as usize],
                (addr & 0x3FFF) as usize,
            ),
            0x0660_0000 => (
                &mut self.eng_b_obj[((addr & 0x1_FFFF) >> 14) as usize],
                (addr & 0x3FFF) as usize,
            ),
            _ => (
                &mut self.lcdc[((addr & 0xF_FFFF) >> 14) as usize],
                (addr & 0x3FFF) as usize,
            ),
        };
        map.write(&mut self.banks, at, value);
    }

    /// A 16-bit read, aligned the way NooDS aligns a templated read.
    pub fn read16(&self, addr: u32, arm7: bool) -> u16 {
        let addr = addr & !1;
        u16::from(self.read8(addr, arm7)) | u16::from(self.read8(addr + 1, arm7)) << 8
    }

    /// Rebuild every mapping from `VRAMCNT`, the way NooDS's `updateVram` does.
    ///
    /// The 3D texture and palette tables (`tex3D`, `pal3D`) belong to the 3D engine and arrive
    /// with S6; a bank mapped to one of those uses is remembered but not readable yet.
    pub fn remap(&mut self) {
        let mut eng_a_bg = [Mapping::default(); 32];
        let mut eng_b_bg = [Mapping::default(); 8];
        let mut eng_a_obj = [Mapping::default(); 16];
        let mut eng_b_obj = [Mapping::default(); 8];
        let mut lcdc = [Mapping::default(); 64];
        let mut vram7 = [Mapping::default(); 2];
        let mut eng_a_ext = [None; 5];
        let mut eng_b_ext = [None; 5];
        let mut tex3d = [None; 4];
        let mut pal3d = [None; 6];
        self.stat = 0;

        for bank in 0..9 {
            let cnt = self.cnt[bank];
            if cnt & 0x80 == 0 {
                continue;
            }
            let use_case = cnt & 0x7;
            let ofs = ((cnt >> 3) & 0x3) as usize;
            let base = BANK_AT[bank];
            match bank {
                // Banks A to D: 128 KiB, eight slots each.
                0..=3 => {
                    let (lcdc_at, bg_slots, obj_slots) = match bank {
                        0 => (0, &mut eng_a_bg, &mut eng_a_obj),
                        1 => (8, &mut eng_a_bg, &mut eng_a_obj),
                        2 => (16, &mut eng_a_bg, &mut eng_a_obj),
                        _ => (24, &mut eng_a_bg, &mut eng_a_obj),
                    };
                    match use_case {
                        0 => {
                            for i in 0..8 {
                                lcdc[lcdc_at + i].add(base + (i << 14), 0x4000);
                            }
                        }
                        1 => {
                            for i in 0..8 {
                                bg_slots[(ofs << 3) + i].add(base + (i << 14), 0x4000);
                            }
                        }
                        2 if bank < 2 => {
                            for i in 0..8 {
                                obj_slots[(ofs << 3) + i].add(base + (i << 14), 0x4000);
                            }
                        }
                        2 => {
                            // Banks C and D can be the ARM7's own 128 KiB of VRAM instead.
                            vram7[ofs & 1].add(base, 0x2_0000);
                            self.stat |= 1 << (bank - 2);
                        }
                        4 if bank >= 2 => {
                            let obj_slots = if bank == 2 {
                                &mut eng_b_bg
                            } else {
                                &mut eng_b_obj
                            };
                            for (i, slot) in obj_slots.iter_mut().enumerate() {
                                slot.add(base + (i << 14), 0x4000);
                            }
                        }
                        _ => {
                            // 3 (textures on A-D) maps the whole bank as one 128 KiB slot.
                            tex3d[bank] = Some(base as u32);
                        }
                    }
                }
                // Bank E: 64 KiB.
                4 => match use_case {
                    0 => {
                        for i in 0..4 {
                            lcdc[32 + i].add(base + (i << 14), 0x4000);
                        }
                    }
                    1 => {
                        // 64 KiB: slots 0-3 of Engine A's backgrounds, at `$06000000`.
                        for (i, slot) in eng_a_bg.iter_mut().enumerate().take(4) {
                            slot.add(base + (i << 14), 0x4000);
                        }
                    }
                    2 => {
                        // 64 KiB: slots 0-3 of Engine A's objects, at `$06400000`.
                        for (i, slot) in eng_a_obj.iter_mut().enumerate().take(4) {
                            slot.add(base + (i << 14), 0x4000);
                        }
                    }
                    4 => {
                        // Background extended palette: slots 0-3, lower 32 KiB only.
                        for (i, slot) in eng_a_ext.iter_mut().enumerate().take(4) {
                            *slot = Some((base + (i << 13)) as u32);
                        }
                    }
                    3 => {
                        // 3D palette: four 16 KiB slots; slots 4-5 belong to banks F and G.
                        for (i, slot) in pal3d.iter_mut().enumerate().take(4) {
                            *slot = Some((base + (i << 14)) as u32);
                        }
                    }
                    _ => {}
                },
                // Banks F and G: 16 KiB, two slots.
                5 | 6 => {
                    let fixed = if bank == 5 { 36 } else { 37 };
                    let slot = ((ofs & 2) << 1) + (ofs & 1);
                    match use_case {
                        0 => lcdc[fixed].add(base, 0x4000),
                        1 => {
                            for i in 0..2 {
                                eng_a_bg[slot + (i << 1)].add(base, 0x4000);
                            }
                        }
                        2 => {
                            for i in 0..2 {
                                eng_a_obj[slot + (i << 1)].add(base, 0x4000);
                            }
                        }
                        4 => {
                            for i in 0..2 {
                                eng_a_ext[((ofs & 1) << 1) + i] = Some((base + (i << 13)) as u32);
                            }
                        }
                        5 => eng_a_ext[4] = Some(base as u32),
                        3 => pal3d[((ofs & 2) << 1) + (ofs & 1)] = Some(base as u32),
                        _ => {}
                    }
                }
                // Banks H and I: 32 KiB and 16 KiB, Engine B's background data and palettes.
                7 => match use_case {
                    0 => {
                        for i in 0..2 {
                            lcdc[38 + i].add(base + (i << 14), 0x4000);
                        }
                    }
                    1 => {
                        for i in 0..2 {
                            eng_b_bg[i].add(base + (i << 14), 0x4000);
                            eng_b_bg[4 + i].add(base + (i << 14), 0x4000);
                        }
                    }
                    2 => {
                        // Background extended palette: 32 KiB is slots 0-3, not the OBJ slot.
                        for (i, slot) in eng_b_ext.iter_mut().enumerate().take(4) {
                            *slot = Some((base + (i << 13)) as u32);
                        }
                    }
                    _ => {}
                },
                _ => match use_case {
                    0 => lcdc[40].add(base, 0x4000),
                    1 => {
                        for i in 0..2 {
                            eng_b_bg[2 + i].add(base, 0x4000);
                            eng_b_bg[6 + i].add(base, 0x4000);
                        }
                    }
                    2 => {
                        for slot in &mut eng_b_obj {
                            slot.add(base, 0x4000);
                        }
                    }
                    3 => eng_b_ext[4] = Some(base as u32),
                    _ => {}
                },
            }
        }

        self.eng_a_bg = eng_a_bg;
        self.eng_b_bg = eng_b_bg;
        self.eng_a_obj = eng_a_obj;
        self.eng_b_obj = eng_b_obj;
        self.lcdc = lcdc;
        self.vram7 = vram7;
        self.eng_a_ext = eng_a_ext;
        self.eng_b_ext = eng_b_ext;
        self.tex3d = tex3d;
        self.pal3d = pal3d;
    }

    /// The 128 KiB of texture memory a 3D texture address points into, or nothing when the bank
    /// it wants serves something else.
    pub fn texture(&self, address: u32) -> Option<&[u8]> {
        let base = self.tex3d[((address >> 17) & 3) as usize]?;
        Some(&self.banks[base as usize..base as usize + 0x2_0000])
    }

    /// The 16 KiB of palette memory a 3D palette address points into, or nothing when unmapped.
    pub fn palette3d(&self, address: u32) -> Option<&[u8]> {
        let base = self.pal3d[((address >> 14) as usize).min(5)]?;
        Some(&self.banks[base as usize..base as usize + 0x4000])
    }

    /// The nine banks, which is exactly the spec's VRAM block. The `VRAMCNT` bytes are not here:
    /// they live in the bus's I/O page like every other register, and are replayed into the
    /// mapping after a load.
    pub fn state(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.banks);
    }

    pub fn load_state(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() < VRAM_LEN {
            return false;
        }
        self.banks.copy_from_slice(&bytes[..VRAM_LEN]);
        self.remap();
        true
    }
}

impl Default for Vram {
    fn default() -> Self {
        Vram::new()
    }
}

/// Sizes of banks A to I, from GBATEK's table.
const BANK_SIZES: [usize; 9] = [
    0x2_0000, 0x2_0000, 0x2_0000, 0x2_0000, 0x1_0000, 0x4000, 0x4000, 0x8000, 0x4000,
];
