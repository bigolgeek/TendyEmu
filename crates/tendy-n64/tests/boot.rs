//! Synthetic IPL3 and CIC 6101/6102 boot tests (`02-nintendo-64.md` §§3, 8.2).
//!
//! All cartridge images are assembled in memory from code literals; no external ROM files are read.

use tendy_n64::boot::{
    IPL3_BLOCK_BYTES, IPL3_COPY_BYTES, IPL3_ENTRY_VADDR, TV_TYPE_NTSC, TV_TYPE_PAL, boot_hle_ipl3,
    boot_to_ipl3,
};
use tendy_n64::cart::MIN_CART_BYTES;
use tendy_n64::cic::checksum_6101_6102;
use tendy_n64::{BASE_RDRAM_BYTES, Bus, Cartridge, Cic, Cpu, DEFAULT_RDRAM_BYTES, FlatBus};

const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}
const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}
const fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

fn build_synthetic_header(entry_point: u32, country: u8, total_len: usize) -> Vec<u8> {
    let mut rom = vec![0u8; total_len];
    rom[0x00..0x04].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&entry_point.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"SYNTHETIC BOOT TEST ");
    rom[0x3B] = b'N';
    rom[0x3C..0x3E].copy_from_slice(b"SB");
    rom[0x3E] = country;
    rom[0x3F] = 0x00;
    rom
}

#[test]
fn ipl3_reaches_the_header_entry_point() {
    // Spec 02 §8.2: 4 KiB synthetic cartridge with header, IPL3 stub, and NOP loop from literals.
    const ENTRY_POINT: u32 = 0x8000_0400;
    let mut rom = build_synthetic_header(ENTRY_POINT, b'E', MIN_CART_BYTES);

    // Tiny IPL3 stub placed at cartridge $0040.. (PIF loads this to SP DMEM 0xA400_0040):
    // 1. Read header entry_point from SP DMEM $0008 (0xA400_0008) into r8 (t0)
    // 2. Write a 2-instruction NOP loop (BEQ r0, r0, -1 ; NOP) into RDRAM at entry_point
    // 3. Preserve CIC seed ($s6) in r9 (t1) and jump (JR t0) to header.entry_point!
    let ipl3_stub = [
        u_type(0x0F, 0, 1, 0xA400), // LUI r1, 0xA400 (SP DMEM KSEG1 base)
        i_type(0x23, 1, 8, 0x0008), // LW t0, 0x0008(r1) -> header.entry_point
        // Write `BEQ r0, r0, -1` (0x1000_FFFF) and `NOP` (0x0000_0000) to (t0)
        u_type(0x0F, 0, 2, 0x1000), // LUI r2, 0x1000
        u_type(0x0D, 2, 2, 0xFFFF), // ORI r2, r2, 0xFFFF
        i_type(0x2B, 8, 2, 0),      // SW r2, 0(t0)
        i_type(0x2B, 8, 0, 4),      // SW r0, 4(t0)
        // Copy CIC seed ($s6 = r22) to $t1 (r9) and jump to entry_point ($t0 = r8)
        r_type(22, 0, 9, 0, 0x25), // OR t1, s6, r0
        r_type(8, 0, 0, 0, 0x08),  // JR t0
        0u32,                      // NOP delay slot
    ];

    for (i, &word) in ipl3_stub.iter().enumerate() {
        let off = 0x40 + i * 4;
        rom[off..off + 4].copy_from_slice(&word.to_be_bytes());
    }

    let cart = Cartridge::new(rom).expect("4 KiB synthetic cart loads");
    let cic = Cic::detect(&cart.rom);
    assert!(cic.is_v1_supported());
    assert_eq!(cic.seed(), 0x3F);

    let mut bus = FlatBus::new();
    bus.load_rom(&cart.rom);
    let mut cpu = Cpu::new(0);
    boot_to_ipl3(&mut cpu, &mut bus, &cart, cic);

    assert_eq!(cpu.pc, IPL3_ENTRY_VADDR);
    assert_eq!(cpu.gpr[22], 0x3F); // CIC 6101/6102 seed in $s6
    assert_eq!(cpu.gpr[20], u64::from(TV_TYPE_NTSC)); // TV type in $s4

    // Run until the CPU jumps to the header entry point.
    let expected_entry_pc = ENTRY_POINT as i32 as i64 as u64;
    for _ in 0..32 {
        cpu.step(&mut bus);
        if cpu.pc == expected_entry_pc {
            break;
        }
    }
    assert_eq!(cpu.pc, expected_entry_pc);
    assert_eq!(cpu.gpr[9], 0x3F);

    // Execute several iterations of the NOP loop at the header entry point in RDRAM.
    cpu.run_steps(&mut bus, 10);
    assert!(
        cpu.pc == expected_entry_pc || cpu.pc == expected_entry_pc + 4,
        "PC stayed in entry-point NOP loop: {:#018x}",
        cpu.pc
    );
}

