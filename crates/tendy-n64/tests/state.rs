//! Save-state integration tests and rewind measurements for `tendy-n64` (`#169`,
//! `01-foundation.md` §4, `02-nintendo-64.md` §§6, 8.2, 10 row S9).
//!
//! Every test builds synthetic cartridges and MIPS III programs in code; no external ROM files
//! are read.

use std::time::Instant;

use tendy_core::state::{HEADER_LEN, MAGIC, MAX_STATE_BYTES, VERSION, unwrap, wrap};
use tendy_core::{Buttons, StateRefusal, Stick, SystemKind, crc32};
use tendy_n64::ai::DEFAULT_SAMPLE_RATE_HZ;
use tendy_n64::cart::{MIN_CART_BYTES, SaveType};
use tendy_n64::controller::{CONTROLLER_PAK_BYTES, PakKind, encode_pak_address};
use tendy_n64::cpu::cop0::{CAUSE_IP7, reg as c0};
use tendy_n64::cpu::cop1::{FCR31_C, FCR31_FS, FCR31_RM_RN, FCR31_RM_RP};
use tendy_n64::pif::{PIF_CMD_JOYBUS, PIF_CMD_OFFSET, PIF_RAM_START};
use tendy_n64::rdp::blender::CYCLE_FILL;
use tendy_n64::rdram::{BASE_RDRAM_BYTES, EXPANSION_RDRAM_BYTES};
use tendy_n64::save::flashram::{
    FLASH_BYTES, FLASH_PAGE_BYTES, FLASH_SECTOR_BYTES, FlashMode, STATUS_ERASE_OK,
    STATUS_PROGRAM_OK, STATUS_WSM_READY,
};
use tendy_n64::state::{STATE_MAGIC, STATE_VERSION, StateError};
use tendy_n64::vi::NTSC_DEFAULT_V_SYNC;
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt};

const ENTRY_POINT: u32 = 0x8000_0400;
const FB_ADDR: u32 = 0x0010_0000;
const AUDIO_ADDR: u32 = 0x0020_0000;
const DL_ADDR: u32 = 0x0022_0000;

const fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}

const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}

const fn mfc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (rt << 16) | (fs << 11)
}

const fn mtc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x04 << 21) | (rt << 16) | (fs << 11)
}

const fn ctc1(rt: u32, fs: u32) -> u32 {
    (0x11 << 26) | (0x06 << 21) | (rt << 16) | (fs << 11)
}

const fn fp_s(ft: u32, fs: u32, fd: u32, funct: u32) -> u32 {
    (0x11 << 26) | (0x10 << 21) | (ft << 16) | (fs << 11) | (fd << 6) | funct
}

const NOP: u32 = 0;

fn build_synthetic_cart(tag: u8) -> Cartridge {
    let mut rom = vec![0u8; MIN_CART_BYTES];
    rom[0x00] = 0x80;
    rom[0x01] = 0x37;
    rom[0x02] = 0x12;
    rom[0x03] = 0x40;
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"N64 SAVE STATE TEST ");
    rom[0x3B] = b'N';
    rom[0x3C] = b'S';
    rom[0x3D] = tag;
    rom[0x3E] = b'E';
    Cartridge::new(rom).expect("synthetic cart loads")
}

fn configure_vi_16bpp(machine: &mut Machine, origin: u32) {
    machine.bus.write_u32(0x0440_0004, origin); // VI_ORIGIN
    machine.bus.write_u32(0x0440_0008, 320); // VI_WIDTH
    machine.bus.write_u32(0x0440_000C, 0x0200); // VI_V_INTR
    machine.bus.write_u32(0x0440_0014, 0x03E5_2239); // VI_BURST
    machine.bus.write_u32(0x0440_0018, NTSC_DEFAULT_V_SYNC); // VI_V_SYNC
    machine.bus.write_u32(0x0440_001C, 0x0000_0C15); // VI_H_SYNC
    machine.bus.write_u32(0x0440_0020, 0x0C15_0C15); // VI_H_SYNC_LEAP
    machine.bus.write_u32(0x0440_0024, (108 << 16) | 748); // VI_H_VIDEO
    machine.bus.write_u32(0x0440_0028, (37 << 16) | 517); // VI_V_VIDEO
    machine.bus.write_u32(0x0440_002C, (14 << 16) | 516); // VI_V_BURST
    machine.bus.write_u32(0x0440_0030, 0x0000_0200); // VI_X_SCALE
    machine.bus.write_u32(0x0440_0034, 0x0000_0400); // VI_Y_SCALE
    machine.bus.write_u32(0x0440_0000, 0x0000_0002); // VI_CTRL: 16-bpp
}

