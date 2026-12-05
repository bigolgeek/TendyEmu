//! N64 memory map, RDRAM sizing & 9th bit, MI/RI/PI registers, and PI DMA tests (`#163`).
//!
//! Every test constructs synthetic cartridges and MIPS III programs in code; no external ROM files
//! are read.

use tendy_n64::cpu::cop0::{CAUSE_IP2, STATUS_IE, STATUS_IM_MASK, reg as c0};
use tendy_n64::mi::MI_VERSION_VALUE;
use tendy_n64::pi::{DomainTiming, PI_LEN_IDLE, Pi};
use tendy_n64::rdram::{EXPANSION_RDRAM_BYTES, RDRAM_DEVICE_TYPE_2MB};
use tendy_n64::{
    BASE_RDRAM_BYTES, Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt, N64Bus, Rdram,
};

const KSEG1_BASE: u64 = 0xFFFF_FFFF_A000_0000;

const fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}
const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}
const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}
const fn cop0_mtc0(rt: u32, rd: u32) -> u32 {
    (0x10 << 26) | (0x04 << 21) | (rt << 16) | (rd << 11)
}
const fn cop0_op(funct: u32) -> u32 {
    (0x10 << 26) | (0x10 << 21) | funct
}
const NOP: u32 = 0;
const ERET: u32 = cop0_op(0x18);

fn build_synthetic_cart(
    pi_rls_pgs: u8,
    pi_pwd: u8,
    pi_lat: u8,
    entry_point: u32,
    total_len: usize,
) -> Vec<u8> {
    let mut rom = vec![0u8; total_len];
    rom[0x00] = 0x80;
    rom[0x01] = pi_rls_pgs;
    rom[0x02] = pi_pwd;
    rom[0x03] = pi_lat;
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&entry_point.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"PI DMA TEST CART    ");
    rom[0x3B] = b'N';
    rom[0x3C..0x3E].copy_from_slice(b"PI");
    rom[0x3E] = b'E';
    rom[0x3F] = 0x00;
    rom
}

