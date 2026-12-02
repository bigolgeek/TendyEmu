//! N64 Video Interface (VI) registers, field timing, interrupts, 16/32-bpp software
//! scanout, and pinned frame checksum tests (`#164`).
//!
//! Every test constructs synthetic cartridges and MIPS III programs in code; no external ROM files
//! are read.

use std::fs;
use std::path::PathBuf;

use tendy_n64::cpu::cop0::reg as c0;
use tendy_n64::vi::{
    DEFAULT_V_INTR, NTSC_CYCLES_PER_FIELD, NTSC_DEFAULT_V_SYNC, PAL_CYCLES_PER_FIELD,
    PAL_DEFAULT_V_SYNC, TvStandard, VI_OUT_HEIGHT, VI_OUT_WIDTH, Vi,
};
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, Mi, MiInterrupt};

const ENTRY_POINT: u32 = 0x8000_0400;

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

fn build_synthetic_cart(country: u8, entry_point: u32, total_len: usize) -> Cartridge {
    let mut rom = vec![0u8; total_len];
    rom[0x00] = 0x80;
    rom[0x01] = 0x37;
    rom[0x02] = 0x12;
    rom[0x03] = 0x40;
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&entry_point.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"VI TEST CARTRIDGE   ");
    rom[0x3B] = b'N';
    rom[0x3C..0x3E].copy_from_slice(b"VI");
    rom[0x3E] = country;
    rom[0x3F] = 0x00;
    Cartridge::new(rom).expect("synthetic cart loads")
}

/// Packs 5-bit RGBA5551 channels into big-endian `u16`.
const fn rgba5551(r5: u16, g5: u16, b5: u16, a: u16) -> u16 {
    ((r5 & 0x1F) << 11) | ((g5 & 0x1F) << 6) | ((b5 & 0x1F) << 1) | (a & 1)
}

/// Expected 5-bit to 8-bit expansion (`(c5 << 3) | (c5 >> 2)`).
const fn expand5(c5: u8) -> u8 {
    (c5 << 3) | (c5 >> 2)
}

/// Programs standard 320x240 non-interlaced VI registers on `machine`.
fn configure_standard_320x240_vi(machine: &mut Machine, ctrl: u32, origin: u32, width: u32) {
    machine.bus.write_u32(0x0440_0004, origin); // VI_ORIGIN
    machine.bus.write_u32(0x0440_0008, width); // VI_WIDTH
    machine.bus.write_u32(0x0440_000C, 0x0200); // VI_V_INTR
    machine.bus.write_u32(0x0440_0014, 0x03E5_2239); // VI_BURST
    machine.bus.write_u32(0x0440_0018, NTSC_DEFAULT_V_SYNC); // VI_V_SYNC
    machine.bus.write_u32(0x0440_001C, 0x0000_0C15); // VI_H_SYNC
    machine.bus.write_u32(0x0440_0020, 0x0C15_0C15); // VI_H_SYNC_LEAP
    machine.bus.write_u32(0x0440_0024, (108 << 16) | 748); // VI_H_VIDEO (640 clocks)
    machine.bus.write_u32(0x0440_0028, (37 << 16) | 517); // VI_V_VIDEO (480 half-lines = 240 lines)
    machine.bus.write_u32(0x0440_002C, (14 << 16) | 516); // VI_V_BURST
    machine.bus.write_u32(0x0440_0030, 0x0000_0200); // VI_X_SCALE (0.5/clock -> 320 px)
    machine.bus.write_u32(0x0440_0034, 0x0000_0400); // VI_Y_SCALE (1.0/line -> 240 lines)
    machine.bus.write_u32(0x0440_0000, ctrl); // VI_CTRL
}

fn install_idle_loop(machine: &mut Machine) {
    let prog = [
        i_type(0x04, 0, 0, -1), // BEQ r0, r0, -1
        NOP,
    ];
    machine.bus.write_words(ENTRY_POINT & 0x1FFF_FFFF, &prog);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
}

