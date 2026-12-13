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

// --- A small ARM assembler ------------------------------------------------------------------
//
// The perf scene and the rewind probe are a few dozen instructions each, more than a hand-written
// word list survives: every branch offset and pool literal would be counted by hand, and a single
// slip would show up as a wrong polygon count rather than as an assembler error. `ArmAsm` keeps
// the words readable, patches branches by label and appends the literal pool at the end.

/// `mov rd, rm`.
pub const fn e_mov_reg(rd: u32, rm: u32) -> u32 {
    0xE1A0_0000 | (rd << 12) | rm
}

/// `mov rd, rm, lsl #shift`.
pub const fn e_mov_lsl(rd: u32, rm: u32, shift: u32) -> u32 {
    0xE1A0_0000 | (rd << 12) | ((shift & 0x1F) << 7) | rm
}

/// `add rd, rn, #imm` for an 8-bit immediate.
pub const fn e_add(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE280_0000 | (rn << 16) | (rd << 12) | (imm & 0xFF)
}

/// `sub rd, rn, #imm` for an 8-bit immediate.
pub const fn e_sub(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE240_0000 | (rn << 16) | (rd << 12) | (imm & 0xFF)
}

/// `sub rd, rn, rm`.
pub const fn e_sub_reg(rd: u32, rn: u32, rm: u32) -> u32 {
    0xE040_0000 | (rn << 16) | (rd << 12) | rm
}

/// `subs rd, rn, #imm` for an 8-bit immediate.
pub const fn e_subs(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE250_0000 | (rn << 16) | (rd << 12) | (imm & 0xFF)
}

/// `tst rn, rm`.
pub const fn e_tst_reg(rn: u32, rm: u32) -> u32 {
    0xE110_0000 | (rn << 16) | rm
}

/// `orr rd, rn, rm, lsl #shift`.
pub const fn e_orr_lsl(rd: u32, rn: u32, rm: u32, shift: u32) -> u32 {
    0xE180_0000 | (rn << 16) | (rd << 12) | ((shift & 0x1F) << 7) | rm
}

/// `eor rd, rn, rm, lsl #shift`.
pub const fn e_eor_lsl(rd: u32, rn: u32, rm: u32, shift: u32) -> u32 {
    0xE020_0000 | (rn << 16) | (rd << 12) | ((shift & 0x1F) << 7) | rm
}

/// `str rd, [rn, #imm]`, offset up.
pub const fn e_str(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE580_0000 | (rn << 16) | (rd << 12) | (imm & 0xFFF)
}

/// `ldr rd, [rn, #imm]`, offset up.
pub const fn e_ldr(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE590_0000 | (rn << 16) | (rd << 12) | (imm & 0xFFF)
}