/// Builds a machine running an in-code MIPS III program that touches CPU, COP0, FPU (COP1),
/// RDRAM, VI, AI, and RDP FillRectangle every frame.
fn build_active_demo_machine(rdram_bytes: usize) -> Machine {
    let cart = build_synthetic_cart(b'T');
    let mut machine = Machine::with_rdram_size(cart, rdram_bytes);
    machine.boot_hle();

    configure_vi_16bpp(&mut machine, FB_ADDR);

    // Fill a 4096-byte (1024 stereo frames) waveform buffer in RDRAM for AI DMA.
    let stereo_frames = 1024usize;
    for i in 0..stereo_frames {
        let l: i16 = (((i as i32 * 313) % 16_000) - 8_000) as i16;
        let r: i16 = (((i as i32 * 521) % 12_000) - 6_000) as i16;
        let word = (u32::from(l as u16) << 16) | u32::from(r as u16);
        machine.bus.write_u32(AUDIO_ADDR + (i as u32) * 4, word);
    }

    // Configure AI at ~32 kHz (DACRATE = 1520 on NTSC) so integer resampling runs continuously.
    machine.bus.write_u32(0x0450_0010, 1520); // AI_DACRATE
    machine.bus.write_u32(0x0450_0014, 15); // AI_BITRATE
    machine.bus.write_u32(0x0450_0008, 1); // AI_CONTROL: DMA enable
    machine.bus.write_u32(0x0450_0000, AUDIO_ADDR);
    machine
        .bus
        .write_u32(0x0450_0004, (stereo_frames * 4) as u32);

    // Write a 6-word (48-byte) RDP display list at DL_ADDR:
    //   0: SetColorImage (RGBA, 16-bpp, width=320, FB_ADDR)
    //   1: SetScissor (0, 0) .. (320<<2, 240<<2)
    //   2: SetOtherModes (CYCLE_FILL)
    //   3: SetFillColor (patched every frame by MIPS CPU at DL_ADDR + 0x18..0x20)
    //   4: FillRectangle (patched every frame by MIPS CPU at DL_ADDR + 0x20..0x28)
    //   5: SyncFull
    let dl: [u64; 6] = [
        (0x3Fu64 << 56) | (2u64 << 51) | (319u64 << 32) | u64::from(FB_ADDR),
        (0x2Du64 << 56) | ((320u64 * 4) << 12) | (240u64 * 4),
        (0x2Fu64 << 56) | (u64::from(CYCLE_FILL) << 52),
        0x3700_0000_0000_0000,
        0x3600_0000_0000_0000,
        0x2900_0000_0000_0000,
    ];
    for (idx, &word) in dl.iter().enumerate() {
        machine.bus.write_u64(DL_ADDR + (idx as u32) * 8, word);
    }

    // Assemble a MIPS III loop at ENTRY_POINT:
    //   s0 ($16) = frame counter
    //   $f0 = 1.0f, $f2 = 1.5f (accumulates += 1.5f per frame via ADD.S)
    //   On each VI interrupt (MI_INTERRUPT bit 3):
    //     - clear VI interrupt (SW r0, 0xA440_0010)
    //     - increment s0, store s0 at 0x8000_1000
    //     - ADD.S $f0, $f0, $f2; CVT.W.S $f4, $f0; MFC1 t0, $f4; store t0 at 0x8000_1004
    //     - patch SetFillColor (word 1 of cmd 3) & FillRectangle (cmd 4) in DL_ADDR
    //     - start RDP DMA (DPC_START = DL_ADDR, DPC_END = DL_ADDR + 48)
    //     - if AI_STATUS not full, enqueue next 4 KiB audio DMA
    //
    // Registers:
    //   $8  (t0): scratch
    //   $9  (t1): scratch
    //   $10 (t2): 0xA430_0000 (MI base)
    //   $11 (t3): 0xA440_0000 (VI base)
    //   $12 (t4): 0xA410_0000 (DPC base)
    //   $13 (t5): 0xA450_0000 (AI base)
    //   $14 (t6): 0xA022_0000 (KSEG1 DL_ADDR)
    //   $15 (t7): 0x8000_1000 (KSEG0 scratch RAM)
    //   $16 (s0): frame counter
    //   $17 (s1): 0x0022_0000 (physical DL_ADDR)
    let mut p = vec![
        // Init constants
        i_type(0x09, 0, 16, 0),       // ADDIU s0, r0, 0
        u_type(0x0F, 0, 10, 0xA430),  // LUI t2, 0xA430 (MI)
        u_type(0x0F, 0, 11, 0xA440),  // LUI t3, 0xA440 (VI)
        u_type(0x0F, 0, 12, 0xA410),  // LUI t4, 0xA410 (DPC)
        u_type(0x0F, 0, 13, 0xA450),  // LUI t5, 0xA450 (AI)
        u_type(0x0F, 0, 14, 0xA022),  // LUI t6, 0xA022 (KSEG1 DL)
        u_type(0x0F, 0, 15, 0x8000),  // LUI t7, 0x8000
        u_type(0x0D, 15, 15, 0x1000), // ORI t7, t7, 0x1000
        u_type(0x0F, 0, 17, 0x0022),  // LUI s1, 0x0022 (phys DL_ADDR)
        // Init FPU: FCR31 = RN, $f0 = 1.0f (0x3F80_0000), $f2 = 1.5f (0x3FC0_0000)
        i_type(0x09, 0, 8, FCR31_RM_RN as i16), // ADDIU t0, r0, 0
        ctc1(8, 31),                            // CTC1 t0, FCR31
        u_type(0x0F, 0, 8, 0x3F80),             // LUI t0, 0x3F80
        mtc1(8, 0),                             // MTC1 t0, $f0
        u_type(0x0F, 0, 8, 0x3FC0),             // LUI t0, 0x3FC0
        mtc1(8, 2),                             // MTC1 t0, $f2
    ];

    // wait_vi:
    let wait_vi = p.len();
    p.push(i_type(0x23, 10, 8, 0x0008)); // LW t0, 8(t2) (MI_INTERRUPT)
    p.push(u_type(0x0C, 8, 8, 0x0008)); // ANDI t0, t0, 8 (VI bit)
    let beq_back = -((p.len() - wait_vi + 1) as i16);
    p.push(i_type(0x04, 8, 0, beq_back)); // BEQ t0, r0, wait_vi
    p.push(NOP);

    // Clear VI interrupt
    p.push(i_type(0x2B, 11, 0, 0x0010)); // SW r0, 0x10(t3) (VI_V_CURRENT)

    // Increment integer counter & store
    p.push(i_type(0x09, 16, 16, 1)); // ADDIU s0, s0, 1
    p.push(i_type(0x2B, 15, 16, 0)); // SW s0, 0(t7)

    // Step FPU: $f0 = $f0 + $f2, convert to int, store
    p.push(fp_s(2, 0, 0, 0x00)); // ADD.S $f0, $f0, $f2
    p.push(fp_s(0, 0, 4, 0x24)); // CVT.W.S $f4, $f0
    p.push(mfc1(8, 4)); // MFC1 t0, $f4
    p.push(i_type(0x2B, 15, 8, 4)); // SW t0, 4(t7)

    // Build 16-bpp fill color pair: ((s0 * 0x0421) ^ t0) & 0xFFFF | 1 (alpha=1)
    p.push(r_type(16, 0, 9, 6, 0x00)); // SLL t1, s0, 6
    p.push(r_type(9, 8, 9, 0, 0x26)); // XOR t1, t1, t0
    p.push(u_type(0x0D, 9, 9, 0x0001)); // ORI t1, t1, 1
    p.push(u_type(0x0C, 9, 9, 0xFFFF)); // ANDI t1, t1, 0xFFFF
    p.push(r_type(0, 9, 8, 16, 0x00)); // SLL t0, t1, 16
    p.push(r_type(8, 9, 9, 0, 0x25)); // OR t1, t0, t1
    // Patch SetFillColor low word (DL_ADDR + 0x1C)
    p.push(i_type(0x2B, 14, 9, 0x001C)); // SW t1, 0x1C(t6)

    // Patch FillRectangle high/low words (DL_ADDR + 0x20, 0x24):
    //   rect x0 = (s0 * 8) & 0xFF, y0 = 16, x1 = x0 + 64, y1 = 16 + 64 (in u10.2)
    p.push(u_type(0x0C, 16, 8, 0x000F)); // ANDI t0, s0, 15
    p.push(r_type(0, 8, 8, 5, 0x00)); // SLL t0, t0, 5 (x0_u10_2 = (s0&15)*32 = 8px steps)
    p.push(i_type(0x09, 8, 9, 0x0100)); // ADDIU t1, t0, 256 (x1_u10_2 = x0 + 64px)
    // w0 = 0x3600_0000 | (x1 << 12) | y1(320 = 80px*4)
    p.push(r_type(0, 9, 9, 12, 0x00)); // SLL t1, t1, 12
    p.push(u_type(0x0D, 9, 9, 320)); // ORI t1, t1, 320
    p.push(u_type(0x0F, 0, 1, 0x3600)); // LUI at, 0x3600
    p.push(r_type(1, 9, 9, 0, 0x25)); // OR t1, at, t1
    p.push(i_type(0x2B, 14, 9, 0x0020)); // SW t1, 0x20(t6)
    // w1 = (x0 << 12) | y0(64 = 16px*4)
    p.push(r_type(0, 8, 8, 12, 0x00)); // SLL t0, t0, 12
    p.push(u_type(0x0D, 8, 8, 64)); // ORI t0, t0, 64
    p.push(i_type(0x2B, 14, 8, 0x0024)); // SW t0, 0x24(t6)

    // Launch RDP DMA: DPC_START = DL_ADDR, DPC_END = DL_ADDR + 48
    p.push(i_type(0x2B, 12, 17, 0x0000)); // SW s1, 0(t4)
    p.push(i_type(0x09, 17, 8, 48)); // ADDIU t0, s1, 48
    p.push(i_type(0x2B, 12, 8, 0x0004)); // SW t0, 4(t4)

    // Check AI_STATUS (bit 31 = full, appears negative as i32)
    p.push(i_type(0x23, 13, 8, 0x000C)); // LW t0, 0x0C(t5)
    p.push(i_type(0x01, 8, 0, 5)); // BLTZ t0, skip_ai (+5 instrs)
    p.push(NOP);
    p.push(u_type(0x0F, 0, 8, 0x0020)); // LUI t0, 0x0020 (AUDIO_ADDR)
    p.push(i_type(0x2B, 13, 8, 0x0000)); // SW t0, 0(t5) (AI_DRAM_ADDR)
    p.push(i_type(0x09, 0, 8, 4096)); // ADDIU t0, r0, 4096
    p.push(i_type(0x2B, 13, 8, 0x0004)); // SW t0, 4(t5) (AI_LEN)

    // skip_ai: loop back to wait_vi
    let loop_back = -((p.len() - wait_vi + 1) as i16);
    p.push(i_type(0x04, 0, 0, loop_back)); // BEQ r0, r0, wait_vi
    p.push(NOP);

    machine.bus.write_words(ENTRY_POINT & 0x1FFF_FFFF, &p);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
    machine
}