#[test]
fn vi_register_block_read_write_and_reset() {
    let mut vi = Vi::new();
    let mut mi = Mi::new();

    assert_eq!(vi.read_u32(0x0440_0000), 0);
    assert_eq!(vi.read_u32(0x0440_000C), DEFAULT_V_INTR);
    assert_eq!(vi.read_u32(0x0440_0010), 0);

    // Write every register with all-ones to verify exact hardware bit masks.
    let cases: &[(u32, u32)] = &[
        (0x0440_0000, 0x0001_FFFF), // VI_CTRL
        (0x0440_0004, 0x00FF_FFFF), // VI_ORIGIN
        (0x0440_0008, 0x0000_0FFF), // VI_WIDTH
        (0x0440_000C, 0x0000_03FF), // VI_V_INTR
        (0x0440_0014, 0x3FFF_FFFF), // VI_BURST
        (0x0440_0018, 0x0000_03FF), // VI_V_SYNC
        (0x0440_001C, 0x001F_0FFF), // VI_H_SYNC
        (0x0440_0020, 0x0FFF_0FFF), // VI_H_SYNC_LEAP
        (0x0440_0024, 0x03FF_03FF), // VI_H_VIDEO
        (0x0440_0028, 0x03FF_03FF), // VI_V_VIDEO
        (0x0440_002C, 0x03FF_03FF), // VI_V_BURST
        (0x0440_0030, 0x0FFF_0FFF), // VI_X_SCALE
        (0x0440_0034, 0x0FFF_0FFF), // VI_Y_SCALE
    ];

    for &(addr, expected_mask) in cases {
        vi.write_u32(addr, u32::MAX, &mut mi);
        assert_eq!(
            vi.read_u32(addr),
            expected_mask,
            "register {addr:#010x} mask mismatch"
        );
        // Verify mirroring across the 0x0440_0000..=0x044F_FFFF aperture.
        assert_eq!(vi.read_u32(addr | 0x000F_0040), expected_mask);
    }

    // Writing VI_V_CURRENT does not overwrite the counter and clears MI_INTERRUPT.VI.
    mi.raise(MiInterrupt::Vi);
    assert_ne!(mi.interrupt & (MiInterrupt::Vi as u8), 0);
    vi.write_u32(0x0440_0010, 0xDEAD_BEEF, &mut mi);
    assert_eq!(vi.read_u32(0x0440_0010), 0);
    assert_eq!(mi.interrupt & (MiInterrupt::Vi as u8), 0);

    // Unmapped offsets inside the 64-byte register window read 0.
    assert_eq!(vi.read_u32(0x0440_0038), 0);
    assert_eq!(vi.read_u32(0x0440_003C), 0);

    // Reset restores power-on state while preserving TV standard.
    vi.set_tv_standard(TvStandard::Pal);
    vi.reset();
    assert_eq!(vi.read_u32(0x0440_0000), 0);
    assert_eq!(vi.read_u32(0x0440_000C), DEFAULT_V_INTR);
    assert_eq!(vi.tv_standard(), TvStandard::Pal);
}

#[test]
fn vi_outputs_a_320x240_frame() {
    let ntsc_cart = build_synthetic_cart(b'E', ENTRY_POINT, 0x2000);
    let mut ntsc = Machine::with_rdram_size(ntsc_cart, DEFAULT_RDRAM_BYTES);
    ntsc.boot_hle();
    install_idle_loop(&mut ntsc);
    configure_standard_320x240_vi(&mut ntsc, 0x0000_0002, 0x0010_0000, 320);

    let cycles = ntsc.run_frame();
    assert_eq!(cycles as u64, NTSC_CYCLES_PER_FIELD);
    assert_eq!(ntsc.frames(), 1);
    assert_eq!(ntsc.frame_rate(), 60.0);

    let frame = ntsc.frame();
    assert_eq!(frame.width, VI_OUT_WIDTH);
    assert_eq!(frame.height, VI_OUT_HEIGHT);
    assert_eq!(frame.rgba.len(), 320 * 240 * 4);
    assert!(frame.is_complete());

    // PAL country code runs at 50 Hz (1,875,000 cycles per field).
    let pal_cart = build_synthetic_cart(b'P', ENTRY_POINT, 0x2000);
    let mut pal = Machine::with_rdram_size(pal_cart, DEFAULT_RDRAM_BYTES);
    pal.boot_hle();
    install_idle_loop(&mut pal);
    configure_standard_320x240_vi(&mut pal, 0x0000_0002, 0x0010_0000, 320);
    let pal_cycles = pal.run_frame();
    assert_eq!(pal_cycles as u64, PAL_CYCLES_PER_FIELD);
    assert_eq!(pal.frame_rate(), 50.0);
}