#[test]
fn cart_rom_reads_through_pi_dma() {
    // Standard DOM1 header timing: RLS=3, PGS=7 (512B), PWD=0x12 (18), LAT=0x40 (64).
    const ENTRY_POINT: u32 = 0x8000_0400;
    const PAYLOAD_CART_OFF: usize = 0x2000;
    const PAYLOAD_LEN: usize = 512;
    const DEST_RDRAM: u32 = 0x0001_0000;

    let mut rom = build_synthetic_cart(0x37, 0x12, 0x40, ENTRY_POINT, 0x4000);
    for i in 0..PAYLOAD_LEN {
        rom[PAYLOAD_CART_OFF + i] = ((i * 37 + 11) & 0xFF) as u8;
    }
    // Also place a recognizable word at cart offset 0x1800 for direct CPU read verification.
    rom[0x1800..0x1804].copy_from_slice(&0xCAFE_BABEu32.to_be_bytes());

    let cart = Cartridge::new(rom).expect("synthetic cart loads");
    let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
    machine.boot_hle();

    // Verify PIF / HLE boot configured PI BSD DOM1 from header $01..$03.
    assert_eq!(machine.bus.read_u32(0x0460_0014), 0x40);
    assert_eq!(machine.bus.read_u32(0x0460_0018), 0x12);
    assert_eq!(machine.bus.read_u32(0x0460_001C), 0x07);
    assert_eq!(machine.bus.read_u32(0x0460_0020), 0x03);
    assert_eq!(machine.bus.read_u32(0x0460_0008), PI_LEN_IDLE);
    assert_eq!(machine.bus.read_u32(0x0460_000C), PI_LEN_IDLE);

    // Install an interrupt handler at 0x8000_0180 that marks $s0 = 0x55AA and clears PI IRQ.
    let irq_handler = [
        u_type(0x0F, 0, 8, 0xA460),  // LUI t0, 0xA460 (PI base)
        i_type(0x09, 0, 9, 2),       // ADDIU t1, r0, 2 (clear PI interrupt)
        i_type(0x2B, 8, 9, 0x0010),  // SW t1, 0x10(t0) -> PI_STATUS
        u_type(0x0D, 0, 16, 0x55AA), // ORI s0, r0, 0x55AA
        ERET,
        NOP,
    ];
    machine.bus.write_words(0x0000_0180, &irq_handler);

    // Main program at ENTRY_POINT:
    // 1. Direct CPU read from cart ROM (0xB000_1800) into $s1
    // 2. Enable MI_MASK PI bit (write 0x0200 to 0xA430_000C) and COP0 IE + IM2 (0x0401)
    // 3. Program PI_DRAM_ADDR, PI_CART_ADDR, PI_WR_LEN (511 -> 512 bytes)
    // 4. Spin polling PI_STATUS & 1 until DMA finishes, then loop forever
    let main_prog = [
        // Direct CPU read of cart domain:
        u_type(0x0F, 0, 8, 0xB000),  // 0: LUI t0, 0xB000
        i_type(0x23, 8, 17, 0x1800), // 1: LW s1, 0x1800(t0)
        // Enable MI_MASK PI (bit 9 = set PI mask):
        u_type(0x0F, 0, 8, 0xA430), // 2: LUI t0, 0xA430
        u_type(0x0D, 0, 9, 0x0200), // 3: ORI t1, r0, 0x0200
        i_type(0x2B, 8, 9, 0x000C), // 4: SW t1, 0x000C(t0) -> MI_MASK
        // Enable COP0 Status: IE (bit 0) | IM2 (bit 10) = 0x0401:
        u_type(0x0D, 0, 9, 0x0401),      // 5: ORI t1, r0, 0x0401
        cop0_mtc0(9, c0::STATUS as u32), // 6: MTC0 t1, Status
        // Program PI DMA (Cart 0x1000_2000 -> RDRAM 0x0001_0000, 512 bytes):
        u_type(0x0F, 0, 8, 0xA460),                   // 7: LUI t0, 0xA460
        u_type(0x0F, 0, 9, 0x0001),                   // 8: LUI t1, 0x0001 (DEST_RDRAM)
        i_type(0x2B, 8, 9, 0x0000),                   // 9: SW t1, 0x00(t0) -> PI_DRAM_ADDR
        u_type(0x0F, 0, 9, 0x1000),                   // 10: LUI t1, 0x1000
        u_type(0x0D, 9, 9, 0x2000),                   // 11: ORI t1, t1, 0x2000
        i_type(0x2B, 8, 9, 0x0004),                   // 12: SW t1, 0x04(t0) -> PI_CART_ADDR
        i_type(0x09, 0, 9, (PAYLOAD_LEN - 1) as i16), // 13: ADDIU t1, r0, 511
        i_type(0x2B, 8, 9, 0x000C),                   // 14: SW t1, 0x0C(t0) -> PI_WR_LEN
        // Poll loop: wait for DMA_BUSY (bit 0 of PI_STATUS) to clear:
        i_type(0x23, 8, 9, 0x0010), // 15: LW t1, 0x10(t0)
        u_type(0x0C, 9, 9, 0x0001), // 16: ANDI t1, t1, 1
        i_type(0x05, 9, 0, -3),     // 17: BNE t1, r0, poll (-3 from delay slot = 15)
        NOP,                        // 18: delay slot
        // Done loop:
        i_type(0x04, 0, 0, -1), // 19: BEQ r0, r0, -1
        NOP,                    // 20: delay slot
    ];
    machine
        .bus
        .write_words(ENTRY_POINT & 0x1FFF_FFFF, &main_prog);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);

    // Step through instruction 14 (writing PI_WR_LEN) and verify direct CPU cart read + DMA start.
    machine.run_steps(15);
    assert_eq!(machine.cpu.gpr[17], 0xFFFF_FFFF_CAFE_BABEu64);
    assert!(
        machine.bus.pi.dma_busy,
        "PI_STATUS DMA_BUSY must be set immediately"
    );
    assert_ne!(
        machine.bus.read_u32(0x0460_0010) & 1,
        0,
        "PI_STATUS bit 0 must read 1 while DMA is busy"
    );
    // Destination must not yet hold the DMA bytes before the cycle budget elapses.
    assert_eq!(machine.bus.rdram.read_u32(DEST_RDRAM), 0);

    let dma_start_cycle = machine.cycles();
    let expected_dma_cycles = DomainTiming {
        lat: 0x40,
        pwd: 0x12,
        pgs: 0x07,
        rls: 0x03,
    }
    .dma_cpu_cycles(0x1000_2000, PAYLOAD_LEN as u32);
    assert_eq!(expected_dma_cycles, 8929);

    // Advance until halfway through the DMA: still busy, IRQ not raised yet.
    machine.run_cycles(expected_dma_cycles / 2);
    assert!(machine.bus.pi.dma_busy);
    assert_eq!(machine.cpu.gpr[16], 0);

    // Run past completion + interrupt servicing.
    machine.run_cycles(expected_dma_cycles + 64);
    assert!(!machine.bus.pi.dma_busy);
    assert_eq!(
        machine.cpu.gpr[16], 0x55AA,
        "PI DMA completion must raise MI PI interrupt and trigger CPU IP2 handler"
    );
    // Interrupt handler cleared PI interrupt bit in PI_STATUS and MI_INTERRUPT.
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Pi as u8), 0);
    assert_eq!(machine.bus.read_u32(0x0460_0010) & 0x08, 0);
    assert!(machine.cycles() - dma_start_cycle >= expected_dma_cycles);

    // Verify all 512 bytes transferred accurately from cart ROM to RDRAM.
    for i in 0..PAYLOAD_LEN {
        let expected = ((i * 37 + 11) & 0xFF) as u8;
        assert_eq!(
            machine.bus.rdram.read_u8(DEST_RDRAM + i as u32),
            expected,
            "byte mismatch at offset {i}"
        );
    }

    // Verify PI BSD DOM1 timing registers measurably govern DMA cycle cost:
    // Faster timing (LAT=2, PWD=2, PGS=7, RLS=0) must take fewer cycles than default DOM1.
    machine.bus.write_u32(0x0460_0014, 0x02);
    machine.bus.write_u32(0x0460_0018, 0x02);
    machine.bus.write_u32(0x0460_0020, 0x00);
    machine.bus.write_u32(0x0460_0000, 0x0002_0000);
    machine.bus.write_u32(0x0460_0004, 0x1000_2000);
    machine.bus.write_u32(0x0460_000C, (PAYLOAD_LEN - 1) as u32);
    let fast_cycles = machine.bus.pi.dma_cycles_remaining;
    assert!(fast_cycles < expected_dma_cycles);
    machine.bus.tick(fast_cycles);
    assert!(!machine.bus.pi.dma_busy);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Pi as u8), 0);
    assert_eq!(
        machine.bus.rdram.read_u32(0x0002_0000),
        machine.bus.rdram.read_u32(DEST_RDRAM)
    );

    // Verify RDRAM -> Cart DMA (PI_RD_LEN) also charges cycles and raises PI interrupt.
    machine.bus.write_u32(0x0460_0010, 0x02); // clear PI IRQ
    machine.bus.write_u32(0x0460_0000, DEST_RDRAM);
    machine.bus.write_u32(0x0460_0004, 0x0800_0000); // DOM2 address
    machine.bus.write_u32(0x0460_0008, 63); // 64 bytes RDRAM -> Cart
    let dom2_cycles = machine.bus.pi.dma_cycles_remaining;
    assert!(dom2_cycles > 0);
    assert!(machine.bus.pi.dma_busy);
    machine.bus.tick(dom2_cycles);
    assert!(!machine.bus.pi.dma_busy);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Pi as u8), 0);
}