/// An ARM program under construction: words, named labels and a literal pool.
#[derive(Default)]
pub struct ArmAsm {
    words: Vec<u32>,
    labels: Vec<(&'static str, usize)>,
    branches: Vec<(usize, &'static str, u32)>,
    literals: Vec<u32>,
    loads: Vec<(usize, u32)>,
}

impl ArmAsm {
    pub fn new() -> ArmAsm {
        ArmAsm::default()
    }

    pub fn word(&mut self, word: u32) {
        self.words.push(word);
    }

    pub fn label(&mut self, name: &'static str) {
        self.labels.push((name, self.words.len()));
    }

    pub fn mov(&mut self, rd: u32, imm: u32) {
        self.word(mov(rd, imm));
    }

    pub fn mov_reg(&mut self, rd: u32, rm: u32) {
        self.word(e_mov_reg(rd, rm));
    }

    pub fn mov_lsl(&mut self, rd: u32, rm: u32, shift: u32) {
        self.word(e_mov_lsl(rd, rm, shift));
    }

    pub fn add(&mut self, rd: u32, rn: u32, imm: u32) {
        self.word(e_add(rd, rn, imm));
    }

    pub fn sub(&mut self, rd: u32, rn: u32, imm: u32) {
        self.word(e_sub(rd, rn, imm));
    }

    pub fn sub_reg(&mut self, rd: u32, rn: u32, rm: u32) {
        self.word(e_sub_reg(rd, rn, rm));
    }

    pub fn subs(&mut self, rd: u32, rn: u32, imm: u32) {
        self.word(e_subs(rd, rn, imm));
    }

    pub fn tst_reg(&mut self, rn: u32, rm: u32) {
        self.word(e_tst_reg(rn, rm));
    }

    pub fn orr_lsl(&mut self, rd: u32, rn: u32, rm: u32, shift: u32) {
        self.word(e_orr_lsl(rd, rn, rm, shift));
    }

    pub fn eor_lsl(&mut self, rd: u32, rn: u32, rm: u32, shift: u32) {
        self.word(e_eor_lsl(rd, rn, rm, shift));
    }

    pub fn str(&mut self, rd: u32, rn: u32, imm: u32) {
        self.word(e_str(rd, rn, imm));
    }

    pub fn ldr(&mut self, rd: u32, rn: u32, imm: u32) {
        self.word(e_ldr(rd, rn, imm));
    }

    /// `ldr rd, [pc, #…]` loading `value` from the pool `finish` appends.
    pub fn ldr_lit(&mut self, rd: u32, value: u32) {
        self.loads.push((self.words.len(), rd));
        self.literals.push(value);
        self.words.push(0);
    }

    fn branch(&mut self, opcode: u32, to: &'static str) {
        self.branches.push((self.words.len(), to, opcode));
        self.words.push(opcode);
    }

    /// `b label`.
    pub fn b(&mut self, to: &'static str) {
        self.branch(0xEA00_0000, to);
    }

    /// `bne label`.
    pub fn bne(&mut self, to: &'static str) {
        self.branch(0x1A00_0000, to);
    }

    /// `beq label`.
    pub fn beq(&mut self, to: &'static str) {
        self.branch(0x0A00_0000, to);
    }

    /// Patch every branch and literal load, then append the pool. The program must stay inside the
    /// 0x400-byte segment `image` gives it, which `finish` checks.
    pub fn finish(mut self) -> Vec<u32> {
        let pool = self.words.len();
        for (index, (at, rd)) in self.loads.iter().enumerate() {
            let literal = pool + index;
            assert!(literal >= at + 2, "a literal must sit after its load");
            let imm = (literal - (at + 2)) * 4;
            assert!(imm < 4096, "the literal pool is out of ldr's 12-bit reach");
            self.words[*at] = 0xE59F_0000 | (rd << 12) | imm as u32;
        }
        for (at, name, opcode) in &self.branches {
            let target = self
                .labels
                .iter()
                .find(|(label, _)| label == name)
                .unwrap_or_else(|| panic!("no label {name}"))
                .1;
            let delta = target as i64 - (*at as i64 + 2);
            self.words[*at] = opcode | (delta as u32 & 0x00FF_FFFF);
        }
        self.words.extend_from_slice(&self.literals);
        assert!(
            self.words.len() <= 0x100,
            "the program overflows its segment"
        );
        self.words
    }
}

// --- The synthetic scenes -------------------------------------------------------------------

/// The ARM7's half of every scene: a six-instruction loop that keeps the second CPU issuing
/// instructions and touching main RAM all frame, so the perf figure is both CPUs' and the state
/// has a page of RAM changing between snapshots.
pub fn busy_arm7() -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, SCRATCH);
    asm.label("loop");
    asm.add(1, 1, 7);
    asm.eor_lsl(2, 1, 1, 3);
    asm.str(1, 0, 0);
    asm.ldr(3, 0, 0);
    asm.add(1, 1, 2);
    asm.b("loop");
    asm.finish()
}

/// The perf scene's ARM9 program: 2,000 triangles a frame into the geometry FIFO (a 50 x 40 grid
/// of 128-unit triangles over the viewport), `SWAP_BUFFERS`, then a poll of `GXSTAT` bit 14 until
/// the engine has run the list, so exactly one frame's worth is queued at a time. Vertices are
/// `VTX_16`'s 16-bit clip-space pairs against the identity projection, so a vertex is in view
/// whenever it is inside ±4096 on both axes.
pub fn scene_arm9() -> Vec<u32> {
    const FIFO: u32 = 0x0400_0400;
    const GXSTAT: u32 = 0x0400_0600;
    /// Both faces, no lights, and alpha 31: `alpha = 31 * 2 + 1 = 63`, an opaque polygon.
    const OPAQUE_BOTH_FACES: u32 = 0x001F_00C0;
    /// `GXSTAT` bit 14: commands are queued and have not all run yet.
    const EXECUTING: u32 = 0x4000;
    let mut asm = ArmAsm::new();
    asm.ldr_lit(12, FIFO);
    asm.ldr_lit(11, GXSTAT);
    asm.ldr_lit(10, EXECUTING);
    asm.mov(0, 0); // r0 is the zero the FIFO's zero parameters come from
    asm.mov(1, 0x10); // MTX_MODE: projection
    asm.str(1, 12, 0);
    asm.str(0, 12, 0);
    asm.mov(1, 0x15); // MTX_IDENTITY
    asm.str(1, 12, 0);
    asm.mov(1, 0x29); // POLYGON_ATTR
    asm.str(1, 12, 0);
    asm.ldr_lit(1, OPAQUE_BOTH_FACES);
    asm.str(1, 12, 0);
    asm.label("frame");
    asm.mov(1, 0x40); // BEGIN_VTXS
    asm.str(1, 12, 0);
    asm.str(0, 12, 0); // triangles
    asm.mov(9, 40); // rows
    asm.label("row");
    asm.mov(8, 50); // columns
    asm.sub(7, 9, 1);
    asm.mov_lsl(7, 7, 7); // (row - 1) * 128
    asm.ldr_lit(6, 2560);
    asm.sub_reg(7, 7, 6); // y0
    asm.label("col");
    asm.sub(5, 8, 1);
    asm.mov_lsl(5, 5, 7); // (col - 1) * 128
    asm.ldr_lit(6, 3200);
    asm.sub_reg(5, 5, 6); // x0
    // Vertex (x0, y0).
    asm.orr_lsl(3, 5, 7, 16);
    asm.mov(1, 0x23); // VTX_16
    asm.str(1, 12, 0);
    asm.str(3, 12, 0);
    asm.str(0, 12, 0); // z = 0
    // Vertex (x0 + 128, y0).
    asm.add(3, 5, 128);
    asm.orr_lsl(3, 3, 7, 16);
    asm.mov(1, 0x23);
    asm.str(1, 12, 0);
    asm.str(3, 12, 0);
    asm.str(0, 12, 0);
    // Vertex (x0, y0 + 128).
    asm.add(3, 7, 128);
    asm.orr_lsl(3, 5, 3, 16);
    asm.mov(1, 0x23);
    asm.str(1, 12, 0);
    asm.str(3, 12, 0);
    asm.str(0, 12, 0);
    asm.subs(8, 8, 1);
    asm.bne("col");
    asm.subs(9, 9, 1);
    asm.bne("row");
    asm.mov(1, 0x50); // SWAP_BUFFERS
    asm.str(1, 12, 0);
    asm.str(0, 12, 0); // no W-buffer
    asm.label("wait");
    asm.ldr(1, 11, 0);
    asm.tst_reg(1, 10);
    asm.bne("wait");
    asm.b("frame");
    asm.finish()
}