#[test]
fn vi_16bpp_scanout_known_pixels() {
    let cart = build_synthetic_cart(b'E', ENTRY_POINT, 0x2000);
    let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
    machine.boot_hle();
    install_idle_loop(&mut machine);

    const ORIGIN: u32 = 0x0010_0000;
    const WIDTH: u32 = 320;
    configure_standard_320x240_vi(&mut machine, 0x0000_0002, ORIGIN, WIDTH);

    // Write known RGBA5551 pixels into RDRAM.
    let samples: &[(u32, u32, u16, [u8; 4])] = &[
        (0, 0, rgba5551(31, 0, 0, 1), [255, 0, 0, 255]),
        (1, 0, rgba5551(0, 31, 0, 1), [0, 255, 0, 255]),
        (319, 0, rgba5551(0, 0, 31, 0), [0, 0, 255, 255]),
        (
            123,
            77,
            rgba5551(18, 9, 25, 1),
            [expand5(18), expand5(9), expand5(25), 255],
        ),
        (319, 239, rgba5551(31, 31, 31, 1), [255, 255, 255, 255]),
    ];

    for &(x, y, px, _) in samples {
        let addr = ORIGIN + (y * WIDTH + x) * 2;
        machine.bus.rdram.write_u16(addr, px);
    }

    machine.run_frame();
    let frame = machine.frame();
    for &(x, y, _, expected) in samples {
        let off = ((y * 320 + x) as usize) * 4;
        assert_eq!(
            &frame.rgba[off..off + 4],
            &expected,
            "16-bpp pixel mismatch at ({x}, {y})"
        );
    }

    // Verify VI_WIDTH stride and X/Y scale + offset (640x480 framebuffer downsampled 2:1).
    const ORIGIN_HI: u32 = 0x0020_0000;
    const WIDTH_HI: u32 = 640;
    machine.bus.write_u32(0x0440_0004, ORIGIN_HI);
    machine.bus.write_u32(0x0440_0008, WIDTH_HI);
    // Test 2x downsample (X_SCALE=0x400, Y_SCALE=0x800) with x_offset = 3px (3 << 10 = 0x0C00).
    machine.bus.write_u32(0x0440_0030, (0x0C00 << 16) | 0x0400);
    machine.bus.write_u32(0x0440_0034, 0x0000_0800);

    // Output pixel (10, 20) samples source (3 + 10*2, 20*2) = (23, 40) in the 640-wide buffer.
    let src_x = 3 + 10 * 2;
    let src_y = 20 * 2;
    let px_hi = rgba5551(12, 24, 6, 1);
    machine
        .bus
        .rdram
        .write_u16(ORIGIN_HI + (src_y * WIDTH_HI + src_x) * 2, px_hi);

    machine.run_frame();
    let frame_hi = machine.frame();
    let off = ((20 * 320 + 10) as usize) * 4;
    assert_eq!(
        &frame_hi.rgba[off..off + 4],
        &[expand5(12), expand5(24), expand5(6), 255]
    );
}

#[test]
fn vi_32bpp_scanout_known_pixels() {
    let cart = build_synthetic_cart(b'E', ENTRY_POINT, 0x2000);
    let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
    machine.boot_hle();
    install_idle_loop(&mut machine);

    const ORIGIN: u32 = 0x0018_0000;
    const WIDTH: u32 = 320;
    configure_standard_320x240_vi(&mut machine, 0x0000_0003, ORIGIN, WIDTH);

    // Note: RDRAM alpha byte varies (0x00, 0x7F, 0xFF); boundary Frame alpha is always 0xFF.
    let samples: &[(u32, u32, u32, [u8; 4])] = &[
        (0, 0, 0x1234_5600, [0x12, 0x34, 0x56, 0xFF]),
        (15, 25, 0xFE80_017F, [0xFE, 0x80, 0x01, 0xFF]),
        (319, 239, 0xAABB_CCFF, [0xAA, 0xBB, 0xCC, 0xFF]),
    ];

    for &(x, y, px, _) in samples {
        let addr = ORIGIN + (y * WIDTH + x) * 4;
        machine.bus.rdram.write_u32(addr, px);
    }

    machine.run_frame();
    let frame = machine.frame();
    for &(x, y, _, expected) in samples {
        let off = ((y * 320 + x) as usize) * 4;
        assert_eq!(
            &frame.rgba[off..off + 4],
            &expected,
            "32-bpp pixel mismatch at ({x}, {y})"
        );
    }

    // Verify 2x zoom upscaling (160x120 source scaled to 320x240 with X_SCALE=0x100, Y_SCALE=0x200).
    const ORIGIN_LO: u32 = 0x0030_0000;
    machine.bus.write_u32(0x0440_0004, ORIGIN_LO);
    machine.bus.write_u32(0x0440_0008, 160);
    machine.bus.write_u32(0x0440_0030, 0x0000_0100);
    machine.bus.write_u32(0x0440_0034, 0x0000_0200);
    machine
        .bus
        .rdram
        .write_u32(ORIGIN_LO + (5 * 160 + 7) * 4, 0x4488_CC00);

    machine.run_frame();
    let zoomed = machine.frame();
    for oy in [10usize, 11usize] {
        for ox in [14usize, 15usize] {
            let off = (oy * 320 + ox) * 4;
            assert_eq!(
                &zoomed.rgba[off..off + 4],
                &[0x44, 0x88, 0xCC, 0xFF],
                "2x upscaled pixel mismatch at ({ox}, {oy})"
            );
        }
    }
}