/// Runs a MIPS III program in SP DMEM (from cold reset, `RI_SELECT == 0`) that drives the RI and
/// RDRAM registers (`0x0470_0000..`, `0x03F0_0000..=0x03FF_FFFF`) the way IPL3 does to enumerate
/// RDRAM chips and probe total installed memory size.
fn run_ipl3_rdram_probe(rdram_bytes: usize) -> u32 {
    let mut machine = Machine::blank(rdram_bytes);

    // MIPS probe program placed in SP DMEM (0xA400_0040):
    // 1. Initialize RI registers (RI_MODE, RI_CONFIG, RI_CURRENT_LOAD, RI_SELECT, RI_REFRESH)
    // 2. Broadcast RDRAM_DEVICE_ID = 0x8000_0000 to 0xA3F8_0004
    // 3. Loop: read RDRAM_CONFIG at 0xA3F0_8000; if != RDRAM_DEVICE_TYPE_2MB (0xB519_0010), stop;
    //    assign ID = (chip_idx * 2) << 26 to 0xA3F0_8004, add 2 MiB to $s0, repeat
    // 4. Verify memory write/readback probe every 1 MiB up to 8 MiB into $s1
    let full_prog = [
        u_type(0x0F, 0, 8, 0xA470),   // 0: LUI t0, 0xA470
        i_type(0x23, 8, 18, 0x000C),  // 1: LW s2, 0x0C(t0) (cold RI_SELECT)
        i_type(0x09, 0, 10, 0x000E),  // 2: ADDIU t2, r0, 0x0E
        i_type(0x2B, 8, 10, 0x0000),  // 3: SW t2, 0x00(t0) -> RI_MODE
        i_type(0x09, 0, 10, 0x0040),  // 4: ADDIU t2, r0, 0x40
        i_type(0x2B, 8, 10, 0x0004),  // 5: SW t2, 0x04(t0) -> RI_CONFIG
        i_type(0x2B, 8, 0, 0x0008),   // 6: SW r0, 0x08(t0) -> RI_CURRENT_LOAD
        i_type(0x09, 0, 10, 0x0014),  // 7: ADDIU t2, r0, 0x14
        i_type(0x2B, 8, 10, 0x000C),  // 8: SW t2, 0x0C(t0) -> RI_SELECT
        u_type(0x0F, 0, 10, 0x0006),  // 9: LUI t2, 0x0006
        u_type(0x0D, 10, 10, 0x3634), // 10: ORI t2, t2, 0x3634
        i_type(0x2B, 8, 10, 0x0010),  // 11: SW t2, 0x10(t0) -> RI_REFRESH
        u_type(0x0F, 0, 11, 0xA3F8),  // 12: LUI t3, 0xA3F8
        u_type(0x0F, 0, 10, 0x8000),  // 13: LUI t2, 0x8000
        i_type(0x2B, 11, 10, 0x0004), // 14: SW t2, 0x04(t3) -> broadcast DeviceId=0x8000_0000
        u_type(0x0F, 0, 12, 0xA3F0),  // 15: LUI t4, 0xA3F0
        u_type(0x0D, 12, 12, 0x8000), // 16: ORI t4, t4, 0x8000
        u_type(0x0F, 0, 13, 0xB519),  // 17: LUI t5, 0xB519
        u_type(0x0D, 13, 13, 0x0010), // 18: ORI t5, t5, 0x0010
        r_type(0, 0, 16, 0, 0x25),    // 19: OR s0, r0, r0 (register-probe bytes)
        r_type(0, 0, 14, 0, 0x25),    // 20: OR t6, r0, r0
        u_type(0x0F, 0, 15, 0x0800),  // 21: LUI t7, 0x0800
        u_type(0x0F, 0, 24, 0x0020),  // 22: LUI t8, 0x0020 (2 MiB)
        // 23: chip_loop:
        i_type(0x23, 12, 25, 0x0000), // 23: LW t9, 0x00(t4)
        i_type(0x05, 25, 13, 5),      // 24: BNE t9, t5, 30
        NOP,                          // 25: delay slot
        i_type(0x2B, 12, 14, 0x0004), // 26: SW t6, 0x04(t4)
        r_type(14, 15, 14, 0, 0x21),  // 27: ADDU t6, t6, t7
        i_type(0x04, 0, 0, -6),       // 28: BEQ r0, r0, 23
        r_type(16, 24, 16, 0, 0x21),  // 29: ADDU s0, s0, t8
        // 30: probe memory write/readback from 0xA000_0000 up to 0xA080_0000 in 1 MiB steps:
        u_type(0x0F, 0, 8, 0xA000),   // 30: LUI t0, 0xA000
        u_type(0x0F, 0, 9, 0xA080),   // 31: LUI t1, 0xA080
        u_type(0x0F, 0, 10, 0x0010),  // 32: LUI t2, 0x0010 (1 MiB step)
        u_type(0x0F, 0, 11, 0x1234),  // 33: LUI t3, 0x1234
        u_type(0x0D, 11, 11, 0x5678), // 34: ORI t3, t3, 0x5678 (sentinel)
        r_type(0, 0, 17, 0, 0x25),    // 35: OR s1, r0, r0 (memory-probe bytes)
        // 36: mem_loop:
        i_type(0x2B, 8, 11, 0),      // 36: SW t3, 0(t0)
        i_type(0x23, 8, 12, 0),      // 37: LW t4, 0(t0)
        i_type(0x05, 12, 11, 4),     // 38: BNE t4, t3, 43 (done)
        NOP,                         // 39: delay slot
        r_type(17, 10, 17, 0, 0x21), // 40: ADDU s1, s1, t2
        r_type(8, 10, 8, 0, 0x21),   // 41: ADDU t0, t0, t2
        i_type(0x05, 8, 9, -7),      // 42: BNE t0, t1, 36
        NOP,                         // 43: delay slot (also target of BNE done)
        // 44: halt loop:
        i_type(0x04, 0, 0, -1), // 44: BEQ r0, r0, -1
        NOP,                    // 45: NOP
    ];

    machine.bus.write_words(0x0400_0040, &full_prog);
    machine.cpu.set_pc(KSEG1_BASE | 0x0400_0040);
    machine.run_steps(200);

    // Cold reset RI_SELECT must have read as 0 before IPL3 initialized RI.
    assert_eq!(machine.cpu.gpr[18], 0);
    // Register probe ($s0) and memory read/write probe ($s1) must agree!
    assert_eq!(machine.cpu.gpr[16], machine.cpu.gpr[17]);
    // Unicast RDRAM_CONFIG read for chip 0 and chip 1 must work after ID assignment.
    assert_eq!(machine.bus.read_u32(0x03F0_0000), RDRAM_DEVICE_TYPE_2MB);
    assert_eq!(machine.bus.read_u32(0x03F0_0800), RDRAM_DEVICE_TYPE_2MB);

    machine.cpu.gpr[16] as u32
}

