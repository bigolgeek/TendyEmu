//! The shared ARM core on its own: ARMv4T stays ARMv4T, the ARMv5TE additions work on the ARM9,
//! CP15 answers, and both TCMs are real memory. The GBA's own ROM tests still prove the v4T path.
//!
//! Every program here is hand-assembled from GBATEK's encodings; no firmware or ROM is involved.

use tendy_arm::cpu::{
    BANK_ABT, FLAG_C, FLAG_I, FLAG_N, FLAG_Q, FLAG_V, FLAG_Z, MODE_ABT, MODE_IRQ, MODE_SYS,
    MODE_UND, MODE_USR, VECTOR_ABT, VECTOR_UND,
};
use tendy_arm::{Bus, Cpu};

/// 64 KiB of flat RAM, enough for code and data in every test below.
struct Ram {
    bytes: Vec<u8>,
    /// Data reads through the bus, so a test can prove a `PLD` hint reads nothing.
    data_reads: u32,
    /// Whether an interrupt is being requested, for the wait-for-interrupt test.
    irq_requested: bool,
}

impl Ram {
    fn new() -> Ram {
        Ram {
            bytes: vec![0; 0x1_0000],
            data_reads: 0,
            irq_requested: false,
        }
    }

    fn write32(&mut self, addr: u32, value: u32) {
        let at = addr as usize;
        self.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
}

impl Bus for Ram {
    fn read8(&mut self, addr: u32) -> u8 {
        self.data_reads += 1;
        self.bytes[(addr as usize) & 0xFFFF]
    }

    fn read16(&mut self, addr: u32) -> u16 {
        self.data_reads += 1;
        let at = (addr as usize) & 0xFFFF;
        u16::from_le_bytes([self.bytes[at], self.bytes[(at + 1) & 0xFFFF]])
    }

    fn read32(&mut self, addr: u32) -> u32 {
        self.data_reads += 1;
        let at = (addr as usize) & 0xFFFF;
        u32::from_le_bytes([
            self.bytes[at],
            self.bytes[(at + 1) & 0xFFFF],
            self.bytes[(at + 2) & 0xFFFF],
            self.bytes[(at + 3) & 0xFFFF],
        ])
    }

    fn write8(&mut self, addr: u32, value: u8) {
        let at = (addr as usize) & 0xFFFF;
        self.bytes[at] = value;
    }

    fn write16(&mut self, addr: u32, value: u16) {
        let at = (addr as usize) & 0xFFFF;
        self.bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn write32(&mut self, addr: u32, value: u32) {
        let at = (addr as usize) & 0xFFFF;
        self.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// Instruction fetches do not go through the data path a `PLD` would touch.
    fn fetch16(&mut self, addr: u32) -> u16 {
        let at = (addr as usize) & 0xFFFF;
        u16::from_le_bytes([self.bytes[at], self.bytes[(at + 1) & 0xFFFF]])
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        let at = (addr as usize) & 0xFFFF;
        u32::from_le_bytes([
            self.bytes[at],
            self.bytes[(at + 1) & 0xFFFF],
            self.bytes[(at + 2) & 0xFFFF],
            self.bytes[(at + 3) & 0xFFFF],
        ])
    }

    fn irq_pending(&self) -> bool {
        false
    }

    fn irq_requested(&self) -> bool {
        self.irq_requested
    }
}

/// A v5TE core with `op` at `$1000`, ready to step.
fn arm9_at(op: u32) -> (Cpu, Ram) {
    let mut bus = Ram::new();
    bus.write32(0x1000, op);
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    (cpu, bus)
}

#[test]
fn armv5te_only_instructions_are_undefined_on_the_arm7tdmi() {
    // The ARMv5TE opcodes whose encodings the ARM7TDMI does not define. CLZ and the QADD family
    // share their patterns with ordinary data processing (`CMN`, `AND`, …), so a v4T core runs
    // those instead; BLX immediate and PLD are in the reserved `cond=1111` space and LDRD is the
    // extra-transfer pattern v4 leaves undefined, so all three must trap.
    for (name, op) in [
        ("BLX", 0xFA00_0002),
        ("LDRD", 0xE180_20D4),
        ("PLD", 0xF5D0_F004),
    ] {
        let mut bus = Ram::new();
        bus.write32(0x1000, op);
        let mut cpu = Cpu::new();
        cpu.r[15] = 0x1000;
        cpu.step(&mut bus);
        assert_eq!(
            cpu.mode(),
            MODE_UND,
            "{name}: the trap enters Undefined mode"
        );
        assert_eq!(cpu.r[15], VECTOR_UND, "{name}: PC is the Undefined vector");
        assert_eq!(cpu.r[14], 0x1004, "{name}: nothing executed");
    }
}

#[test]
fn clz_counts_leading_zeros() {
    // `CLZ r0, r1`: 0001 0110 1111 Rd 1111 0001 Rm.
    for (value, expected) in [(0x0000_FFFF, 16), (0x8000_0000, 0), (0, 32), (1, 31)] {
        let (mut cpu, mut bus) = arm9_at(0xE16F_0F11);
        cpu.r[1] = value;
        cpu.step(&mut bus);
        assert_eq!(cpu.r[0], expected, "CLZ of {value:#010x}");
    }
}

#[test]
fn qadd_saturates_and_sets_the_sticky_q_flag() {
    // `QADD r0, r1, r2`: 0001 0000 Rn=1 Rd=0 0000 0101 Rm=2 — `Rd = Rm + Rn`.
    let (mut cpu, mut bus) = arm9_at(0xE101_0052);
    cpu.r[1] = 1;
    cpu.r[2] = i32::MAX as u32;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], i32::MAX as u32, "saturated to the signed maximum");
    assert_ne!(cpu.cpsr & tendy_arm::cpu::FLAG_Q, 0, "Q is set");

    // `QSUB r0, r1, r2` (opcode 0010): bits 23-20 = 0010 → 0001 0010. `Rd = Rm - Rn`.
    let (mut cpu, mut bus) = arm9_at(0xE121_0052);
    cpu.r[1] = 1;
    cpu.r[2] = i32::MIN as u32;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], i32::MIN as u32, "saturated to the signed minimum");
    assert_ne!(cpu.cpsr & tendy_arm::cpu::FLAG_Q, 0, "Q is set");

    // A sum that fits leaves Q alone.
    let (mut cpu, mut bus) = arm9_at(0xE101_0052);
    cpu.r[1] = 7;
    cpu.r[2] = 5;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 12);
    assert_eq!(cpu.cpsr & tendy_arm::cpu::FLAG_Q, 0, "no saturation, no Q");
}