#[test]
fn vi_blank_mode_outputs_black() {
    let cart = build_synthetic_cart(b'E', ENTRY_POINT, 0x2000);
    let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
    machine.boot_hle();
    install_idle_loop(&mut machine);

    const ORIGIN: u32 = 0x0010_0000;
    machine.bus.rdram.write_u32(ORIGIN, 0xFFFF_FFFF);
    configure_standard_320x240_vi(&mut machine, 0x0000_0003, ORIGIN, 320);

    machine.run_frame();
    let non_blank_sum = machine.frame_checksum();
    assert_eq!(&machine.frame().rgba[0..4], &[0xFF, 0xFF, 0xFF, 0xFF]);

    // Switch VI_CTRL.TYPE to 0 (blank mode).
    machine.bus.write_u32(0x0440_0000, 0x0000_0000);
    machine.run_frame();
    let blank_sum = machine.frame_checksum();
    assert_ne!(blank_sum, non_blank_sum);
    for px in machine.frame().rgba.as_chunks::<4>().0 {
        assert_eq!(px, &[0, 0, 0, 0xFF]);
    }

    // Re-enable 32-bpp but collapse VI_V_VIDEO to 0 (blanking active window).
    machine.bus.write_u32(0x0440_0000, 0x0000_0003);
    machine.bus.write_u32(0x0440_0028, 0);
    machine.run_frame();
    assert_eq!(machine.frame_checksum(), blank_sum);
}