#[test]
fn rdram_probe_finds_4_mib() {
    let found = run_ipl3_rdram_probe(BASE_RDRAM_BYTES);
    assert_eq!(found, BASE_RDRAM_BYTES as u32);

    // Reads past 4 MiB in RDRAM space must return 0 (documented unpopulated RDRAM value).
    let mut bus = N64Bus::new(BASE_RDRAM_BYTES);
    bus.write_u32(0x003F_FFFC, 0x1122_3344);
    bus.write_u32(0x0040_0000, 0xDEAD_BEEF);
    assert_eq!(bus.read_u32(0x003F_FFFC), 0x1122_3344);
    assert_eq!(bus.read_u32(0x0040_0000), 0);
    assert_eq!(bus.read_u32(0x007F_FFFC), 0);
    assert_eq!(bus.read_u32(0x03EF_FFFC), 0);
    assert_eq!(bus.read_u32(0x03F0_1000), 0);
}

#[test]
fn rdram_probe_finds_8_mib() {
    let found = run_ipl3_rdram_probe(EXPANSION_RDRAM_BYTES);
    assert_eq!(found, EXPANSION_RDRAM_BYTES as u32);

    // 4 MiB .. 8 MiB chips are populated and read back intact; >8 MiB returns 0.
    let mut bus = N64Bus::new(EXPANSION_RDRAM_BYTES);
    bus.write_u32(0x0040_0000, 0x1234_5678);
    bus.write_u32(0x007F_FFFC, 0x9ABC_DEF0);
    bus.write_u32(0x0080_0000, 0xBAD0_0000);
    assert_eq!(bus.read_u32(0x0040_0000), 0x1234_5678);
    assert_eq!(bus.read_u32(0x007F_FFFC), 0x9ABC_DEF0);
    assert_eq!(bus.read_u32(0x0080_0000), 0);
    assert_eq!(bus.read_u32(0x03F0_1000), RDRAM_DEVICE_TYPE_2MB);
    assert_eq!(bus.read_u32(0x03F0_1800), RDRAM_DEVICE_TYPE_2MB);
}