#[test]
fn state_round_trips_8mb_rdram() {
    let cart = build_synthetic_cart(b'8');
    let mut machine = Machine::with_rdram_size(cart.clone(), EXPANSION_RDRAM_BYTES);

    // Populate non-default state across every hardware owner.
    machine.cpu.gpr[1] = 0x1122_3344_5566_7788;
    machine.cpu.gpr[29] = 0xFFFF_FFFF_801F_FFF0;
    machine.cpu.hi = 0xDEAD_BEEF_CAFE_BABE;
    machine.cpu.lo = 0x0123_4567_89AB_CDEF;
    machine.cpu.in_delay_slot = true;
    machine.cpu.ll_bit = true;
    machine.cpu.cop0.count = 0x0000_1234;
    machine.cpu.cop0.compare = 0x0000_5678;
    machine.cpu.cop0.tick_cycle(); // flips count_half to true
    machine.cpu.cop1.fpr[0] = 0x3FF0_0000_0000_0000;
    machine.cpu.cop1.fpr[31] = 0x4009_21FB_5444_2D18;
    machine.cpu.cop1.fcr31 = FCR31_FS | FCR31_C | FCR31_RM_RP;
    machine.cpu.tlb.entries[3].vpn2 = 0x0001_0000;
    machine.cpu.tlb.entries[3].pfn0 = 0x0002_0000;
    machine.cpu.tlb.entries[3].v0 = true;
    machine.cpu.tlb.entries[3].d0 = true;

    // 8 MiB RDRAM high-offset data + 9th hidden bits.
    machine.bus.rdram.write_u32(0x007F_FFFC, 0xA55A_5AA5);
    machine.bus.rdram.set_hidden_bit(0x0000_0005, true);
    machine.bus.rdram.set_hidden_bit(0x007F_FFF1, true);

    // RI / MI / PI / SI / VI / AI / PIF / RSP / RDP / Controller Pak / 64DD.
    machine.bus.ri.set_post_ipl3_defaults();
    machine.bus.mi.raise(MiInterrupt::Vi);
    machine.bus.mi.write_u32(0x0430_000C, 1 << 7); // unmask VI
    machine.bus.pi.dram_addr = 0x0010_0000;
    machine.bus.pi.cart_addr = 0x1000_1000;
    machine.bus.si.dram_addr = 0x0005_0000;
    configure_vi_16bpp(&mut machine, FB_ADDR);
    machine.bus.ai.set_sample_rate(48_000);
    machine.bus.write_u32(0x0450_0010, 1520);
    machine.bus.pif.ram[0] = 0xDE;
    machine.bus.pif.ram[63] = 0x01;
    machine.bus.rsp.dmem[0x123] = 0xAB;
    machine.bus.rsp.imem[0x456] = 0xCD;
    machine.bus.rsp.pc = 0x0140;
    machine.bus.rsp.saw_yield_request = true;
    machine.bus.rsp.lle.gpr[1] = 0x1234_5678;
    machine.bus.rsp.lle.gpr[31] = 0x0000_0ABC;
    machine.bus.rsp.lle.next_pc = 0x0148;
    machine.bus.rsp.lle.in_delay_slot = true;
    machine.bus.rsp.lle.vpr[3] = [1, 2, 3, 4, 5, 6, 7, 8];
    machine.bus.rsp.lle.vpr[29] = [0x8000, 0x7FFF, 0xFFFF, 0x1234, 0, 1, 2, 3];
    machine.bus.rsp.lle.acc_hi = [0xFFFF, 0, 1, 2, 3, 4, 5, 6];
    machine.bus.rsp.lle.acc_md = [
        0x8000, 0x1111, 0x2222, 0x3333, 0x4444, 0x5555, 0x6666, 0x7777,
    ];
    machine.bus.rsp.lle.acc_lo = [0xDEAD, 0xBEEF, 0xCAFE, 0xBABE, 1, 2, 3, 4];
    machine.bus.rsp.lle.vco = 0xA55A;
    machine.bus.rsp.lle.vcc = 0x5AA5;
    machine.bus.rsp.lle.vce = 0x3C;
    machine.bus.rsp.lle.div_in = 0x4321;
    machine.bus.rsp.lle.div_out = 0x8765_4321;
    machine.bus.rsp.lle.div_dp = true;
    machine.bus.rsp.lle.cycle_rem = 2;
    machine.bus.rdp.state.texture.tmem[0x777] = 0x99;
    machine.bus.rdp.state.fill_color = 0xF801_F801;
    machine.set_controller_pak(0, PakKind::ControllerPak);
    machine.set_controller_pak(1, PakKind::RumblePak);

    // Check section breakdown sums to encode_state().len(). The 64DD section is empty on a
    // cartridge machine and present all the same, like every section a layout version names.
    let sections = machine.state_sections();
    assert_eq!(sections.len(), 21);
    let raw_blob = machine.encode_state();
    let section_sum: usize = sections.iter().map(|s| s.bytes).sum();
    assert_eq!(section_sum, raw_blob.len());

    // Save through container v2.
    let container = machine.save_state();
    assert_eq!(container.len(), HEADER_LEN + raw_blob.len());
    assert_eq!(&container[..4], &MAGIC);
    assert_eq!(u16::from_le_bytes([container[4], container[5]]), VERSION);
    assert_eq!(&container[6..10], &SystemKind::N64.tag());
    assert_eq!(
        u32::from_le_bytes(container[10..14].try_into().unwrap()) as usize,
        raw_blob.len()
    );
    assert_eq!(
        u32::from_le_bytes(container[14..18].try_into().unwrap()),
        crc32(&raw_blob)
    );
    assert_eq!(unwrap(&container, SystemKind::N64), Ok(&raw_blob[..]));

    // Load into a fresh machine (even one initially created with 4 MiB RDRAM).
    let mut restored = Machine::with_rdram_size(cart, BASE_RDRAM_BYTES);
    restored
        .load_state(&container)
        .expect("8 MiB state loads into fresh machine");

    assert_eq!(restored.bus.rdram.len(), EXPANSION_RDRAM_BYTES);
    assert_eq!(restored.bus.rdram.read_u32(0x007F_FFFC), 0xA55A_5AA5);
    assert!(restored.bus.rdram.hidden_bit(0x0000_0005));
    assert!(restored.bus.rdram.hidden_bit(0x007F_FFF1));
    assert!(!restored.bus.rdram.hidden_bit(0x0000_0004));
    assert_eq!(restored.cpu.gpr[1], machine.cpu.gpr[1]);
    assert_eq!(restored.cpu.cop1.fpr[31], machine.cpu.cop1.fpr[31]);
    assert_eq!(restored.cpu.cop1.fcr31, machine.cpu.cop1.fcr31);
    assert_eq!(restored.cpu.tlb.entries[3], machine.cpu.tlb.entries[3]);
    assert_eq!(restored.bus.rsp.dmem[0x123], 0xAB);
    assert_eq!(restored.bus.rsp.imem[0x456], 0xCD);
    assert_eq!(restored.bus.rsp.pc, 0x0140);
    assert!(restored.bus.rsp.saw_yield_request);
    assert_eq!(restored.bus.rsp.lle.gpr[0], 0);
    assert_eq!(restored.bus.rsp.lle.gpr[1], 0x1234_5678);
    assert_eq!(restored.bus.rsp.lle.gpr[31], 0x0000_0ABC);
    assert_eq!(restored.bus.rsp.lle.next_pc, 0x0148);
    assert!(restored.bus.rsp.lle.in_delay_slot);
    assert_eq!(restored.bus.rsp.lle.vpr[3], [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(
        restored.bus.rsp.lle.vpr[29],
        [0x8000, 0x7FFF, 0xFFFF, 0x1234, 0, 1, 2, 3]
    );
    assert_eq!(restored.bus.rsp.lle.acc_hi, [0xFFFF, 0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(
        restored.bus.rsp.lle.acc_md,
        [
            0x8000, 0x1111, 0x2222, 0x3333, 0x4444, 0x5555, 0x6666, 0x7777
        ]
    );
    assert_eq!(
        restored.bus.rsp.lle.acc_lo,
        [0xDEAD, 0xBEEF, 0xCAFE, 0xBABE, 1, 2, 3, 4]
    );
    assert_eq!(restored.bus.rsp.lle.vco, 0xA55A);
    assert_eq!(restored.bus.rsp.lle.vcc, 0x5AA5);
    assert_eq!(restored.bus.rsp.lle.vce, 0x3C);
    assert_eq!(restored.bus.rsp.lle.div_in, 0x4321);
    assert_eq!(restored.bus.rsp.lle.div_out, 0x8765_4321);
    assert!(restored.bus.rsp.lle.div_dp);
    assert_eq!(restored.bus.rsp.lle.cycle_rem, 2);
    assert_eq!(restored.bus.rdp.state.texture.tmem[0x777], 0x99);
    assert_eq!(restored.sample_rate(), 48_000);
    assert_eq!(restored.controller_pak_kind(0), PakKind::ControllerPak);
    assert_eq!(restored.controller_pak_kind(1), PakKind::RumblePak);

    // Re-saving produces byte-identical v2 container output.
    assert_eq!(restored.save_state(), container);
}

#[test]
fn resumed_state_matches_uninterrupted_run() {
    let mut uninterrupted = build_active_demo_machine(DEFAULT_RDRAM_BYTES);

    // Run frames 1..=3 on the uninterrupted machine, draining audio each frame.
    let mut pre_audio = vec![0i16; 4096];
    let mut pre_checksums = Vec::new();
    for _ in 0..3 {
        uninterrupted.run_frame();
        pre_checksums.push(uninterrupted.frame_checksum());
        let drained = uninterrupted.drain_audio_i16(&mut pre_audio);
        assert!(drained > 0);
    }

    // Save mid-way after frame 3.
    let mid_state = uninterrupted.save_state();

    // Load into a completely fresh machine with the same cartridge.
    let mut resumed = Machine::with_rdram_size(build_synthetic_cart(b'T'), DEFAULT_RDRAM_BYTES);
    resumed
        .load_state(&mid_state)
        .expect("mid-run state loads into fresh machine");
    assert_eq!(resumed.frame_checksum(), uninterrupted.frame_checksum());

    // Run frames 4, 5, 6 on both machines and compare every frame checksum and audio sample.
    let mut post_checksums = Vec::new();
    let mut buf_a = vec![0i16; 4096];
    let mut buf_b = vec![0i16; 4096];
    let mut total_nonzero_audio = 0usize;

    for frame_idx in 4..=6 {
        uninterrupted.run_frame();
        resumed.run_frame();

        let sum_a = uninterrupted.frame_checksum();
        let sum_b = resumed.frame_checksum();
        assert_eq!(
            sum_b, sum_a,
            "frame {frame_idx} checksum mismatch after resume"
        );
        post_checksums.push(sum_a);

        let n_a = uninterrupted.drain_audio_i16(&mut buf_a);
        let n_b = resumed.drain_audio_i16(&mut buf_b);
        assert_eq!(n_b, n_a, "frame {frame_idx} audio frame count mismatch");
        assert!(n_a > 0, "expected generated audio on frame {frame_idx}");
        assert_eq!(
            &buf_b[..n_b * 2],
            &buf_a[..n_a * 2],
            "frame {frame_idx} audio sample mismatch"
        );
        total_nonzero_audio += buf_a[..n_a * 2].iter().filter(|&&s| s != 0).count();
    }

    // Verify the demo genuinely advanced video & audio across frames.
    assert_ne!(post_checksums[0], post_checksums[1]);
    assert_ne!(post_checksums[1], post_checksums[2]);
    assert!(total_nonzero_audio > 100, "expected non-silent audio");

    // Both machines remain byte-identical in full serialized state after resuming.
    assert_eq!(resumed.save_state(), uninterrupted.save_state());
}

#[test]
fn truncated_state_rejected_machine_unchanged() {
    let mut machine = build_active_demo_machine(BASE_RDRAM_BYTES);
    machine.run_frame();
    machine.run_frame();

    let snapshot = machine.save_state();
    let raw_blob = machine.encode_state();
    let before_pc = machine.cpu.pc;
    let before_frames = machine.frames();
    let before_checksum = machine.frame_checksum();
    let before_word = machine.bus.rdram.read_u32(0x0000_1000);

    let verify_unchanged = |m: &Machine, label: &str| {
        assert_eq!(m.cpu.pc, before_pc, "{label}: PC mutated");
        assert_eq!(m.frames(), before_frames, "{label}: frames mutated");
        assert_eq!(
            m.frame_checksum(),
            before_checksum,
            "{label}: checksum mutated"
        );
        assert_eq!(
            m.bus.rdram.read_u32(0x0000_1000),
            before_word,
            "{label}: RDRAM mutated"
        );
        assert_eq!(m.save_state(), snapshot, "{label}: full state mutated");
    };

    // 1. Empty / truncated v2 containers.
    for cut in [
        0usize,
        3,
        4,
        10,
        HEADER_LEN - 1,
        HEADER_LEN,
        HEADER_LEN + 64,
        snapshot.len() / 2,
        snapshot.len() - 1,
    ] {
        let err = machine
            .load_state(&snapshot[..cut])
            .expect_err("truncated container must fail");
        assert!(
            matches!(err, StateRefusal::NotAState | StateRefusal::Truncated),
            "cut {cut}: unexpected error {err:?}"
        );
        verify_unchanged(&machine, &format!("container cut {cut}"));
    }

    // 2. Corrupted CRC-32 / bit flip in v2 container.
    let mut bad_crc = snapshot.clone();
    bad_crc[14] ^= 0x01;
    assert_eq!(machine.load_state(&bad_crc), Err(StateRefusal::Corrupt));
    verify_unchanged(&machine, "flipped container CRC");

    let mut bad_body = snapshot.clone();
    bad_body[HEADER_LEN + 100] ^= 0x80;
    assert_eq!(machine.load_state(&bad_body), Err(StateRefusal::Corrupt));
    verify_unchanged(&machine, "flipped container payload");

    // 3. Wrong system tag and newer container version.
    let wrong_sys = wrap(SystemKind::Snes, &raw_blob);
    assert!(matches!(
        machine.load_state(&wrong_sys),
        Err(StateRefusal::WrongSystem {
            state: SystemKind::Snes,
            running: SystemKind::N64
        })
    ));
    verify_unchanged(&machine, "wrong system tag");

    let mut newer = snapshot.clone();
    newer[4..6].copy_from_slice(&(VERSION + 1).to_le_bytes());
    assert_eq!(
        machine.load_state(&newer),
        Err(StateRefusal::NewerContainer(VERSION + 1))
    );
    verify_unchanged(&machine, "newer container");

    // 4. Oversized declared blob (> 64 MiB).
    let mut oversized = [0u8; HEADER_LEN];
    oversized[..4].copy_from_slice(&MAGIC);
    oversized[4..6].copy_from_slice(&VERSION.to_le_bytes());
    oversized[6..10].copy_from_slice(&SystemKind::N64.tag());
    oversized[10..14].copy_from_slice(&((MAX_STATE_BYTES as u32) + 1).to_le_bytes());
    assert_eq!(
        machine.load_state(&oversized),
        Err(StateRefusal::TooLarge((MAX_STATE_BYTES as u64) + 1))
    );
    verify_unchanged(&machine, "oversized header");

    // 5. Valid v2 container wrapping truncated/invalid core blobs (decoding aborts mid-way
    //    without mutating the machine).
    for cut in [2, 10, 500, raw_blob.len() / 2, raw_blob.len() - 1] {
        let wrapped_short = wrap(SystemKind::N64, &raw_blob[..cut]);
        let err = machine
            .load_state(&wrapped_short)
            .expect_err("truncated core blob must fail");
        assert!(matches!(err, StateRefusal::Core(_)), "cut {cut}: {err:?}");
        assert_eq!(
            machine.decode_state(&raw_blob[..cut]),
            Err(StateError::Truncated)
        );
        verify_unchanged(&machine, &format!("core cut {cut}"));
    }

    // 6. Bad core magic, bad core version, trailing garbage, wrong ROM.
    let mut bad_magic = raw_blob.clone();
    bad_magic[..4].copy_from_slice(b"XXXX");
    assert_eq!(machine.decode_state(&bad_magic), Err(StateError::BadMagic));
    verify_unchanged(&machine, "bad core magic");

    let mut bad_ver = raw_blob.clone();
    bad_ver[STATE_MAGIC.len()..STATE_MAGIC.len() + 2]
        .copy_from_slice(&(STATE_VERSION + 1).to_le_bytes());
    assert_eq!(
        machine.decode_state(&bad_ver),
        Err(StateError::BadVersion(STATE_VERSION + 1))
    );
    verify_unchanged(&machine, "bad core version");

    let mut trailing = raw_blob.clone();
    trailing.push(0xAA);
    assert_eq!(
        machine.decode_state(&trailing),
        Err(StateError::LengthMismatch {
            expected: 0,
            found: 1
        })
    );
    verify_unchanged(&machine, "trailing byte");

    let other_machine = Machine::with_rdram_size(build_synthetic_cart(b'Z'), BASE_RDRAM_BYTES);
    let other_state = other_machine.save_state();
    assert!(matches!(
        machine.load_state(&other_state),
        Err(StateRefusal::Core(_))
    ));
    assert_eq!(
        machine.decode_state(&other_machine.encode_state()),
        Err(StateError::RomMismatch)
    );
    verify_unchanged(&machine, "ROM mismatch");
}

#[test]
fn flashram_mid_command_round_trips() {
    fn wait_pi_io(machine: &mut Machine) {
        if machine.bus.pi.io_busy {
            let c = machine.bus.pi.io_cycles_remaining;
            machine.bus.tick(c);
        }
    }

    let cart = build_synthetic_cart(b'F');

    // Part A: Sector Erase Setup (0x4B) saved mid-command before Execute Erase (0x78).
    let mut m1 = Machine::with_rdram_size(cart.clone(), BASE_RDRAM_BYTES);
    m1.set_save_type(SaveType::FlashRam);

    // Pre-populate sector 0 page 0 and sector 1 page 0 with known bytes.
    let mut initial = vec![0xFFu8; FLASH_BYTES];
    initial[0..16].fill(0x11);
    initial[FLASH_SECTOR_BYTES..FLASH_SECTOR_BYTES + 16].fill(0x22);
    m1.load_battery_body(&initial, 0).unwrap();

    // Send Sector Erase Setup for sector 1 (page 128 = 0x80) to CIR (0x0801_0000), but do NOT
    // execute yet.
    m1.bus.write_u32(0x0801_0000, 0x4B00_0080);
    wait_pi_io(&mut m1);
    let saved_erase = m1.save_state();

    let mut m1_restored = Machine::with_rdram_size(cart.clone(), BASE_RDRAM_BYTES);
    m1_restored.load_state(&saved_erase).unwrap();
    assert_eq!(m1_restored.save_type(), SaveType::FlashRam);

    // Complete the erase command on the restored machine.
    m1_restored.bus.write_u32(0x0801_0000, 0x7800_0000);
    wait_pi_io(&mut m1_restored);
    let flash = m1_restored.bus.save.flashram().unwrap();
    assert_eq!(flash.mode(), FlashMode::Status);
    assert_eq!(flash.status_byte(), STATUS_WSM_READY | STATUS_ERASE_OK);

    // Verify sector 0 is preserved and sector 1 was erased to 0xFF.
    let body = m1_restored.battery_body().unwrap();
    assert_eq!(&body[0..16], &[0x11u8; 16]);
    assert_eq!(
        &body[FLASH_SECTOR_BYTES..FLASH_SECTOR_BYTES + 16],
        &[0xFFu8; 16]
    );

    // Part B: Mid-PageLoad + partial 4-byte CIR command assembly across save/load.
    let mut m2 = Machine::with_rdram_size(cart.clone(), BASE_RDRAM_BYTES);
    m2.set_save_type(SaveType::FlashRam);
    m2.bus.write_u32(0x0801_0000, 0xB400_0000); // enter PageLoad
    wait_pi_io(&mut m2);
    for i in 0..64u32 {
        m2.bus.write_u8(0x0800_0000 + i, (i as u8) ^ 0xA5);
        wait_pi_io(&mut m2);
    }
    // Write first 2 bytes of Program Page command (0xA500_0005) to CIR.
    m2.bus.write_u8(0x0801_0000, 0xA5);
    wait_pi_io(&mut m2);
    m2.bus.write_u8(0x0801_0001, 0x00);
    wait_pi_io(&mut m2);

    let saved_pageload = m2.save_state();
    let mut m2_restored = Machine::with_rdram_size(cart, BASE_RDRAM_BYTES);
    m2_restored.load_state(&saved_pageload).unwrap();
    assert_eq!(
        m2_restored.bus.save.flashram().unwrap().mode(),
        FlashMode::PageLoad
    );

    // Finish writing bytes 64..128 and the remaining 2 CIR bytes (0x00, 0x05 -> page 5).
    for i in 64..FLASH_PAGE_BYTES as u32 {
        m2_restored.bus.write_u8(0x0800_0000 + i, (i as u8) ^ 0xA5);
        wait_pi_io(&mut m2_restored);
    }
    m2_restored.bus.write_u8(0x0801_0002, 0x00);
    wait_pi_io(&mut m2_restored);
    m2_restored.bus.write_u8(0x0801_0003, 0x05);
    wait_pi_io(&mut m2_restored);

    let flash2 = m2_restored.bus.save.flashram().unwrap();
    assert_eq!(flash2.mode(), FlashMode::Status);
    assert_eq!(flash2.status_byte(), STATUS_WSM_READY | STATUS_PROGRAM_OK);

    // Switch back to ReadArray and check page 5 contents.
    m2_restored.bus.write_u32(0x0801_0000, 0xF000_0000);
    wait_pi_io(&mut m2_restored);
    let page5_base = 5 * FLASH_PAGE_BYTES;
    let body2 = m2_restored.battery_body().unwrap();
    for i in 0..FLASH_PAGE_BYTES {
        assert_eq!(body2[page5_base + i], (i as u8) ^ 0xA5);
    }
}

#[test]
fn controller_pak_contents_round_trip_and_buttons_are_input() {
    let cart = build_synthetic_cart(b'C');
    let mut m1 = Machine::with_rdram_size(cart.clone(), BASE_RDRAM_BYTES);
    m1.set_controller_connected(0, true);
    m1.set_controller_pak(0, PakKind::ControllerPak);
    m1.set_controller_connected(1, true);
    m1.set_controller_pak(1, PakKind::RumblePak);

    // Write a block to Controller Pak page 5 (0x0500) via Joybus 0x03.
    let addr = encode_pak_address(0x0500);
    m1.bus.pif.ram.fill(0xFE);
    m1.bus.pif.ram[0] = 35;
    m1.bus.pif.ram[1] = 1;
    m1.bus.pif.ram[2] = 0x03;
    m1.bus.pif.ram[3..5].copy_from_slice(&addr.to_be_bytes());
    for i in 0..32u8 {
        m1.bus.pif.ram[5 + usize::from(i)] = i.wrapping_mul(7).wrapping_add(3);
    }
    m1.bus.pif.ram[PIF_CMD_OFFSET] = PIF_CMD_JOYBUS;
    m1.process_pif_joybus();

    // Activate Rumble Pak on port 1 via Joybus 0x03 at 0xC000.
    let rumble_addr = encode_pak_address(0xC000);
    m1.bus.pif.ram.fill(0xFE);
    m1.bus.pif.ram[0] = 0x00; // skip channel 0
    m1.bus.pif.ram[1] = 35;
    m1.bus.pif.ram[2] = 1;
    m1.bus.pif.ram[3] = 0x03;
    m1.bus.pif.ram[4..6].copy_from_slice(&rumble_addr.to_be_bytes());
    m1.bus.pif.ram[6..38].fill(0x01);
    m1.bus.pif.ram[PIF_CMD_OFFSET] = PIF_CMD_JOYBUS;
    m1.process_pif_joybus();
    assert!(m1.rumble(1));

    // Set live inputs on m1 that must NOT overwrite m2's live inputs.
    m1.set_buttons_for(0, Buttons(Buttons::A.0 | Buttons::Z.0));
    m1.set_stick(
        0,
        Stick {
            x: 12_000,
            y: -12_000,
        },
    );

    let pak_before = m1.controller_pak(0).unwrap();
    assert_eq!(pak_before.len(), CONTROLLER_PAK_BYTES);
    let saved = m1.save_state();

    // Load into m2, which has different live buttons/stick held.
    let mut m2 = Machine::with_rdram_size(cart, BASE_RDRAM_BYTES);
    m2.set_buttons_for(0, Buttons::B);
    m2.set_stick(
        0,
        Stick {
            x: -20_000,
            y: 20_000,
        },
    );
    m2.load_state(&saved).unwrap();

    assert_eq!(m2.controller_pak(0).unwrap(), pak_before);
    assert!(m2.rumble(1));

    // Verify m2's live inputs were preserved rather than overwritten by m1's inputs.
    assert_eq!(m2.bus.si.controllers[0].buttons, Buttons::B);
    assert_eq!(
        m2.bus.si.controllers[0].stick,
        Stick {
            x: -20_000,
            y: 20_000
        }
    );

    // Read the written Controller Pak block back via Joybus 0x02 on m2.
    m2.bus.pif.ram.fill(0xFE);
    m2.bus.pif.ram[0] = 3;
    m2.bus.pif.ram[1] = 33;
    m2.bus.pif.ram[2] = 0x02;
    m2.bus.pif.ram[3..5].copy_from_slice(&addr.to_be_bytes());
    m2.bus.pif.ram[PIF_CMD_OFFSET] = PIF_CMD_JOYBUS;
    m2.process_pif_joybus();
    for i in 0..32u8 {
        assert_eq!(
            m2.bus.read_u8(PIF_RAM_START + 5 + u32::from(i)),
            i.wrapping_mul(7).wrapping_add(3)
        );
    }
}

#[test]
fn cop0_count_half_and_timer_round_trip() {
    let cart = build_synthetic_cart(b'0');
    let mut m1 = Machine::with_rdram_size(cart.clone(), BASE_RDRAM_BYTES);
    m1.cpu.cop0.write_reg(c0::COUNT, 100);
    m1.cpu.cop0.write_reg(c0::COMPARE, 102);

    // Advance 1 CPU cycle: count_half flips true, Count stays 100.
    m1.cpu.cop0.tick_cycle();
    assert_eq!(m1.cpu.cop0.count, 100);

    let saved = m1.save_state();
    let mut m2 = Machine::with_rdram_size(cart, BASE_RDRAM_BYTES);
    m2.load_state(&saved).unwrap();

    // Next 1 cycle must immediately increment Count to 101 because count_half was true.
    m1.cpu.cop0.tick_cycle();
    m2.cpu.cop0.tick_cycle();
    assert_eq!(m1.cpu.cop0.count, 101);
    assert_eq!(m2.cpu.cop0.count, 101);
    assert_eq!(m2.cpu.cop0.cause & CAUSE_IP7, 0);

    // 2 more cycles bring Count to 102 and fire Compare timer interrupt IP7.
    m1.cpu.cop0.tick_cycle();
    m1.cpu.cop0.tick_cycle();
    m2.cpu.cop0.tick_cycle();
    m2.cpu.cop0.tick_cycle();
    assert_eq!(m1.cpu.cop0.count, 102);
    assert_eq!(m2.cpu.cop0.count, 102);
    assert_ne!(m1.cpu.cop0.cause & CAUSE_IP7, 0);
    assert_ne!(m2.cpu.cop0.cause & CAUSE_IP7, 0);
}

#[test]
#[ignore]
fn measure_state_size_and_save_load_time() {
    const REWIND_BYTE_BUDGET: usize = 128 * 1024 * 1024;
    const PICTURE_BYTES_320X240: usize = 320 * 240 * 4;
    const ITERATIONS: usize = 20;

    for (label, rdram_bytes) in [
        (
            "4 MiB RDRAM (default cart + port 0 Controller Pak)",
            BASE_RDRAM_BYTES,
        ),
        (
            "8 MiB RDRAM (default cart + port 0 Controller Pak)",
            EXPANSION_RDRAM_BYTES,
        ),
    ] {
        let mut machine = build_active_demo_machine(rdram_bytes);
        machine.run_frame();
        assert_eq!(machine.sample_rate(), DEFAULT_SAMPLE_RATE_HZ);

        let raw_len = machine.encode_state().len();
        let container_len = machine.save_state().len();
        let snapshot_len = container_len + PICTURE_BYTES_320X240;
        let depth = REWIND_BYTE_BUDGET / snapshot_len;

        // Warmup
        let warm = machine.save_state();
        machine.load_state(&warm).unwrap();

        let mut save_total_ns = 0u128;
        let mut load_total_ns = 0u128;
        for _ in 0..ITERATIONS {
            let t0 = Instant::now();
            let blob = machine.save_state();
            let t1 = Instant::now();
            machine.load_state(&blob).unwrap();
            let t2 = Instant::now();
            save_total_ns += (t1 - t0).as_nanos();
            load_total_ns += (t2 - t1).as_nanos();
        }

        let avg_save_ms = (save_total_ns as f64) / (ITERATIONS as f64) / 1_000_000.0;
        let avg_load_ms = (load_total_ns as f64) / (ITERATIONS as f64) / 1_000_000.0;
        let avg_step_ms = avg_save_ms + avg_load_ms;

        println!(
            "{label}: container_bytes={container_len} (raw_blob={raw_len}), \
             save={avg_save_ms:.3} ms, load={avg_load_ms:.3} ms, save+load={avg_step_ms:.3} ms, \
             rewind_depth_128mib={depth} snapshots ({:.1} s)",
            depth as f64 / 10.0
        );
    }

    // Worst-case 8 MiB + FlashRAM (128 KiB) + 4 Controller Paks (128 KiB).
    let mut worst = build_active_demo_machine(EXPANSION_RDRAM_BYTES);
    worst.set_save_type(SaveType::FlashRam);
    for port in 0..4 {
        worst.set_controller_connected(port, true);
        worst.set_controller_pak(port, PakKind::ControllerPak);
    }
    worst.run_frame();
    println!(
        "8 MiB worst-case (FlashRAM + 4 Controller Paks): container_bytes={} (raw_blob={})",
        worst.save_state().len(),
        worst.encode_state().len()
    );
}