#[test]
fn vi_interrupt_fires_at_v_intr() {
    let cart = build_synthetic_cart(b'E', ENTRY_POINT, 0x2000);
    let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
    machine.boot_hle();

    // Exception handler at 0x8000_0180:
    // Reads VI_V_CURRENT into $s1, writes 0 to VI_V_CURRENT (clears VI IRQ), increments $s0, ERET.
    let irq_handler = [
        u_type(0x0F, 0, 8, 0xA440),  // LUI t0, 0xA440 (VI base)
        i_type(0x23, 8, 17, 0x0010), // LW s1, 0x10(t0) -> VI_V_CURRENT
        i_type(0x2B, 8, 0, 0x0010),  // SW r0, 0x10(t0) -> clear VI interrupt
        i_type(0x09, 16, 16, 1),     // ADDIU s0, s0, 1
        ERET,
        NOP,
    ];
    machine.bus.write_words(0x0000_0180, &irq_handler);

    // Main program at ENTRY_POINT:
    // 1. Set VI_V_SYNC = 525 (0x20D), VI_V_INTR = 200 (scanline 100)
    // 2. Enable MI_MASK VI bit (write 1 << 7 = 0x0080 to 0xA430_000C)
    // 3. Enable COP0 Status IE | IM2 (0x0401)
    // 4. Loop forever
    let main_prog = [
        u_type(0x0F, 0, 8, 0xA440),                     // 0: LUI t0, 0xA440
        i_type(0x09, 0, 9, NTSC_DEFAULT_V_SYNC as i16), // 1: ADDIU t1, r0, 525
        i_type(0x2B, 8, 9, 0x0018),                     // 2: SW t1, 0x18(t0) -> VI_V_SYNC
        i_type(0x09, 0, 9, 200),                        // 3: ADDIU t1, r0, 200
        i_type(0x2B, 8, 9, 0x000C),                     // 4: SW t1, 0x0C(t0) -> VI_V_INTR
        u_type(0x0F, 0, 8, 0xA430),                     // 5: LUI t0, 0xA430
        u_type(0x0D, 0, 9, 0x0080),                     // 6: ORI t1, r0, 0x0080 (set VI mask)
        i_type(0x2B, 8, 9, 0x000C),                     // 7: SW t1, 0x0C(t0) -> MI_MASK
        u_type(0x0D, 0, 9, 0x0401),                     // 8: ORI t1, r0, 0x0401 (IE | IM2)
        cop0_mtc0(9, c0::STATUS as u32),                // 9: MTC0 t1, Status
        i_type(0x04, 0, 0, -1),                         // 10: BEQ r0, r0, -1
        NOP,                                            // 11: delay slot
    ];
    machine
        .bus
        .write_words(ENTRY_POINT & 0x1FFF_FFFF, &main_prog);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);

    // Run setup instructions, then advance to just before scanline 100 (V_CURRENT = 198).
    machine.run_steps(12);
    assert_eq!(machine.cpu.gpr[16], 0);
    assert_eq!(machine.bus.read_u32(0x0440_0010), 0);

    // Scanline 100 begins around cycle (100 * 1_562_500) / 263 = 594_107.
    machine.run_cycles(500_000);
    let mid_v_current = machine.bus.read_u32(0x0440_0010);
    assert!(
        mid_v_current > 0 && mid_v_current < 200,
        "V_CURRENT ({mid_v_current}) must advance monotonically before V_INTR"
    );
    assert_eq!(machine.cpu.gpr[16], 0);

    // Advance past scanline 100 and allow handler to execute.
    machine.run_cycles(120_000);
    assert_eq!(machine.cpu.gpr[16], 1);
    assert_eq!(machine.cpu.gpr[17] & 0x3FE, 200);
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Vi as u8), 0);

    // Finish the rest of the first field -> V_CURRENT wraps back near 0, no second IRQ yet.
    machine.run_frame();
    assert_eq!(machine.cpu.gpr[16], 1);
    assert_eq!(machine.bus.read_u32(0x0440_0010), 0);

    // Running a second full field fires the VI interrupt exactly once more.
    machine.run_frame();
    assert_eq!(machine.cpu.gpr[16], 2);

    // Verify SERRATE (interlace) bit 6 toggles V_CURRENT bit 0 across fields and PAL uses 625 lines.
    machine.bus.write_u32(0x0440_0000, 1 << 6); // SERRATE=1
    machine.run_frame();
    assert_eq!(machine.bus.read_u32(0x0440_0010) & 1, 1);
    machine.run_frame();
    assert_eq!(machine.bus.read_u32(0x0440_0010) & 1, 0);

    let mut pal_vi = Vi::new();
    let mut pal_mi = Mi::new();
    pal_vi.set_tv_standard(TvStandard::Pal);
    pal_vi.write_u32(0x0440_0018, PAL_DEFAULT_V_SYNC, &mut pal_mi);
    pal_vi.write_u32(0x0440_000C, 600, &mut pal_mi);
    pal_vi.tick(PAL_CYCLES_PER_FIELD - 1, &mut pal_mi);
    assert_eq!(pal_vi.read_u32(0x0440_0010), 624);
    assert_ne!(pal_mi.interrupt & (MiInterrupt::Vi as u8), 0);
}