#[test]
fn qdadd_and_qdsub_saturate_the_doubling_first() {
    // ARM's own quick reference: `QDADD = SAT(Rm + SAT(Rn*2))`, `QDSUB = SAT(Rm - SAT(Rn*2))`.
    // The doubling saturates on its own, so `SAT(i32::MAX * 2)` is `i32::MAX` — not the wrapped
    // -2 an unwary implementation would add.
    let (mut cpu, mut bus) = arm9_at(0xE141_0052); // QDADD r0, r1, r2
    cpu.r[1] = i32::MAX as u32;
    cpu.r[2] = 0;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], i32::MAX as u32, "SAT(0 + SAT(MAX*2))");
    assert_ne!(cpu.cpsr & FLAG_Q, 0, "the doubling overflowed, so Q is set");

    // `QDSUB r0, r1, r2` (bits 23-20 = 0110): `Rd = Rm - SAT(Rn*2)`.
    let (mut cpu, mut bus) = arm9_at(0xE161_0052);
    cpu.r[1] = i32::MAX as u32;
    cpu.r[2] = 0;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], (-i32::MAX) as u32, "0 - SAT(MAX*2)");
    assert_ne!(cpu.cpsr & FLAG_Q, 0, "Q stays set");

    // Both fit without touching Q.
    let (mut cpu, mut bus) = arm9_at(0xE141_0052);
    cpu.r[1] = 5;
    cpu.r[2] = 3;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 13, "3 + 5*2");
    assert_eq!(cpu.cpsr & FLAG_Q, 0);
}

#[test]
fn blx_immediate_switches_to_thumb() {
    // `BLX $+10`: cond 1111, 27-25 = 101, H = 0, imm24 = 2 → target = PC+8+8, and T = 1.
    let (mut cpu, mut bus) = arm9_at(0xFA00_0002);
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x1010, "PC+8+nn*4, halfword aligned");
    assert_eq!(cpu.r[14], 0x1004, "LR is the instruction after the BLX");
    assert!(cpu.thumb(), "BLX always enters Thumb");
}

#[test]
fn arm_blx_register_links_and_switches_by_the_target_bit() {
    // `blx r0` = 1110 0001 0010 1111 1111 1111 0011 0000 → 0xE12FFF30.
    let (mut cpu, mut bus) = arm9_at(0xE12F_FF30);
    cpu.r[0] = 0x3001;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x3000, "PC = Rm with bit 0 cleared");
    assert_eq!(cpu.r[14], 0x1004, "LR is the instruction after the BLX");
    assert!(cpu.thumb(), "bit 0 of Rm set selects Thumb");
}

#[test]
fn thumb_blx_register_switches_by_bit_0_and_links_with_the_thumb_bit() {
    // `blx r3` = 010001 11 1 011 000 → $4798.
    let mut bus = Ram::new();
    bus.write16(0x2000, 0x4798);
    let mut cpu = Cpu::arm946e();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.r[3] = 0x3000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x3000, "the target's bit 0 is the state bit");
    assert!(!cpu.thumb(), "bit 0 clear: BLX reg enters ARM state");
    assert_eq!(cpu.r[14], 0x2003, "LR = R15+1, with the Thumb bit");

    // ARM ARM A7.1.18: T = target[0]; a Thumb target stays in Thumb.
    let mut cpu = Cpu::arm946e();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.r[3] = 0x3001;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x3000);
    assert!(cpu.thumb(), "bit 0 set: BLX reg stays in Thumb");
}

#[test]
fn thumb_pop_pc_switches_state_by_bit_0_on_the_arm9() {
    // `pop {r4, pc}` = 1011 1101 0001 0000 → 0xBD10.
    let mut bus = Ram::new();
    bus.write16(0x2000, 0xBD10);
    bus.write32(0x3000, 0x1234);
    bus.write32(0x3004, 0x4000);
    let mut cpu = Cpu::arm946e();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.r[13] = 0x3000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[4], 0x1234);
    assert_eq!(cpu.r[15], 0x4000);
    assert!(!cpu.thumb(), "bit 0 clear on the ARM9: back to ARM state");

    bus.write32(0x3004, 0x4001);
    let mut cpu = Cpu::arm946e();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.r[13] = 0x3000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x4000);
    assert!(cpu.thumb(), "bit 0 set on the ARM9: stays in Thumb");

    // The ARM7 keeps its pre-ARMv5 behaviour: POP {PC} stays in Thumb.
    let mut cpu = Cpu::new();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.r[13] = 0x3000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x4000);
    assert!(cpu.thumb(), "the ARM7 ignores bit 0");
}

#[test]
fn ldrd_and_strd_move_an_aligned_pair() {
    // `STRD r2, [r0], r4`: STRD with a register offset, pre-indexed, no write-back. Bits 7-4 are
    // `1SH1` = 1111 for STRD.
    let (mut cpu, mut bus) = arm9_at(0xE180_20F4);
    cpu.r[0] = 0x2000;
    cpu.r[4] = 0;
    cpu.r[2] = 0x1122_3344;
    cpu.r[3] = 0x5566_7788;
    cpu.step(&mut bus);
    assert_eq!(bus.read32(0x2000), 0x1122_3344);
    assert_eq!(bus.read32(0x2004), 0x5566_7788);

    // `LDRD r2, [r0], r4`: the same address, bits 7-4 = 1101.
    let mut cpu = Cpu::arm946e();
    bus.write32(0x1000, 0xE180_20D4);
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0x2000;
    cpu.r[4] = 0;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[2], 0x1122_3344);
    assert_eq!(cpu.r[3], 0x5566_7788);
}

#[test]
fn cp15_reads_the_arm946e_identification() {
    // `MRC p15, 0, r0, c0, c0, 0`.
    let (mut cpu, mut bus) = arm9_at(0xEE10_0F10);
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0x4105_9461, "ARM946E-S main ID");

    // `MRC p15, 0, r0, c0, c0, 1`: the cache type.
    let (mut cpu, mut bus) = arm9_at(0xEE10_0F30);
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0x0F0D_2112, "cache type register");
}