#[test]
fn boot_hle_ipl3_copies_1mib_and_sets_post_ipl3_state() {
    const ENTRY_POINT: u32 = 0x8000_0400;
    // Build a cartridge larger than 4 KiB + 1 MiB so we prove exact 1 MiB copy boundary.
    let total_len = 0x1000 + IPL3_COPY_BYTES + 16;
    let mut rom = build_synthetic_header(ENTRY_POINT, b'P', total_len);

    // Place an instruction sequence at cartridge $1000 (copied to 0x8000_0400):
    // ORI r1, r0, 0x4242 ; BEQ r0, r0, -1 ; NOP
    let game_code = [u_type(0x0D, 0, 1, 0x4242), i_type(0x04, 0, 0, -1), 0u32];
    for (i, &word) in game_code.iter().enumerate() {
        let off = 0x1000 + i * 4;
        rom[off..off + 4].copy_from_slice(&word.to_be_bytes());
    }
    // Sentinel at the last word inside the 1 MiB copy window and the first word past 1 MiB.
    let inside_off = 0x1000 + IPL3_COPY_BYTES - 4;
    let outside_off = 0x1000 + IPL3_COPY_BYTES;
    rom[inside_off..inside_off + 4].copy_from_slice(&0xCAFE_BABEu32.to_be_bytes());
    rom[outside_off..outside_off + 4].copy_from_slice(&0xDEAD_BEEFu32.to_be_bytes());

    let cart = Cartridge::new(rom).expect("large synthetic cart loads");
    let cic = Cic::Cic6101;
    let mut bus = FlatBus::with_rdram_size(BASE_RDRAM_BYTES);
    bus.load_rom(&cart.rom);
    let mut cpu = Cpu::new(0);
    boot_hle_ipl3(&mut cpu, &mut bus, &cart, cic, BASE_RDRAM_BYTES as u32);

    assert_eq!(cpu.pc, ENTRY_POINT as i32 as i64 as u64);
    assert_eq!(cpu.gpr[20], u64::from(TV_TYPE_PAL));
    assert_eq!(cpu.gpr[22], 0x3F);
    assert_eq!(cpu.gpr[29], 0xFFFF_FFFF_A400_1FF0);
    assert_eq!(cpu.gpr[31], 0xFFFF_FFFF_A400_1550);

    // Libultra low-RDRAM boot globals.
    assert_eq!(bus.read_u32(0x0300), TV_TYPE_PAL);
    assert_eq!(bus.read_u32(0x0310), 0x3F);
    assert_eq!(bus.read_u32(0x0318), BASE_RDRAM_BYTES as u32);

    // Exact 1 MiB copy verified.
    let p_entry = ENTRY_POINT & 0x1FFF_FFFF;
    assert_eq!(
        bus.read_u32(p_entry + (IPL3_COPY_BYTES as u32) - 4),
        0xCAFE_BABE
    );
    assert_eq!(bus.read_u32(p_entry + (IPL3_COPY_BYTES as u32)), 0);

    // Execute game code at entry point.
    cpu.run_steps(&mut bus, 4);
    assert_eq!(cpu.gpr[1], 0x4242);
}

#[test]
fn cic_checksum_and_execution_are_deterministic() {
    let mut rom = build_synthetic_header(0x8000_0400, b'E', 0x2000);
    rom[0x1000..0x1008].copy_from_slice(&[0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0]);

    let (crc1_a, crc2_a) = checksum_6101_6102(&rom, Cic::Cic6102.seed());
    let (crc1_b, crc2_b) = checksum_6101_6102(&rom, Cic::Cic6101.seed());
    assert_eq!((crc1_a, crc2_a), (crc1_b, crc2_b));
    assert_ne!(crc1_a, 0);
    assert_ne!(crc2_a, 0);

    let cart = Cartridge::new(rom).expect("valid cart");
    let run_once = || {
        let mut bus = FlatBus::new();
        let mut cpu = Cpu::new(0);
        boot_hle_ipl3(
            &mut cpu,
            &mut bus,
            &cart,
            Cic::Cic6102,
            DEFAULT_RDRAM_BYTES as u32,
        );
        cpu.run_cycles(&mut bus, 100);
        (
            cpu.gpr,
            cpu.pc,
            cpu.cycles,
            cpu.instructions,
            cpu.cop0.count,
        )
    };
    assert_eq!(run_once(), run_once());
}

#[test]
fn ipl2_read_of_ipl3_is_charged_at_header_domain1_timings() {
    // n64brew "Initial Program Load" § IPL2: after programming PI Domain 1 from the ROM header,
    // IPL2 reads IPL3 (cartridge `$0040..$1000`) into SP DMEM one 32-bit word at a time, because
    // PI DMA cannot target DMEM. n64brew "Peripheral Interface": LAT is the cycles-1 address
    // phase, PWD the cycles-1 strobe width and RLS the cycles-1 gap between each 16-bit half.
    // This synthetic header is `$80371240`: LAT 64, PWD 18, PGS 7, RLS 3, so one 32-bit direct
    // read costs (64+1) + 2*((18+1) + (3+1)) = 111 RCP cycles = 166 CPU cycles.
    let rom = build_synthetic_header(0x8000_0400, b'E', MIN_CART_BYTES);
    let cart = Cartridge::new(rom).expect("synthetic cart");
    assert_eq!(
        (
            cart.header.pi_lat,
            cart.header.pi_pwd,
            cart.header.pi_pgs,
            cart.header.pi_rls
        ),
        (0x40, 0x12, 0x07, 0x03)
    );

    let mut bus = FlatBus::new();
    let mut cpu = Cpu::new(0);
    boot_to_ipl3(&mut cpu, &mut bus, &cart, Cic::Cic6102);

    let reads = ((IPL3_BLOCK_BYTES - 0x40) / 4) as u64;
    assert_eq!(cpu.cycles, 166 * reads);
    assert_eq!(cpu.cop0.count, (166 * reads / 2) as u32);
}