#[test]
fn ninth_bit_is_stored() {
    for size in [BASE_RDRAM_BYTES, EXPANSION_RDRAM_BYTES] {
        let mut rdram = Rdram::new(size);
        let top_pair = (size as u32) - 2;

        // Set 8-bit values and independent 9th bits across byte pairs.
        rdram.write_u16(0x0000_1000, 0xABCD);
        rdram.set_hidden_pair(0x0000_1000, 0b10);
        assert_eq!(rdram.read_u16(0x0000_1000), 0xABCD);
        assert!(!rdram.hidden_bit(0x0000_1000));
        assert!(rdram.hidden_bit(0x0000_1001));
        assert_eq!(rdram.hidden_pair(0x0000_1000), 0b10);

        // Highest byte pair inside installed RDRAM also stores its 9th bits.
        rdram.write_u16(top_pair, 0x1234);
        rdram.set_hidden_pair(top_pair, 0b11);
        assert_eq!(rdram.read_u16(top_pair), 0x1234);
        assert_eq!(rdram.hidden_pair(top_pair), 0b11);

        // Neighboring bytes remain unaffected when setting/clearing one byte's 9th bit.
        rdram.set_hidden_bit(0x0000_1002, true);
        assert_eq!(rdram.hidden_pair(0x0000_1000), 0b10);
        assert_eq!(rdram.hidden_pair(0x0000_1002), 0b01);

        // CPU write clears the 9th bit of the written byte(s) to 0 without affecting neighbors.
        rdram.write_u8(0x0000_1001, 0xEF);
        assert_eq!(rdram.read_u16(0x0000_1000), 0xABEF);
        assert_eq!(rdram.hidden_pair(0x0000_1000), 0b00);
        assert!(rdram.hidden_bit(0x0000_1002));

        // Past installed RDRAM size: hidden bits read false and writes are ignored.
        rdram.set_hidden_bit(size as u32, true);
        assert!(!rdram.hidden_bit(size as u32));
    }
}