#[test]
fn the_data_tcm_answers_instead_of_the_bus() {
    // MCR p15,0,r0,c9,c1,0 with base $01000000 and n=5 (16 KiB); then control bit 16 enables it.
    let mut bus = Ram::new();
    bus.write32(0x1000, 0xEE09_0F11); // MCR p15,0,r0,c9,c1,0 — the DTCM's base and size
    bus.write32(0x1004, 0xEE01_0F10); // MCR p15,0,r0,c1,c0,0 — the control register
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0x0100_000A; // base $01000000, n=5
    cpu.step(&mut bus);
    cpu.r[0] = 0x0005_0078 | (1 << 16);
    cpu.step(&mut bus);
    {
        let cp15 = cpu.cp15.as_ref().expect("an ARM9 has CP15");
        assert_eq!(cp15.dtcm_base, 0x0100_0000, "the base took");
        assert_eq!(cp15.dtcm_size, 16 * 1024, "16 KiB, n=5");
        assert!(cp15.dtcm_enabled(), "control bit 16 enables the DTCM");
    }
    // The region register reads back what was written: `MRC p15,0,r1,c9,c1,0`.
    bus.write32(0x1008, 0xEE19_1F11);
    cpu.step(&mut bus);
    assert_eq!(cpu.r[1], 0x0100_000A, "base in 31-12, n=5 in 5-1");
    // A store through the core lands in the TCM array, not in the bus behind it.
    cpu.store32(&mut bus, 0x0100_0010, 0xDEAD_BEEF);
    assert_eq!(cpu.load32(&mut bus, 0x0100_0010), 0xDEAD_BEEF);
    assert_eq!(bus.read32(0x0100_0010), 0, "the bus never saw the store");
}

#[test]
fn misaligned_word_and_halfword_stores_force_align_in_dtcm() {
    // GBATEK, *Mis-aligned STR,STRH,STM,LDM,LDRD,STRD,PUSH,POP (forced align)*: "The mis-aligned
    // low bit(s) are ignored, the memory access goes to a forcibly aligned (rounded-down) memory
    // address".
    let mut bus = Ram::new();
    bus.write32(0x1000, 0xEE09_0F11); // MCR p15,0,r0,c9,c1,0 — the DTCM's base and size
    bus.write32(0x1004, 0xEE01_0F10); // MCR p15,0,r0,c1,c0,0 — the control register
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0x0100_000A; // base $01000000, n=5 (16 KiB)
    cpu.step(&mut bus);
    cpu.r[0] = 0x0005_0078 | (1 << 16);
    cpu.step(&mut bus);

    // `str r2, [r1]` at +1, +2 and +3: the aligned word takes the value whole.
    for offset in 1..=3 {
        cpu.store32(&mut bus, 0x0100_0010, 0xAAAA_AAAA);
        cpu.store32(&mut bus, 0x0100_0014, 0xBBBB_BBBB);
        bus.write32(0x1000, 0xE581_2000);
        cpu.r[15] = 0x1000;
        cpu.r[1] = 0x0100_0010 + offset;
        cpu.r[2] = 0x1122_3344;
        cpu.step(&mut bus);
        assert_eq!(
            cpu.load32(&mut bus, 0x0100_0010),
            0x1122_3344,
            "STR to +{offset} lands on the aligned word"
        );
        assert_eq!(
            cpu.load32(&mut bus, 0x0100_0014),
            0xBBBB_BBBB,
            "the next word is untouched"
        );
    }

    // `strh r2, [r1]` at +1: the aligned halfword takes the value whole.
    cpu.store16(&mut bus, 0x0100_0020, 0xAAAA);
    cpu.store16(&mut bus, 0x0100_0022, 0xBBBB);
    bus.write32(0x1000, 0xE1C1_20B0);
    cpu.r[15] = 0x1000;
    cpu.r[1] = 0x0100_0021;
    cpu.r[2] = 0x3344;
    cpu.step(&mut bus);
    assert_eq!(
        cpu.load16(&mut bus, 0x0100_0020),
        0x3344,
        "STRH to +1 lands on the aligned halfword"
    );
    assert_eq!(
        cpu.load16(&mut bus, 0x0100_0022),
        0xBBBB,
        "the next halfword is untouched"
    );
}

#[test]
fn misaligned_word_and_halfword_stores_force_align_in_itcm() {
    // The ITCM has no configurable base on the NDS; 32 KiB (n=6), control bit 18. The driver
    // runs from $9000, outside the window the write opens.
    let mut bus = Ram::new();
    bus.write32(0x9000, 0xEE09_0F31); // MCR p15,0,r0,c9,c1,1 — the ITCM's base and size
    bus.write32(0x9004, 0xEE01_0F10);
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x9000;
    cpu.r[0] = 0x0100_000C; // base bits ignored, n=6
    cpu.step(&mut bus);
    cpu.r[0] = 0x0005_0078 | (1 << 18);
    cpu.step(&mut bus);

    for offset in 1..=3 {
        cpu.store32(&mut bus, 0x0000_0010, 0xAAAA_AAAA);
        cpu.store32(&mut bus, 0x0000_0014, 0xBBBB_BBBB);
        bus.write32(0x9010, 0xE581_2000); // `str r2, [r1]`
        cpu.r[15] = 0x9010;
        cpu.r[1] = 0x0000_0010 + offset;
        cpu.r[2] = 0x1122_3344;
        cpu.step(&mut bus);
        assert_eq!(
            cpu.load32(&mut bus, 0x0000_0010),
            0x1122_3344,
            "STR to +{offset} lands on the aligned word"
        );
        assert_eq!(
            cpu.load32(&mut bus, 0x0000_0014),
            0xBBBB_BBBB,
            "the next word is untouched"
        );
    }

    cpu.store16(&mut bus, 0x0000_0020, 0xAAAA);
    cpu.store16(&mut bus, 0x0000_0022, 0xBBBB);
    bus.write32(0x9010, 0xE1C1_20B0); // `strh r2, [r1]`
    cpu.r[15] = 0x9010;
    cpu.r[1] = 0x0000_0021;
    cpu.r[2] = 0x3344;
    cpu.step(&mut bus);
    assert_eq!(
        cpu.load16(&mut bus, 0x0000_0020),
        0x3344,
        "STRH to +1 lands on the aligned halfword"
    );
    assert_eq!(
        cpu.load16(&mut bus, 0x0000_0022),
        0xBBBB,
        "the next halfword is untouched"
    );
}