/// The 3D scene: 2,000 opaque triangles a frame on Engine A and the busy ARM7 loop.
pub fn scene_image() -> Vec<u8> {
    image(&scene_arm9(), &busy_arm7())
}

/// The 2D scene's ARM9 program: display mode 0 with BG0 on, sixteen palette entries and 256 words
/// of the map rewritten each frame, and `BG0HOFS` scrolled a pixel a frame. Everything it touches
/// is VRAM, which is the block a 2D-only frame changes.
pub fn flat_arm9() -> Vec<u32> {
    const DISPCNT: u32 = 0x0400_0000;
    const PALETTE: u32 = 0x0500_0000;
    const MAP: u32 = 0x0600_8000;
    let mut asm = ArmAsm::new();
    asm.ldr_lit(0, DISPCNT);
    asm.ldr_lit(1, 0x0001_0000); // mode 0, BG0 on
    asm.str(1, 0, 0);
    asm.ldr_lit(7, PALETTE);
    asm.ldr_lit(8, MAP);
    asm.mov(9, 0); // frame counter, the colour source
    asm.label("frame");
    asm.mov_reg(2, 7); // palette cursor
    asm.mov(3, 16);
    asm.label("pal");
    asm.orr_lsl(6, 9, 3, 10); // (frame << 10) | index
    asm.str(6, 2, 0);
    asm.add(2, 2, 4);
    asm.subs(3, 3, 1);
    asm.bne("pal");
    asm.mov_reg(2, 8); // map cursor
    asm.mov(3, 255); // an 8-bit count: 255 map words a frame is a 1 KiB churn
    asm.label("map");
    asm.orr_lsl(6, 9, 3, 16);
    asm.str(6, 2, 0);
    asm.add(2, 2, 4);
    asm.subs(3, 3, 1);
    asm.bne("map");
    asm.str(9, 0, 0x10); // BG0HOFS
    asm.add(9, 9, 1);
    asm.b("frame");
    asm.finish()
}

/// The 2D scene: a scrolling text background on Engine A and the busy ARM7 loop.
pub fn flat_image() -> Vec<u8> {
    image(&flat_arm9(), &busy_arm7())
}

/// An ALU-only ARM9 program: a tight loop of register arithmetic, no memory, so a timing probe
/// measures the interpreter and nothing else.
pub fn alu_arm9() -> Vec<u32> {
    let mut asm = ArmAsm::new();
    asm.mov(0, 1);
    asm.mov(1, 0);
    asm.mov(2, 0);
    asm.label("loop");
    asm.add(0, 0, 1);
    asm.eor_lsl(1, 1, 0, 3);
    asm.orr_lsl(2, 2, 1, 5);
    asm.subs(3, 0, 0);
    asm.bne("loop");
    asm.finish()
}

/// The ALU probe's image.
pub fn alu_image() -> Vec<u8> {
    image(&alu_arm9(), &busy_arm7())
}