#[test]
fn mi_mask_and_interrupt_drive_cpu_ip2() {
    let mut machine = Machine::blank(BASE_RDRAM_BYTES);

    // MI_VERSION returns documented RCP v2.0 value; writes to MI_VERSION/MI_INTERRUPT are ignored.
    assert_eq!(machine.bus.read_u32(0x0430_0004), MI_VERSION_VALUE);
    machine.bus.write_u32(0x0430_0004, 0xFFFF_FFFF);
    assert_eq!(machine.bus.read_u32(0x0430_0004), MI_VERSION_VALUE);

    // Raise VI + DP interrupts while mask is 0 -> IP2 is not asserted.
    machine.bus.mi.raise(MiInterrupt::Vi);
    machine.bus.mi.raise(MiInterrupt::Dp);
    assert_eq!(
        machine.bus.read_u32(0x0430_0008),
        u32::from(MiInterrupt::Vi as u8 | MiInterrupt::Dp as u8)
    );
    assert!(!machine.bus.irq_pending());

    // Set VI mask (bit 7) and DP mask (bit 11) via MI_MASK.
    machine.bus.write_u32(0x0430_000C, (1 << 7) | (1 << 11));
    assert_eq!(
        machine.bus.read_u32(0x0430_000C),
        u32::from(MiInterrupt::Vi as u8 | MiInterrupt::Dp as u8)
    );
    assert!(machine.bus.irq_pending());

    // Clear VI mask (bit 6): DP still keeps irq_pending true.
    machine.bus.write_u32(0x0430_000C, 1 << 6);
    assert!(machine.bus.irq_pending());

    // Clear DP interrupt via MI_MODE bit 11 (0x0800): irq_pending clears.
    machine.bus.write_u32(0x0430_0000, 1 << 11);
    assert_eq!(
        machine.bus.read_u32(0x0430_0008),
        u32::from(MiInterrupt::Vi as u8)
    );
    assert!(!machine.bus.irq_pending());

    // Re-enable VI mask and verify CPU COP0 Cause.IP2 fires when IE + IM2 are enabled.
    machine.bus.write_u32(0x0430_000C, 1 << 7);
    machine.bus.write_words(0x0000_1000, &[NOP, NOP]);
    machine.bus.write_words(0x0000_0180, &[ERET, NOP]);
    machine.cpu.cop0.status = STATUS_IE | (STATUS_IM_MASK & (1 << 10));
    machine.cpu.set_pc(0xFFFF_FFFF_8000_1000);
    machine.step();

    assert_ne!(
        machine
            .cpu
            .cop0
            .read_reg(c0::CAUSE, machine.bus.irq_pending()) as u32
            & CAUSE_IP2,
        0
    );
    assert_eq!(machine.cpu.pc, 0xFFFF_FFFF_8000_0180);
}

