//! The shared ARM core on its own: ARMv4T stays ARMv4T, the ARMv5TE additions work on the ARM9,
//! CP15 answers, and both TCMs are real memory. The GBA's own ROM tests still prove the v4T path.
//!
//! Every program here is hand-assembled from GBATEK's encodings; no firmware or ROM is involved.

use tendy_arm::cpu::{MODE_UND, VECTOR_UND};
use tendy_arm::{Bus, Cpu};

/// 64 KiB of flat RAM, enough for code and data in every test below.
struct Ram {
    bytes: Vec<u8>,
}

impl Ram {
    fn new() -> Ram {
        Ram {
            bytes: vec![0; 0x1_0000],
        }
    }

    fn write32(&mut self, addr: u32, value: u32) {
        let at = addr as usize;
        self.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
}

impl Bus for Ram {
    fn read8(&mut self, addr: u32) -> u8 {
        self.bytes[(addr as usize) & 0xFFFF]
    }

    fn read16(&mut self, addr: u32) -> u16 {
        let at = (addr as usize) & 0xFFFF;
        u16::from_le_bytes([self.bytes[at], self.bytes[(at + 1) & 0xFFFF]])
    }

    fn read32(&mut self, addr: u32) -> u32 {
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

    fn fetch16(&mut self, addr: u32) -> u16 {
        self.read16(addr)
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        self.read32(addr)
    }

    fn irq_pending(&self) -> bool {
        false
    }

    fn irq_requested(&self) -> bool {
        false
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
    // `BLX <immediate>`: a v5 instruction in the `cond=1111` space, which is reserved on a v4T
    // core and takes the Undefined trap.
    let mut bus = Ram::new();
    bus.write32(0x1000, 0xFA00_0002);
    let mut cpu = Cpu::new();
    cpu.r[15] = 0x1000;
    cpu.step(&mut bus);
    assert_eq!(cpu.mode(), MODE_UND, "the trap enters Undefined mode");
    assert_eq!(cpu.r[15], VECTOR_UND, "PC is the Undefined vector");
    assert_eq!(cpu.r[14], 0x1004, "nothing executed");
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
fn blx_immediate_switches_to_thumb() {
    // `BLX $+10`: cond 1111, 27-25 = 101, H = 0, imm24 = 2 → target = PC+8+8, and T = 1.
    let (mut cpu, mut bus) = arm9_at(0xFA00_0002);
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x1010, "PC+8+nn*4, halfword aligned");
    assert_eq!(cpu.r[14], 0x1004, "LR is the instruction after the BLX");
    assert_eq!(cpu.thumb(), true, "BLX always enters Thumb");
}

#[test]
fn thumb_blx_register_returns_to_arm() {
    // `blx r3` = 010001 11 1 011 000 → $4798.
    let mut bus = Ram::new();
    bus.write16(0x2000, 0x4798);
    let mut cpu = Cpu::arm946e();
    cpu.set_thumb(true);
    cpu.r[15] = 0x2000;
    cpu.r[3] = 0x3001;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[15], 0x3000, "the target's bit 0 is the state bit");
    assert_eq!(cpu.thumb(), false, "BLX reg enters ARM state");
    assert_eq!(cpu.r[14], 0x2003, "LR = R15+1, with the Thumb bit");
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
    // A store through the core lands in the TCM array, not in the bus behind it.
    cpu.store32(&mut bus, 0x0100_0010, 0xDEAD_BEEF);
    assert_eq!(cpu.load32(&mut bus, 0x0100_0010), 0xDEAD_BEEF);
    assert_eq!(bus.read32(0x0100_0010), 0, "the bus never saw the store");
}

#[test]
fn the_instruction_tcm_is_fetched_through() {
    // ITCM at $01000000, 32 KiB (n=6), control bit 18.
    let mut bus = Ram::new();
    bus.write32(0x1000, 0xEE09_0F31); // MCR p15,0,r0,c9,c1,1 — the ITCM's base and size
    bus.write32(0x1004, 0xEE01_0F10);
    let mut cpu = Cpu::arm946e();
    cpu.r[15] = 0x1000;
    cpu.r[0] = 0x0100_000C;
    cpu.step(&mut bus);
    cpu.r[0] = 0x0005_0078 | (1 << 18);
    cpu.step(&mut bus);
    {
        let cp15 = cpu.cp15.as_ref().expect("an ARM9 has CP15");
        assert_eq!(cp15.itcm_size, 32 * 1024, "32 KiB, n=6");
        assert!(cp15.itcm_enabled(), "control bit 18 enables the ITCM");
    }
    // `mov r0, #7` at the TCM base: the core fetches it from the TCM, not from flat RAM.
    cpu.store32(&mut bus, 0x0100_0000, 0xE3A0_0007);
    cpu.store32(&mut bus, 0x0100_0004, 0xEAFF_FFFE); // `b .`
    assert_eq!(
        bus.read32(0x0100_0000),
        0,
        "the code went into the TCM, not the bus"
    );
    cpu.r[15] = 0x0100_0000;
    cpu.step(&mut bus);
    assert_eq!(cpu.r[0], 7, "the instruction came out of the ITCM");
    assert_eq!(cpu.r[15], 0x0100_0004);
}