/// Builds a synthetic MIPS III program that draws 8 vertical 16-bpp color bars at `0x0010_0000`
/// and configures VI for 320x240 RGBA5551 scanout.
fn build_synthetic_colorbars_16bpp_machine() -> Machine {
    let cart = build_synthetic_cart(b'E', ENTRY_POINT, 0x2000);
    let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
    machine.boot_hle();

    const ORIGIN: u32 = 0x0010_0000;
    configure_standard_320x240_vi(&mut machine, 0x0000_0002, ORIGIN, 320);

    let palette: [u16; 8] = [
        rgba5551(31, 31, 31, 1), // white
        rgba5551(31, 31, 0, 1),  // yellow
        rgba5551(0, 31, 31, 1),  // cyan
        rgba5551(0, 31, 0, 1),   // green
        rgba5551(31, 0, 31, 1),  // magenta
        rgba5551(31, 0, 0, 1),   // red
        rgba5551(0, 0, 31, 1),   // blue
        rgba5551(0, 0, 0, 1),    // black
    ];

    // Write 8 vertical bars across 320x240 via a small MIPS program storing 32-bit pixel pairs
    // into RDRAM, followed by an idle loop.
    let mut prog = vec![
        u_type(0x0F, 0, 8, 0xA010), // LUI t0, 0xA010 (KSEG1 RDRAM 0x0010_0000)
        i_type(0x09, 0, 9, 240),    // ADDIU t1, r0, 240 (rows)
    ];
    // Row start index in prog:
    let row_loop_idx = prog.len();
    for &color in &palette {
        let pair = (u32::from(color) << 16) | u32::from(color);
        let hi = (pair >> 16) as u16;
        let lo = (pair & 0xFFFF) as u16;
        prog.push(u_type(0x0F, 0, 10, hi)); // LUI t2, hi
        prog.push(u_type(0x0D, 10, 10, lo)); // ORI t2, t2, lo
        prog.push(i_type(0x09, 0, 11, 20)); // ADDIU t3, r0, 20 (20 pairs = 40 px)
        let bar_loop_idx = prog.len();
        prog.push(i_type(0x2B, 8, 10, 0)); // SW t2, 0(t0)
        prog.push(i_type(0x09, 8, 8, 4)); // ADDIU t0, t0, 4
        prog.push(i_type(0x09, 11, 11, -1)); // ADDIU t3, t3, -1
        let back = -((prog.len() - bar_loop_idx + 1) as i16);
        prog.push(i_type(0x05, 11, 0, back)); // BNE t3, r0, bar_loop
        prog.push(NOP);
    }
    prog.push(i_type(0x09, 9, 9, -1)); // ADDIU t1, t1, -1
    let row_back = -((prog.len() - row_loop_idx + 1) as i16);
    prog.push(i_type(0x05, 9, 0, row_back)); // BNE t1, r0, row_loop
    prog.push(NOP);
    prog.push(i_type(0x04, 0, 0, -1)); // BEQ r0, r0, -1 (done)
    prog.push(NOP);

    machine.bus.write_words(ENTRY_POINT & 0x1FFF_FFFF, &prog);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
    machine
}

/// Builds a synthetic MIPS III program that writes a 32-bpp RGBA8888 gradient at `0x0018_0000`
/// and configures VI for 320x240 32-bpp scanout.
fn build_synthetic_gradient_32bpp_machine() -> Machine {
    let cart = build_synthetic_cart(b'E', ENTRY_POINT, 0x2000);
    let mut machine = Machine::with_rdram_size(cart, DEFAULT_RDRAM_BYTES);
    machine.boot_hle();

    const ORIGIN: u32 = 0x0018_0000;
    configure_standard_320x240_vi(&mut machine, 0x0000_0003, ORIGIN, 320);

    // MIPS loop: for y in 0..240, for x in 0..320: store ((x & 0xFF) << 24) | ((y & 0xFF) << 16) | (((x ^ y) & 0xFF) << 8) | 0xFF.
    let prog = [
        u_type(0x0F, 0, 8, 0xA018), // 0: LUI t0, 0xA018 (ptr)
        r_type(0, 0, 9, 0, 0x25),   // 1: OR t1, r0, r0 (y = 0)
        // row_loop (idx 2):
        r_type(0, 0, 10, 0, 0x25), // 2: OR t2, r0, r0 (x = 0)
        // col_loop (idx 3):
        u_type(0x0C, 10, 11, 0xFF),  // 3: ANDI t3, t2, 0xFF (r)
        r_type(0, 11, 11, 24, 0x00), // 4: SLL t3, t3, 24
        u_type(0x0C, 9, 12, 0xFF),   // 5: ANDI t4, t1, 0xFF (g)
        r_type(0, 12, 12, 16, 0x00), // 6: SLL t4, t4, 16
        r_type(11, 12, 11, 0, 0x25), // 7: OR t3, t3, t4
        r_type(10, 9, 12, 0, 0x26),  // 8: XOR t4, t2, t1 (b)
        u_type(0x0C, 12, 12, 0xFF),  // 9: ANDI t4, t4, 0xFF
        r_type(0, 12, 12, 8, 0x00),  // 10: SLL t4, t4, 8
        r_type(11, 12, 11, 0, 0x25), // 11: OR t3, t3, t4
        u_type(0x0D, 11, 11, 0xFF),  // 12: ORI t3, t3, 0xFF
        i_type(0x2B, 8, 11, 0),      // 13: SW t3, 0(t0)
        i_type(0x09, 8, 8, 4),       // 14: ADDIU t0, t0, 4
        i_type(0x09, 10, 10, 1),     // 15: ADDIU t2, t2, 1
        i_type(0x0A, 10, 12, 320),   // 16: SLTI t4, t2, 320
        i_type(0x05, 12, 0, -15),    // 17: BNE t4, r0, col_loop (3)
        NOP,                         // 18: delay slot
        i_type(0x09, 9, 9, 1),       // 19: ADDIU t1, t1, 1
        i_type(0x0A, 9, 12, 240),    // 20: SLTI t4, t1, 240
        i_type(0x05, 12, 0, -20),    // 21: BNE t4, r0, row_loop (2)
        NOP,                         // 22: delay slot
        i_type(0x04, 0, 0, -1),      // 23: BEQ r0, r0, -1
        NOP,                         // 24: delay slot
    ];

    machine.bus.write_words(ENTRY_POINT & 0x1FFF_FFFF, &prog);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
    machine
}