#[test]
fn unmapped_reads_and_writes_never_panic() {
    let mut bus = N64Bus::new(BASE_RDRAM_BYTES);
    bus.load_rom(&[0x80, 0x37, 0x12, 0x40]);

    fn wait_pi_io(bus: &mut N64Bus) {
        if bus.pi.io_busy {
            bus.tick(bus.pi.io_cycles_remaining);
        }
    }

    // Stubbed peripherals (PIF ROM, Cart Domain 2) return 0 and ignore writes cleanly
    // after any PI IO cycle completes (VI is implemented in `#164`; AI and SP regs in `#165`;
    // DP regs in `#166`; SI in `#167`).
    for addr in [
        0x0490_0000u32, // unused RCP IO
        0x0800_0000,    // Cart Domain 2 (save)
        0x1FC0_0000,    // PIF Boot ROM
    ] {
        bus.write_u32(addr, 0xDEAD_BEEF);
        wait_pi_io(&mut bus);
        assert_eq!(bus.read_u32(addr), 0, "stub {addr:#010x} must return 0");
    }

    // PIF RAM (0x1FC0_07C0..=0x1FC0_07FF) stores writes for boot/joybus.
    bus.write_u32(0x1FC0_07E4, 0x0000_3F00);
    assert_eq!(bus.read_u32(0x1FC0_07E4), 0x0000_3F00);

    // Unmapped PI/external addresses return the documented AD16 open-bus word and never panic.
    let unmapped_addrs = [
        0x0500_0124u32, // Cart Domain 2 Addr 1 (64DD regs)
        0x0600_1234,    // Cart Domain 1 Addr 1 (64DD IPL)
        0x1000_0100,    // Past end of 4-byte test ROM
        0x1FC0_0800,    // PIF reserved
        0x1FD0_ABCD,    // Cart Domain 1 Addr 3
        0x8000_0000,    // High unmapped physical
        0xFFFF_FFFC,    // Top of 32-bit physical space
        0xFFFF_FFFF,    // Unaligned top byte
    ];
    for &addr in &unmapped_addrs {
        bus.write_u8(addr, 0xAA);
        wait_pi_io(&mut bus);
        bus.write_u16(addr, 0xBBCC);
        wait_pi_io(&mut bus);
        bus.write_u32(addr, 0x1122_3344);
        wait_pi_io(&mut bus);
        bus.write_u64(addr, 0x5566_7788_99AA_BBCC);
        wait_pi_io(&mut bus);

        let _ = bus.read_u8(addr);
        let _ = bus.read_u16(addr);
        let _ = bus.read_u64(addr);
        if (addr & 3) == 0 {
            assert_eq!(
                bus.read_u32(addr),
                Pi::open_bus_u32(addr),
                "open-bus mismatch at {addr:#010x}"
            );
        }
    }
}

#[test]
fn rdram_mode_inversion_and_manual_current_control_calibration() {
    let mut bus = N64Bus::new(EXPANSION_RDRAM_BYTES);

    // Unicast chip 0 mode write with DE=1 (bit 25), CE=0 (bit 31), CCValue bits [23:22,15:14,7:6] = 0x3F.
    // On RDRAM hardware, X2 (bit 30) and CCValue (0x00C0_C0C0) read back bit-inverted (n64brew, "RDRAM").
    let mode_cc3f = 0x0200_0000u32 | 0x00C0_C0C0;
    bus.write_u32(0x03F0_000C, mode_cc3f);
    assert_eq!(bus.read_u32(0x03F0_000C), mode_cc3f ^ 0x40C0_C0C0);

    // Populate RDRAM words while auto current control (CE=1) or CC=0 is active.
    bus.write_u32(0x0000_0004, 0xA5A5_5A5A);

    // Broadcast manual CC sweep: high CCValue (>= 0x30, weak output drive) collapses reads to 0;
    // low CCValue (< 0x30) returns stored bits cleanly.
    bus.write_u32(0x03F8_000C, 0x0200_0000 | 0x00C0_C0C0); // CC = 0x3F
    assert_eq!(bus.read_u32(0x0000_0004), 0);
    assert_eq!(bus.read_u8(0x0000_0004), 0);

    bus.write_u32(0x03F8_000C, 0x0200_0000 | 0x00C0_40C0); // CC = 0x2F (< 0x30)
    assert_eq!(bus.read_u32(0x0000_0004), 0xA5A5_5A5A);

    // Switching back to CE=1 (auto current control) reads stored bits regardless of manual CC bits.
    bus.write_u32(0x03F8_000C, 0x8200_0000 | 0x00C0_C0C0);
    assert_eq!(bus.read_u32(0x0000_0004), 0xA5A5_5A5A);
}