#[test]
fn the_instruction_tcm_is_fetched_through() {
    // ITCM fixed at base $00000000 on the NDS (GBATEK, *DS Memory Control - Cache and TCM*:
    // "ITCM 32K, base=00000000h (fixed, not move-able)"), 32 KiB (n=6), control bit 18. The
    // driver runs from $9000 so its own fetches stay outside the ITCM window.
    let mut bus = Ram::new();
    bus.write32(0x9000, 0xEE09_0F31); // MCR p15,0,r0,c9,c1,1 — the ITCM's base and size
    bus.write32(0x9004, 0xEE01_0F10);
    bus.write32(0x9008, 0xEE19_1F31); // MRC p15,0,r1,c9,c1,1 — read it back
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x9000;
    cpu.r[0] = 0x0100_000C; // non-zero base bits are ignored; n=6
    cpu.step(&mut bus);
    cpu.r[0] = 0x0005_0078 | (1 << 18);
    cpu.step(&mut bus);
    {
        let cp15 = cpu.cp15.as_ref().expect("an ARM9 has CP15");
        assert_eq!(cp15.itcm_base, 0, "the NDS ITCM base is fixed at zero");
        assert_eq!(cp15.itcm_size, 32 * 1024, "32 KiB, n=6");
        assert!(cp15.itcm_enabled(), "control bit 18 enables the ITCM");
    }
    cpu.step(&mut bus);
    assert_eq!(
        cpu.r[1], 0x0000_000C,
        "C9,C1,1 reads back base zero and n=6"
    );
    // `mov r0, #7` at offset $100: the core fetches it from the TCM, not from flat RAM.
    cpu.store32(&mut bus, 0x0000_0100, 0xE3A0_0007);
    cpu.store32(&mut bus, 0x0000_0104, 0xEAFF_FFFE); // `b .`
    assert_eq!(
        bus.read32(0x0000_0100),
        0,
        "the code went into the TCM, not the bus"
    );
    cpu.r[15] = 0x0000_0100;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 7, "the instruction came out of the ITCM");
    assert_eq!(cpu.r[15], 0x0000_0104);
}

#[test]
fn cp15_itcm_base_is_fixed_at_zero() {
    // GBATEK, *ARM CP15 Tightly Coupled Memory (TCM)*: "The ITCM region base may be fixed
    // (read-only), for example, on the NDS, ITCM base is always 00000000h, nethertheless the
    // virtual size may be changed (allowing to mirror ITCM to higher addresses)."
    let mut bus = Ram::new();
    // The driver runs from $9000, outside the ITCM window the first write opens.
    bus.write32(0x9000, cp15_op(0xE, false, 0, 9, 1, 1)); // MCR p15,0,r0,c9,c1,1
    bus.write32(0x9004, cp15_op(0xE, true, 1, 9, 1, 1)); // MRC p15,0,r1,c9,c1,1
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x9000;
    cpu.r[0] = 0xFFFF_F00C; // every base bit set, n=6 (32 KiB)
    cpu.step(&mut bus);
    {
        let cp15 = cpu.cp15.as_ref().expect("an ARM9 has CP15");
        assert_eq!(cp15.itcm_base, 0, "the ITCM base ignores writes");
        assert_eq!(cp15.itcm_size, 32 * 1024, "the virtual size still took");
    }
    cpu.step(&mut bus);
    assert_eq!(
        cpu.r[1], 0x0000_000C,
        "C9,C1,1 reads base zero with the size field kept"
    );
    // A virtual size larger than the 32 KiB physical TCM mirrors it at the physical size:
    // "bigger sizes (TCM area is then filled with mirrors of physical TCM)". n=10 is 512 KiB.
    {
        let cp15 = cpu.cp15.as_mut().expect("an ARM9 has CP15");
        cp15.write(0, 9, 1, 1, 0x0000_0014);
        cp15.write(0, 1, 0, 0, 0x0005_0078 | (1 << 18));
        // A state blob from before the fix could carry a value in the dead base slot; the
        // read-back and the mapping must ignore it.
        cp15.itcm_base = 0x0100_0000;
    }
    assert_eq!(
        cpu.cp15
            .as_ref()
            .expect("an ARM9 has CP15")
            .read(0, 9, 1, 1),
        0x0000_0014,
        "C9,C1,1 reads base zero even when the state slot holds one"
    );
    cpu.store32(&mut bus, 0x0004_0004, 0x1122_3344);
    assert_eq!(
        cpu.load32(&mut bus, 0x0000_0004),
        0x1122_3344,
        "address $40004 mirrors physical ITCM offset 4"
    );
    assert_eq!(bus.read32(0x0004_0004), 0, "the bus never saw the store");
}

#[test]
fn thumb_blx_immediate_enters_arm_state() {
    // Format 19: `1111 0` (offset high) then `1110 1` (offset low, BLX). The pair at $2000 with
    // high = 0 and low = 2 goes to `$2004 + 4`.
    let mut bus = Ram::new();
    bus.write16(0x2000, 0xF000);
    bus.write16(0x2002, 0xE802);
    let mut cpu = Cpu::arm946e();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[14], 0x2004, "the first half loads PC+4");
    assert!(cpu.thumb(), "the first half does not switch state");
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x2008, "LR + off11*2");
    assert_eq!(cpu.r[14], 0x2005, "the return address keeps the Thumb bit");
    assert!(!cpu.thumb(), "BLX immediate enters ARM state");
}

#[test]
fn pld_is_a_hint_and_reads_nothing() {
    // `PLD [r0, #4]`: cond 1111, a single data transfer with Rd = R15, L=1, B=1, P=1, W=0.
    let (mut cpu, mut bus) = arm9_at(0xF5D0_F004);
    cpu.r[0] = 0x2000;
    let reads = bus.data_reads;
    assert_eq!(cpu.step(&mut bus), 1, "one cycle, no memory access");
    assert_eq!(bus.data_reads, reads, "the hint did not read the bus");
    assert_eq!(cpu.r[0], 0x2000, "the base register is untouched");
}