fn load_pins() -> Vec<(String, u64, String)> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("pins.txt");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let mut pins = Vec::new();
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let name = parts
            .next()
            .unwrap_or_else(|| panic!("pins.txt:{}: missing name", lineno + 1));
        let frame_str = parts
            .next()
            .unwrap_or_else(|| panic!("pins.txt:{}: missing frame", lineno + 1));
        let checksum = parts
            .next()
            .unwrap_or_else(|| panic!("pins.txt:{}: missing checksum", lineno + 1));
        assert!(
            parts.next().is_none(),
            "pins.txt:{}: unexpected extra tokens",
            lineno + 1
        );
        let frame: u64 = frame_str
            .parse()
            .unwrap_or_else(|_| panic!("pins.txt:{}: invalid frame {frame_str:?}", lineno + 1));
        pins.push((name.to_string(), frame, checksum.to_string()));
    }
    pins
}

#[test]
fn vi_pinned_frame_checksums_match_pins_txt() {
    let pins = load_pins();
    assert!(
        !pins.is_empty(),
        "pins.txt must contain at least one frame pin"
    );

    let mut checked = 0usize;
    for (name, target_frames, expected_hex) in pins {
        if !matches!(
            name.as_str(),
            "synthetic_colorbars_16bpp" | "synthetic_gradient_32bpp"
        ) {
            continue;
        }
        checked += 1;
        let run_once = || -> (u64, Vec<u8>) {
            let mut machine = match name.as_str() {
                "synthetic_colorbars_16bpp" => build_synthetic_colorbars_16bpp_machine(),
                "synthetic_gradient_32bpp" => build_synthetic_gradient_32bpp_machine(),
                _ => unreachable!(),
            };
            for _ in 0..target_frames {
                machine.run_frame();
            }
            let sum = machine.frame_checksum();
            let rgba = machine.frame().rgba.to_vec();
            (sum, rgba)
        };

        let (first, rgba) = run_once();
        let (second, _) = run_once();
        assert_eq!(
            first, second,
            "pin {name} was non-deterministic across runs"
        );
        if name == "synthetic_colorbars_16bpp" {
            let px = |x: usize, y: usize| -> [u8; 4] {
                let off = (y * 320 + x) * 4;
                rgba[off..off + 4].try_into().unwrap()
            };
            assert_eq!(px(0, 0), [255, 255, 255, 255]);
            assert_eq!(px(40, 100), [255, 255, 0, 255]);
            assert_eq!(px(200, 239), [255, 0, 0, 255]);
            assert_eq!(px(240, 239), [0, 0, 255, 255]);
        } else if name == "synthetic_gradient_32bpp" {
            let px = |x: usize, y: usize| -> [u8; 4] {
                let off = (y * 320 + x) * 4;
                rgba[off..off + 4].try_into().unwrap()
            };
            assert_eq!(px(123, 77), [123, 77, 123 ^ 77, 255]);
            assert_eq!(px(319, 239), [63, 239, 208, 255]);
        }
        let actual_hex = format!("{first:016x}");
        assert_eq!(
            actual_hex, expected_hex,
            "pin mismatch for {name} @ frame {target_frames}"
        );
    }
    assert_eq!(checked, 2, "expected both VI pins in pins.txt");
}