#[test]
fn pi_io_busy_latches_write_word_and_rejects_colliding_writes() {
    // Build a synthetic cartridge containing a known pattern ("N64 ") at 0x1000_0000.
    let mut rom = vec![0u8; 0x1000];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x08..0x0C].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    rom[0x100..0x104].copy_from_slice(&0x4E36_3420u32.to_be_bytes());
    let cart = tendy_n64::Cartridge::new(rom).expect("synthetic cart");
    let mut machine = Machine::new(cart);
    machine.bus.write_u32(0x0460_0014, 0x40); // DOM1 LAT so IO_BUSY stays high > 60 cycles

    // MIPS program in SP DMEM executing back-to-back direct PI stores & loads:
    //   $t0 = 0xB000_0100 (cart ROM offset 0x100 = 0x4E36_3420)
    //   SW 1, 0x0C($t0)        -> latches 1, asserts IO_BUSY
    //   SW 0x5555, 0x08($t0)   -> collides while IO_BUSY -> sets ERROR, ignored
    //   LW $s0, 0x00($t0)      -> reads io_latch (1) instead of ROM 0x4E36_3420
    //   BEQ $r0, $r0, -1
    let prog = [
        i_type(0x0F, 0, 8, 0xB000u16 as i16), // LUI t0, 0xB000
        i_type(0x0D, 8, 8, 0x0100),           // ORI t0, t0, 0x0100
        i_type(0x0D, 0, 9, 1),                // ORI t1, r0, 1
        i_type(0x0D, 0, 10, 0x5555),          // ORI t2, r0, 0x5555
        i_type(0x2B, 8, 9, 0x0C),             // SW t1, 0x0C(t0)
        i_type(0x2B, 8, 10, 0x08),            // SW t2, 0x08(t0)
        i_type(0x23, 8, 16, 0x00),            // LW s0, 0x00(t0)
        i_type(0x04, 0, 0, -1),               // BEQ r0, r0, -1
        NOP,
    ];
    machine.bus.write_words(0x0400_0040, &prog);
    machine.cpu.set_pc(KSEG1_BASE | 0x0400_0040);
    machine.run_steps(8);

    assert!(machine.bus.pi.io_busy);
    assert!(machine.bus.pi.error);
    assert_eq!(machine.bus.pi.io_latch, 1);
    assert_eq!(machine.cpu.gpr[16] as u32, 1);

    // Clear PI_STATUS.ERROR and tick past io_cycles_remaining; normal ROM reads resume.
    machine.bus.write_u32(0x0460_0010, 1);
    assert!(!machine.bus.pi.io_busy);
    assert!(!machine.bus.pi.error);
    assert_eq!(machine.bus.read_u32(0x1000_0100), 0x4E36_3420);
}

#[test]
fn pi_rls_charges_per_halfword_and_dmem_fetch_charges_sysad_latency() {
    // n64brew "Peripheral Interface": RLS + 1 is held high between each 16-bit halfword.
    let base = DomainTiming {
        lat: 0x40,
        pwd: 0x12,
        pgs: 0x07,
        rls: 0x00,
    };
    let slower_rls = DomainTiming { rls: 0x03, ..base };
    assert_eq!(
        slower_rls.dma_cpu_cycles(0x1000_0000, 512) - base.dma_cpu_cycles(0x1000_0000, 512),
        256 * 3 * 3 / 2
    );

    // n64brew "Memory map" / "SysAD Interface": uncached SP DMEM execution takes ~5 cycles/step,
    // and boot setup leaves no phantom bus stall cycles before CPU execution begins. The only
    // boot cost is the documented IPL2 read of IPL3 over the PI bus.
    let mut rom = build_synthetic_cart(0x37, 0x12, 0x40, 0x8000_0400, 0x1000);
    let nop_loop = [i_type(0x04, 0, 0, -1), NOP];
    for (i, &w) in nop_loop.iter().enumerate() {
        let off = 0x40 + i * 4;
        rom[off..off + 4].copy_from_slice(&w.to_be_bytes());
    }
    let cart = Cartridge::new(rom).expect("synthetic cart");
    let boot_cycles = tendy_n64::boot::ipl2_read_cpu_cycles(&cart);
    assert_ne!(boot_cycles, 0);
    let mut machine = Machine::new(cart);
    assert_eq!(machine.cycles(), boot_cycles);
    machine.run_steps(4);
    assert_eq!(machine.cycles(), boot_cycles + 20);
    assert_eq!(machine.cpu.cop0.count, ((boot_cycles + 20) / 2) as u32);
}