#[test]
fn bkpt_takes_the_prefetch_abort_vector() {
    // `BKPT #$1234`: imm12 = $123 in bits 19-8, imm4 = 4 in bits 3-0.
    let (mut cpu, mut bus) = arm9_at(0xE121_2374);
    cpu.step(&mut bus);
    assert_eq!(
        cpu.mode(),
        MODE_ABT,
        "Abort mode, through the prefetch vector"
    );
    assert_eq!(cpu.r[15], VECTOR_ABT);
    assert_eq!(
        cpu.r[14], 0x1004,
        "the next instruction is the return address"
    );
}

#[test]
fn thumb_bkpt_takes_the_prefetch_abort_vector_with_pc_plus_four() {
    // GBATEK, THUMB.17: "BKPT intended for debugging - enters Abort mode in ARM state via
    // Prefetch Abort vector"; "10111110b: BKPT nn ;software breakpoint (ARMv5 and up)";
    // "R14_abt=PC+4" and "PC=VVVV000Ch". With the BKPT at $2000 the return address is $2004,
    // so the documented prefetch-abort return `SUBS PC, R14, #4` retries the BKPT.
    let mut bus = Ram::new();
    bus.write16(0x2000, 0xBEC3);
    let mut cpu = Cpu::arm946e();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    let before = cpu.cpsr;
    cpu.step(&mut bus);
    assert_eq!(cpu.mode(), MODE_ABT, "Abort mode");
    assert!(!cpu.thumb(), "an exception enters ARM state");
    assert_eq!(cpu.r[15], VECTOR_ABT, "Prefetch Abort vector");
    assert_eq!(cpu.r[14], 0x2004, "R14_abt = PC + 4 for the BKPT at $2000");
    assert_eq!(cpu.spsr[BANK_ABT], before, "SPSR_abt = CPSR");
    assert_ne!(cpu.cpsr & FLAG_I, 0, "IRQs disabled on entry");
}

#[test]
fn thumb_bkpt_is_undefined_on_the_arm7tdmi() {
    // GBATEK, THUMB.17 marks BKPT "(ARMv5 and up)"; on the ARMv4T ARM7TDMI the format-17
    // encoding is unallocated and takes the Undefined Instruction vector.
    let mut bus = Ram::new();
    bus.write16(0x2000, 0xBEC3);
    let mut cpu = Cpu::new();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.step(&mut bus);
    assert_eq!(cpu.mode(), MODE_UND, "Undefined mode on ARMv4T");
    assert_eq!(cpu.r[15], VECTOR_UND, "Undefined vector");
}

#[test]
fn cp15_control_bit_13_moves_the_vectors_high() {
    // `MCR p15,0,r0,c1,c0,0` with bit 13 moves the vector table to $FFFF0000.
    let mut bus = Ram::new();
    bus.write32(0x1000, 0xEE01_0F10);
    bus.write32(0x1004, 0xEE00_0000); // LDC with no coprocessor behind it: undefined
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 1 << 13;
    cpu.step(&mut bus);
    assert_eq!(cpu.vector_base(), 0xFFFF_0000, "high vectors are on");
    cpu.step(&mut bus);
    assert_eq!(cpu.mode(), MODE_UND);
    assert_eq!(cpu.r[15], 0xFFFF_0004, "the Undefined vector, relocated");
}

#[test]
fn cp15_wait_for_interrupt_halts_until_a_request_is_enabled() {
    // `MCR p15, 0, r0, c7, c0, 4` — Wait For Interrupt (GBATEK, ARM CP15 cache commands).
    // It retires and halts the core; the next instruction does not run until an interrupt is
    // requested. `C7,C8,2` is the same command.
    for op in [0xEE07_0F90, 0xEE07_0F58] {
        let (mut cpu, mut bus) = arm9_at(op);
        bus.write32(0x1004, 0xE3A0_0007); // `mov r0, #7`: must not run while halted
        cpu.step(&mut bus);
        assert!(cpu.halted, "{op:#010x}: the write halts the core");
        assert_eq!(cpu.r[15], 0x1004, "{op:#010x}: the write itself retired");
        assert_eq!(
            cpu.step(&mut bus),
            1,
            "{op:#010x}: a halted step costs one cycle"
        );
        assert_eq!(cpu.r[0], 0, "{op:#010x}: nothing ran while halted");
        assert_eq!(cpu.r[15], 0x1004);
        // An enabled request wakes it: it runs the instruction after the WFI.
        bus.irq_requested = true;
        cpu.step(&mut bus);
        assert!(!cpu.halted, "{op:#010x}: the request wakes the core");
        assert_eq!(cpu.r[0], 7, "{op:#010x}: the next instruction ran");
    }
}

/// `MCR`/`MRC p15, 0, Rd, CRn, CRm, op2` with the given condition field.
fn cp15_op(cond: u32, read: bool, rd: u32, crn: u32, crm: u32, op2: u32) -> u32 {
    (cond << 28)
        | 0x0E00_0000
        | (u32::from(read) << 20)
        | (crn << 16)
        | (rd << 12)
        | 0x0F10
        | (op2 << 5)
        | crm
}

#[test]
fn cp15_mrc_to_r15_updates_the_condition_flags() {
    // ARM ARM, *MRC*: "If R15 is specified for <Rd>, the condition code flags are updated instead
    // of a general-purpose register"; N = data[31], Z = data[30], C = data[29], V = data[28], the
    // other 28 bits ignored.
    for (value, expected) in [
        (0x0000_0000, 0),
        (0xA000_0000, FLAG_N | FLAG_C),
        (0x5000_0000, FLAG_Z | FLAG_V),
        (0xF000_0000, FLAG_N | FLAG_Z | FLAG_C | FLAG_V),
    ] {
        let (mut cpu, mut bus) = arm9_at(cp15_op(0xE, true, 15, 13, 0, 1));
        cpu.cpsr |= FLAG_N | FLAG_Z | FLAG_C | FLAG_V;
        cpu.cp15.as_mut().expect("an ARM9 has CP15").trace_pid = value;
        cpu.step(&mut bus);
        assert_eq!(
            cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V),
            expected,
            "{value:#010x}: top nibble into NZCV"
        );
        assert_eq!(
            cpu.r[15], 0x1004,
            "R15 advances, it is not loaded with the value"
        );
    }
}

#[test]
fn cp15_conditional_instructions_are_honoured() {
    // ARM ARM, *The condition field*: almost all ARM instructions, coprocessor instructions
    // included, are conditional; cond=false acts as a NOP. `MCR EQ` must not store when Z is
    // clear, and `MRC NE` must not read when Z is set.
    let mut bus = Ram::new();
    bus.write32(0x1000, cp15_op(0x0, false, 0, 9, 0, 0)); // MCR EQ p15,0,r0,c9,c0,0
    bus.write32(0x1004, cp15_op(0x1, true, 1, 9, 0, 0)); // MRC NE p15,0,r1,c9,c0,0
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0xCAFE_F00D;
    cpu.cpsr &= !FLAG_Z;
    assert_eq!(cpu.step(&mut bus), 1, "cond=false is a one-cycle NOP");
    assert_eq!(
        cpu.cp15.as_ref().expect("an ARM9 has CP15").dcache_lockdown,
        0,
        "the MCR did not execute with Z clear"
    );
    cpu.r[1] = 0xDEAD_BEEF;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[1], 0, "the MRC executed with NE true");
    cpu.cpsr |= FLAG_Z;
    cpu.r[15] = 0x1000;
    cpu.step(&mut bus);
    assert_eq!(
        cpu.cp15.as_ref().expect("an ARM9 has CP15").dcache_lockdown,
        0xCAFE_F00D,
        "the MCR executed with EQ true"
    );
    cpu.r[15] = 0x1004;
    cpu.r[1] = 0xDEAD_BEEF;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[1], 0xDEAD_BEEF, "the MRC did not execute with Z set");
}

#[test]
fn cp15_stored_registers_round_trip_per_gbatek() {
    // GBATEK, *ARM CP15 Register List*: the protection-unit words (C2, C3, C5, C6), the cache
    // lockdown registers (C9,C0,0/1) and the trace process ID (C13,C0,1) are R/W on the ARM946E-S.
    // The C2 cachability and C5 permission registers are separate for code and data; the C6 region
    // registers are unified (mirror checked below).
    let cases: [(u32, u32, u32, u32); 13] = [
        (2, 0, 0, 0x0000_0001),
        (2, 0, 1, 0x0000_0002),
        (3, 0, 0, 0x0000_0003),
        (5, 0, 0, 0x1111_1111),
        (5, 0, 1, 0x2222_2222),
        (5, 0, 2, 0x3333_3333),
        (5, 0, 3, 0x4444_4444),
        (6, 0, 0, 0x5555_5555),
        (6, 1, 0, 0x6666_6666),
        (6, 7, 0, 0x7777_7777),
        (9, 0, 0, 0xAAAA_0000),
        (9, 0, 1, 0xBBBB_0000),
        (13, 0, 1, 0x1234_5678),
    ];
    let mut bus = Ram::new();
    let mut at = 0x1000u32;
    for &(crn, crm, op2, _) in &cases {
        bus.write32(at, cp15_op(0xE, false, 0, crn, crm, op2));
        at += 4;
    }
    for &(crn, crm, op2, _) in &cases {
        bus.write32(at, cp15_op(0xE, true, 1, crn, crm, op2));
        at += 4;
    }
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    // Pass one writes every register before any is read, so registers that share one word
    // (C2,C0,0/1 or the four C5 words) cannot pass by reading the last value written.
    for &(_, _, _, value) in &cases {
        cpu.r[0] = value;
        cpu.step(&mut bus); // MCR
    }
    // Pass two reads each register back.
    for &(crn, crm, op2, value) in &cases {
        cpu.r[1] = 0;
        cpu.step(&mut bus); // MRC
        assert_eq!(
            cpu.r[1], value,
            "C{crn},C{crm},{op2} reads back what was written"
        );
    }

    // On the NDS the region registers are unified: C6,Cm,1 is a read/write mirror of C6,Cm,0
    // (GBATEK, *ARM CP15 Protection Unit (PU)*: "On the NDS, the Region registers are unified
    // (C6,C0..C7,1 are read/write-able mirrors of C6,C0..C7,0). Nethertheless, the Cachabilty and
    // Permission registers are NOT unified (separate registers exists for code and data
    // settings)").
    let cp15 = cpu.cp15.as_mut().expect("an ARM9 has CP15");
    cp15.write(0, 6, 3, 0, 0x1357_9BDF);
    assert_eq!(
        cp15.read(0, 6, 3, 1),
        0x1357_9BDF,
        "C6,C3,1 mirrors C6,C3,0"
    );
    cp15.write(0, 6, 3, 1, 0x2468_ACE0);
    assert_eq!(
        cp15.read(0, 6, 3, 0),
        0x2468_ACE0,
        "the mirror writes through to C6,C3,0"
    );
    assert_eq!(cp15.read(0, 6, 0, 0), 0x5555_5555, "region 0 is untouched");

    // The C13,C1,1 mirror reads and writes the same trace PID; C13,C0,0 is fixed zero on the NDS
    // (GBATEK, ARM CP15 Misc: "The NDS doesn't have a FCSE (the FCSE register is read-only,
    // always zero)").
    assert_eq!(cpu.cp15.as_ref().unwrap().trace_pid, 0x1234_5678);
    let mut bus = Ram::new();
    bus.write32(0x1000, cp15_op(0xE, false, 0, 13, 1, 1)); // MCR p15,0,r0,c13,c1,1
    bus.write32(0x1004, cp15_op(0xE, true, 1, 13, 0, 1)); // MRC p15,0,r1,c13,c0,1
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0x8765_4321;
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.r[1], 0x8765_4321, "C13,C1,1 mirrors C13,C0,1");
    let mut bus = Ram::new();
    bus.write32(0x1000, cp15_op(0xE, false, 0, 13, 0, 0)); // MCR p15,0,r0,c13,c0,0
    bus.write32(0x1004, cp15_op(0xE, true, 1, 13, 0, 0)); // MRC p15,0,r1,c13,c0,0
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0xFFFF_FFFF;
    cpu.cp15.as_mut().unwrap().trace_pid = 0x8765_4321;
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(
        cpu.r[1], 0,
        "the FCSE register is read-only zero on the NDS"
    );
    assert_eq!(
        cpu.cp15.as_ref().unwrap().trace_pid,
        0x8765_4321,
        "writing C13,C0,0 did not touch the trace PID"
    );
}

#[test]
fn cp15_tcm_and_control_registers_read_zero_at_reset() {
    // GBATEK, *ARM CP15 Register List*: the TCM region registers `C9,C1,0/1` reset to zero, and
    // the control register resets to 00050078h on the ARM946E-S.
    let (mut cpu, mut bus) = arm9_at(cp15_op(0xE, true, 0, 9, 1, 0));
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0, "DTCM region register reads zero at reset");
    let (mut cpu, mut bus) = arm9_at(cp15_op(0xE, true, 0, 9, 1, 1));
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0, "ITCM region register reads zero at reset");
    let (mut cpu, mut bus) = arm9_at(cp15_op(0xE, true, 0, 1, 0, 0));
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0x0005_0078, "control register reset value");
}

#[test]
fn cp15_mcr2_and_mrc2_run_unconditionally() {
    // ARM ARM, *Unconditional instruction extension space* (Table A3-7): in ARMv5 and above
    // `opcode[31:28] == 0b1111` is the unconditional space, with `MCR2 1110xxx0` and
    // `MRC2 1110xxx1`. *MCR2*/*MRC2*: "Causes the condition field of the instruction to be set
    // to 0b1111 ... The resulting instructions can only be executed unconditionally."
    let mut bus = Ram::new();
    bus.write32(0x1000, cp15_op(0xF, false, 0, 9, 0, 0)); // MCR2 p15,0,r0,c9,c0,0
    bus.write32(0x1004, cp15_op(0xF, true, 1, 9, 0, 0)); // MRC2 p15,0,r1,c9,c0,0
    // MRC2 Rd=R15 still uses the MRC result form: the top nibble goes to NZCV (ARM ARM,
    // *MRC2*: "If R15 is specified for <Rd>, the condition code flags are updated instead of a
    // general-purpose register").
    bus.write32(0x1008, cp15_op(0xF, true, 15, 13, 0, 1)); // MRC2 p15,0,r15,c13,c0,1
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0xCAFE_F00D;
    cpu.cpsr |= FLAG_N | FLAG_Z | FLAG_C | FLAG_V;
    cpu.step(&mut bus);
    assert_eq!(
        cpu.cp15.as_ref().expect("an ARM9 has CP15").dcache_lockdown,
        0xCAFE_F00D,
        "MCR2 wrote CP15 with every flag set"
    );
    assert_eq!(
        cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V),
        FLAG_N | FLAG_Z | FLAG_C | FLAG_V,
        "MCR2 did not touch the condition flags"
    );
    cpu.r[1] = 0;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[1], 0xCAFE_F00D, "MRC2 read CP15 back");
    assert_eq!(
        cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V),
        FLAG_N | FLAG_Z | FLAG_C | FLAG_V,
        "MRC2 to a general register did not touch the condition flags"
    );
    cpu.cp15.as_mut().expect("an ARM9 has CP15").trace_pid = 0xA000_0000;
    cpu.cpsr &= !(FLAG_N | FLAG_Z | FLAG_C | FLAG_V);
    cpu.step(&mut bus);
    assert_eq!(
        cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V),
        FLAG_N | FLAG_C,
        "MRC2 to R15 takes the MRC flag form"
    );
    assert_eq!(cpu.r[15], 0x100C, "R15 advances, it is not loaded");
}

#[test]
fn unconditional_coprocessor_space_stays_undefined_otherwise() {
    // ARM ARM, Table A3-7 also lists CDP2, LDC2, STC2, MCRR2 and MRRC2 in the cond=1111
    // space; this core has only CP15 MCR2/MRC2, so the rest (and cp != 15) trap Undefined.
    for (name, op) in [
        (
            "cp=14 MRC2",
            cp15_op(0xF, true, 1, 0, 0, 0) & !(0xF << 8) | (14 << 8),
        ),
        (
            "CDP2 (bit 4 clear)",
            cp15_op(0xF, false, 0, 0, 0, 0) & !0x10,
        ),
        ("LDC2/STC2 space", 0xFC00_0F10),
    ] {
        let (mut cpu, mut bus) = arm9_at(op);
        cpu.step(&mut bus);
        assert_eq!(cpu.mode(), MODE_UND, "{name}: Undefined mode");
        assert_eq!(cpu.r[15], VECTOR_UND, "{name}: the Undefined vector");
        assert_eq!(cpu.r[14], 0x1004, "{name}: the next instruction");
    }
    // ARMv5 only: an ARM7TDMI has no unconditional coprocessor space.
    let mut bus = Ram::new();
    bus.write32(0x1000, cp15_op(0xF, true, 1, 9, 0, 0));
    let mut cpu = Cpu::new();
    cpu.r[15] = 0x1000;
    cpu.step(&mut bus);
    assert_eq!(
        cpu.mode(),
        MODE_UND,
        "cond=1111 coprocessor space is v5 only"
    );
    assert_eq!(cpu.r[15], VECTOR_UND);
}

#[test]
fn user_mode_msr_can_clear_the_q_flag() {
    // `MSR CPSR_f, r0`; in User mode the flags byte includes the sticky Q bit on ARMv5TE.
    let (mut cpu, mut bus) = arm9_at(0xE128_F000);
    cpu.write_cpsr_fields(MODE_USR, 0x1F);
    cpu.cpsr |= FLAG_Q | FLAG_Z;
    cpu.r[0] = 0;
    cpu.step(&mut bus);
    assert_eq!(
        cpu.mode(),
        MODE_USR,
        "the mode field is not writable from User mode"
    );
    assert_eq!(cpu.cpsr & FLAG_Q, 0, "Q is cleared through the flags byte");
    assert_eq!(cpu.cpsr & FLAG_Z, 0, "Z too");
}

#[test]
fn an_stm_with_the_user_bank_bit_stores_the_user_stack_pointer() {
    // `STMDB sp, {sp, lr}^` in IRQ mode: the whole register list names the user bank, base register
    // included (GBATEK `LDM/STM`: "If S=1 and R15 is not in the list, the User bank registers are
    // transferred"). An exception handler uses this to park the interrupted SP and LR.
    let mut bus = Ram::new();
    bus.write32(0x1000, 0xE94D_6000);
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.write_cpsr_fields(MODE_IRQ | 0x80 | 0x40, 0x1F | 0x80 | 0x40);
    cpu.bank_sp_lr[Cpu::bank_of(MODE_SYS)] = [0x1800, 0x1234];
    cpu.r[13] = 0x2000;
    cpu.step(&mut bus);
    assert_eq!(
        bus.read32(0x1FF8),
        0x1800,
        "the user SP is stored, not the IRQ mode's own SP"
    );
    assert_eq!(bus.read32(0x1FFC), 0x1234, "and the user LR");
    assert_eq!(cpu.r[13], 0x2000, "W=0: the IRQ SP is not written back");
}

#[test]
fn armv5te_halfword_multiplies_use_the_four_halfword_combinations() {
    // SMULxy Rd, Rm, Rs: bits 27-20 = 0001 0110, bits 7-4 = 1 y x 0 (GBATEK, Multiply and
    // Multiply-Accumulate). Rm = 0xFFFF_0007 and Rs = 0x0003_0009: bottom halves 7 and 9, top
    // halves -1 and 3.
    for (name, op, expected) in [
        ("SMULBB", 0xE165_0388, 7i32 * 9),
        ("SMULBT", 0xE165_03C8, 7 * 3),
        ("SMULTB", 0xE165_03A8, -9), // the top half of Rm is 0xFFFF, i.e. -1
        ("SMULTT", 0xE165_03E8, -3),
    ] {
        let (mut cpu, mut bus) = arm9_at(op);
        cpu.r[8] = 0xFFFF_0007;
        cpu.r[3] = 0x0003_0009;
        cpu.r[5] = 0xDEAD_BEEF;
        cpu.step(&mut bus);
        assert_eq!(cpu.r[5], expected as u32, "{name}: r5");
    }
}

#[test]
fn armv5te_smla_accumulates_and_sets_q_only_on_overflow() {
    // `SMLABB r1, r3, r4, r5` (0xE101_5483): bits 27-20 = 0001 0000.
    let (mut cpu, mut bus) = arm9_at(0xE101_5483);
    cpu.r[3] = 0x0002_0003;
    cpu.r[4] = 0x0004_0005;
    cpu.r[5] = 0x100;
    cpu.cpsr |= FLAG_Z;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[1], 0x100 + 15);
    assert_eq!(
        cpu.cpsr & (0xF000_0000 | FLAG_Q),
        FLAG_Z,
        "NZCV and Q untouched when the add fits"
    );

    // 0x4000 * 0x4000 + 0x7000_0000 overflows 32 bits: the sum wraps and Q is set.
    let (mut cpu, mut bus) = arm9_at(0xE101_5483);
    cpu.r[3] = 0x4000;
    cpu.r[4] = 0x4000;
    cpu.r[5] = 0x7000_0000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[1], 0x8000_0000, "the wrapped sum is stored");
    assert_ne!(cpu.cpsr & FLAG_Q, 0, "Q is set by the overflowing add");
}

#[test]
fn armv5te_smlaw_and_smulw_take_the_high_half_of_the_48_bit_product() {
    // SMULWy/SMLAWy: bits 27-20 = 0001 0010; bit 5 selects SMULWy (1) from SMLAWy (0).
    // `SMULWB r0, r2, r1` (0xE120_01A2): (0x10000 * 0x4000) >> 16 = 0x4000.
    let (mut cpu, mut bus) = arm9_at(0xE120_01A2);
    cpu.r[2] = 0x0001_0000;
    cpu.r[1] = 0x0000_4000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0x4000);

    // `SMULWT r0, r2, r1` (0xE120_01E2): the top half 0x8000 is -32768, and the shift sign-extends.
    let (mut cpu, mut bus) = arm9_at(0xE120_01E2);
    cpu.r[2] = 0x0001_0000;
    cpu.r[1] = 0x8000_4000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], (-0x8000i32) as u32);

    // `SMLAWb r0, r2, r1, r4` (0xE120_4182): 0x4000 + 0x100 = 0x4100.
    let (mut cpu, mut bus) = arm9_at(0xE120_4182);
    cpu.r[2] = 0x0001_0000;
    cpu.r[1] = 0x0000_4000;
    cpu.r[4] = 0x100;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0x4100);

    // (0x7FFF * 0x7FFF) >> 16 = 0x3FFF, and 0x7FFF_F000 + 0x3FFF overflows: wrap plus Q.
    let (mut cpu, mut bus) = arm9_at(0xE120_4182);
    cpu.r[2] = 0x7FFF;
    cpu.r[1] = 0x7FFF;
    cpu.r[4] = 0x7FFF_F000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 0x8000_2FFF);
    assert_ne!(cpu.cpsr & FLAG_Q, 0);
}

#[test]
fn armv5te_smlalxy_accumulates_a_signed_halfword_product_into_a_register_pair() {
    // `SMLALBB r5, r6, r3, r4` (0xE146_5483): bits 27-20 = 0001 0100; RdLo = r5, RdHi = r6.
    for (lo, hi, r3, r4, want_lo, want_hi) in [
        (
            1u32,
            0u32,
            0x0000_FFFEu32,
            3u32,
            0xFFFF_FFFBu32,
            0xFFFF_FFFFu32,
        ),
        (0xFFFF_FFF0, 1, 0x0000_FFFE, 3, 0xFFFF_FFEA, 1),
    ] {
        let (mut cpu, mut bus) = arm9_at(0xE146_5483);
        cpu.r[5] = lo;
        cpu.r[6] = hi;
        cpu.r[3] = r3; // -2 as a halfword
        cpu.r[4] = r4;
        cpu.step(&mut bus);
        assert_eq!(cpu.r[5], want_lo, "RdLo");
        assert_eq!(cpu.r[6], want_hi, "RdHi");
        assert_eq!(cpu.cpsr & FLAG_Q, 0, "64-bit accumulation never sets Q");
    }
}

#[test]
fn armv4t_does_not_decode_the_armv5te_halfword_multiplies() {
    // 0xE165_0388 is SMULBB on the ARM9. The ARM7TDMI has no such instruction, so the v4T path
    // must stay byte-identical for the GBA: no product is written to r5.
    let mut bus = Ram::new();
    bus.write32(0x1000, 0xE165_0388);
    let mut cpu = Cpu::new();
    cpu.r[15] = 0x1000;
    cpu.r[5] = 0xDEAD_BEEF;
    cpu.r[8] = 7;
    cpu.r[3] = 9;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[5], 0xDEAD_BEEF, "no DSP multiply on ARMv4T");
}
