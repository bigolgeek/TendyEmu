//! Integration tests for N64 Audio Interface (AI), 8 KiB delayed-carry DMA,
//! RSP DMA/semaphore/OSTask boundary, RSP audio HLE (ABI1 & ABI2), and integer
//! resampling to 44,100 Hz stereo (`#165`).
//!
//! All programs, command lists, and audio buffers are synthesized in code.

use tendy_n64::ai::{AI_STATUS_BUSY, AI_STATUS_FULL, AI_STATUS_FULL_BIT0, DEFAULT_SAMPLE_RATE_HZ};
use tendy_n64::rsp::{
    OS_TASK_AUDIO, OS_TASK_DMEM_OFFSET, OS_TASK_GFX, SP_STATUS_BROKE, SP_STATUS_HALT,
    SP_STATUS_SIGNAL_0, SP_STATUS_SIGNAL_1, SP_STATUS_SIGNAL_2,
};
use tendy_n64::{Bus, Cartridge, DEFAULT_RDRAM_BYTES, Machine, MiInterrupt};

const ENTRY_POINT: u32 = 0x8000_0400;

fn build_synthetic_cart(country: u8) -> Cartridge {
    let mut rom = vec![0u8; 0x1000];
    rom[0x00] = 0x80;
    rom[0x01] = 0x37;
    rom[0x02] = 0x12;
    rom[0x03] = 0x40;
    rom[0x04..0x08].copy_from_slice(&0x0000_000Fu32.to_be_bytes());
    rom[0x08..0x0C].copy_from_slice(&ENTRY_POINT.to_be_bytes());
    rom[0x0C..0x10].copy_from_slice(&0x0000_1444u32.to_be_bytes());
    rom[0x20..0x34].copy_from_slice(b"AI AUDIO TEST CART  ");
    rom[0x3B] = b'N';
    rom[0x3C..0x3E].copy_from_slice(b"AI");
    rom[0x3E] = country;
    Cartridge::new(rom).expect("synthetic cart loads")
}

fn install_idle_loop(machine: &mut Machine) {
    // BEQ r0, r0, -1; NOP
    machine
        .bus
        .write_words(ENTRY_POINT & 0x1FFF_FFFF, &[0x1000_FFFF, 0x0000_0000]);
    machine.cpu.set_pc(ENTRY_POINT as i32 as i64 as u64);
}

fn write_ostask(machine: &mut Machine, task_type: u32, data_ptr: u32, data_size: u32) {
    let base = 0x0400_0000 + OS_TASK_DMEM_OFFSET as u32;
    let mut words = [0u32; 16];
    words[0] = task_type;
    words[12] = data_ptr;
    words[13] = data_size;
    machine.bus.write_words(base, &words);
}

#[test]
fn ai_drains_44100hz_stereo() {
    let mut machine = Machine::with_rdram_size(build_synthetic_cart(b'E'), DEFAULT_RDRAM_BYTES);
    install_idle_loop(&mut machine);

    assert_eq!(machine.sample_rate(), DEFAULT_SAMPLE_RATE_HZ);

    // Fill a 4096-byte (1024 stereo samples) buffer at RDRAM 0x0010_0000 with distinct L/R waves.
    let buf_addr: u32 = 0x0010_0000;
    let stereo_frames = 1024usize;
    for i in 0..stereo_frames {
        let l: i16 = if (i / 16) % 2 == 0 { 12_000 } else { -12_000 };
        let r: i16 = if (i / 8) % 2 == 0 { 6_000 } else { -6_000 };
        let word = ((u32::from(l as u16)) << 16) | u32::from(r as u16);
        machine.bus.write_u32(buf_addr + (i as u32) * 4, word);
    }

    // Configure AI at ~32 kHz (DACRATE = 1520 on NTSC) to exercise resampling up to 44,100 Hz.
    machine.bus.write_u32(0x0450_0010, 1520); // AI_DACRATE
    machine.bus.write_u32(0x0450_0014, 15); // AI_BITRATE
    machine.bus.write_u32(0x0450_0008, 1); // AI_CONTROL: DMA enable
    machine.bus.write_u32(0x0450_0000, buf_addr); // AI_DRAM_ADDR
    machine
        .bus
        .write_u32(0x0450_0004, (stereo_frames * 4) as u32); // AI_LEN

    // Run one NTSC frame (1,562,500 CPU cycles = 1/60 s -> 735 stereo frames at 44,100 Hz).
    machine.run_frame();

    let mut out = vec![0.0f32; 2048];
    let drained = machine.drain_audio(&mut out);
    assert_eq!(drained, 735);

    let mut left_max = 0.0f32;
    let mut right_max = 0.0f32;
    let mut channels_differ = false;
    for frame in 0..drained {
        let l = out[frame * 2];
        let r = out[frame * 2 + 1];
        left_max = left_max.max(l.abs());
        right_max = right_max.max(r.abs());
        if (l - r).abs() > 0.05 {
            channels_differ = true;
        }
    }
    assert!(
        left_max > 0.25,
        "expected audible left channel, got {left_max}"
    );
    assert!(
        right_max > 0.10,
        "expected audible right channel, got {right_max}"
    );
    assert!(channels_differ, "expected distinct stereo L/R channels");

    // Switching output rate via set_sample_rate(48_000) yields 800 stereo frames per 60 Hz frame.
    machine.set_sample_rate(48_000);
    assert_eq!(machine.sample_rate(), 48_000);
    machine.run_frame();
    let mut out48 = vec![0.0f32; 2048];
    let drained48 = machine.drain_audio(&mut out48);
    assert_eq!(drained48, 800);

    // PAL machine uses PAL VI clock and 50 Hz frame timing (882 stereo frames at 44,100 Hz).
    let mut pal = Machine::with_rdram_size(build_synthetic_cart(b'P'), DEFAULT_RDRAM_BYTES);
    install_idle_loop(&mut pal);
    pal.bus.write_u32(0x0450_0010, 1125); // ~44.1 kHz on PAL VI clock
    pal.run_frame();
    let mut pal_out = vec![0.0f32; 2048];
    assert_eq!(pal.drain_audio(&mut pal_out), 882);
}

#[test]
fn ai_8kib_page_boundary_delayed_carry() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Place marker samples at 0x0000_1FF8 (8 bytes ending right on 0x0000_2000 boundary),
    // at 0x0001_0000 (wrong if carry wasn't applied), and 0x0001_2000 (expected after +0x2000).
    machine.bus.write_u32(0x0000_1FF8, 0x1111_2222);
    machine.bus.write_u32(0x0000_1FFC, 0x1111_2222);

    machine.bus.write_u32(0x0001_0000, 0x7001_7002);
    machine.bus.write_u32(0x0001_0004, 0x7001_7002);

    machine.bus.write_u32(0x0001_2000, 0x3333_4444);
    machine.bus.write_u32(0x0001_2004, 0x3333_4444);

    // Set DACRATE so AI steps quickly (e.g. DACRATE = 199 -> ~243 kHz).
    machine.bus.write_u32(0x0450_0010, 199);
    machine.bus.write_u32(0x0450_0008, 1); // DMA enable
    machine.set_sample_rate(243_409);

    // Buffer 1: 8 bytes ending exactly at 0x0000_2000.
    machine.bus.write_u32(0x0450_0000, 0x0000_1FF8);
    machine.bus.write_u32(0x0450_0004, 8);

    // Buffer 2: 8 bytes queued at 0x0001_0000; delayed carry must shift it to 0x0001_2000.
    machine.bus.write_u32(0x0450_0000, 0x0001_0000);
    machine.bus.write_u32(0x0450_0004, 8);

    // Advance enough cycles to drain both 8-byte (2+2 sample) buffers.
    machine.bus.tick(5_000);
    assert!(!machine.bus.ai.is_busy());

    let mut samples = [0i16; 64];
    let n = machine.drain_audio_i16(&mut samples);
    assert!(n >= 4);

    let saw_carry_sample = samples[..n * 2]
        .as_chunks::<2>()
        .0
        .iter()
        .any(|lr| lr[0] == 0x3333 && lr[1] == 0x4444);
    let saw_uncarried_sample = samples[..n * 2]
        .as_chunks::<2>()
        .0
        .iter()
        .any(|lr| lr[0] == 0x7001 && lr[1] == 0x7002);

    assert!(
        saw_carry_sample,
        "expected delayed carry to read from 0x0001_2000; samples={:?}",
        &samples[..n * 2]
    );
    assert!(
        !saw_uncarried_sample,
        "should not read from uncarried 0x0001_0000"
    );

    // Also verify a single 16-byte transfer crossing 0x0000_2000 reads contiguously without skip.
    machine.bus.ai.reset();
    machine.bus.write_u32(0x0450_0010, 199);
    machine.bus.write_u32(0x0450_0008, 1);
    machine.bus.write_u32(0x0000_1FF8, 0x0100_0200);
    machine.bus.write_u32(0x0000_1FFC, 0x0100_0200);
    machine.bus.write_u32(0x0000_2000, 0x0300_0400);
    machine.bus.write_u32(0x0000_2004, 0x0300_0400);
    machine.bus.write_u32(0x0450_0000, 0x0000_1FF8);
    machine.bus.write_u32(0x0450_0004, 16);
    machine.bus.tick(5_000);
    assert!(!machine.bus.ai.dma_carry());

    let mut cross = [0i16; 64];
    let cn = machine.drain_audio_i16(&mut cross);
    assert!(
        cross[..cn * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .any(|lr| lr[0] == 0x0300)
    );
}

#[test]
fn ai_fifo_full_busy_and_interrupt() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);
    machine.bus.write_u32(0x0450_0010, 199); // DACRATE
    machine.bus.write_u32(0x0450_0008, 1); // DMA enable

    assert_eq!(machine.bus.read_u32(0x0450_000C), 0);
    assert_eq!(machine.bus.read_u32(0x0450_0004), 0);
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Ai as u8), 0);

    // Queue transfer 1: AI_BUSY set, AI_FULL clear, MI_INTERRUPT.AI raised immediately.
    machine.bus.write_u32(0x0450_0000, 0x0002_0000);
    machine.bus.write_u32(0x0450_0004, 16);
    assert_eq!(machine.bus.read_u32(0x0450_000C), AI_STATUS_BUSY);
    assert_eq!(machine.bus.read_u32(0x0450_0004), 16);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Ai as u8), 0);

    // Acknowledge AI interrupt by writing to AI_STATUS (0x0450_000C).
    machine.bus.write_u32(0x0450_000C, 0);
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Ai as u8), 0);

    // Queue transfer 2: AI_BUSY and AI_FULL (bits 31, 30, 0) become set; no new IRQ yet.
    machine.bus.write_u32(0x0450_0000, 0x0002_1000);
    machine.bus.write_u32(0x0450_0004, 24);
    assert_eq!(
        machine.bus.read_u32(0x0450_000C),
        AI_STATUS_BUSY | AI_STATUS_FULL | AI_STATUS_FULL_BIT0
    );
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Ai as u8), 0);

    // Queue transfer 3 while FIFO is full: ignored, active length stays 16.
    machine.bus.write_u32(0x0450_0000, 0x0002_2000);
    machine.bus.write_u32(0x0450_0004, 64);
    assert_eq!(machine.bus.read_u32(0x0450_0004), 16);

    // Tick enough for transfer 1 (4 stereo samples at ~243 kHz -> ~1540 CPU cycles) to complete.
    machine.bus.tick(2_000);
    // Transfer 2 should now be active: AI_FULL clear, AI_BUSY set, AI IRQ raised again.
    assert_eq!(machine.bus.read_u32(0x0450_000C), AI_STATUS_BUSY);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Ai as u8), 0);

    // Tick enough for transfer 2 to finish.
    machine.bus.tick(5_000);
    assert_eq!(machine.bus.read_u32(0x0450_000C), 0);
    assert_eq!(machine.bus.read_u32(0x0450_0004), 0);
}

#[test]
fn rsp_dma_and_semaphore() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Semaphore: first read returns 0 and acquires (sets 1); second read returns 1; write clears.
    assert_eq!(machine.bus.read_u32(0x0404_001C), 0);
    assert_eq!(machine.bus.read_u32(0x0404_001C), 1);
    machine.bus.write_u32(0x0404_001C, 0);
    assert_eq!(machine.bus.read_u32(0x0404_001C), 0);

    // Prepare 32 bytes in RDRAM (2 rows of 16 bytes separated by a 16-byte skip).
    let src_ram: u32 = 0x0005_0000;
    for i in 0..4u32 {
        machine.bus.write_u32(src_ram + i * 4, 0xA000_0000 + i);
        machine.bus.write_u32(src_ram + 32 + i * 4, 0xB000_0000 + i);
    }

    // DMA RDRAM -> IMEM (0x1000 bit set in SP_MEM_ADDR): 2 rows of 16 bytes, skip = 16.
    machine.bus.write_u32(0x0404_0000, 0x1000); // IMEM offset 0
    machine.bus.write_u32(0x0404_0004, src_ram);
    let dma_len = 15 | (1 << 12) | (16 << 20); // row_len=16, rows=2, skip=16
    machine.bus.write_u32(0x0404_0008, dma_len); // SP_RD_LEN

    assert_eq!(machine.bus.read_u32(0x0400_1000), 0xA000_0000);
    assert_eq!(machine.bus.read_u32(0x0400_100C), 0xA000_0003);
    assert_eq!(machine.bus.read_u32(0x0400_1010), 0xB000_0000);
    assert_eq!(machine.bus.read_u32(0x0400_101C), 0xB000_0003);

    // DMA IMEM -> RDRAM clears RDRAM's 9th hidden bit and writes exact bytes.
    let dst_ram: u32 = 0x0006_0000;
    machine.bus.rdram.set_hidden_bit(dst_ram, true);
    assert!(machine.bus.rdram.hidden_bit(dst_ram));
    machine.bus.write_u32(0x0404_0000, 0x1000);
    machine.bus.write_u32(0x0404_0004, dst_ram);
    machine.bus.write_u32(0x0404_000C, 31); // SP_WR_LEN: 32 bytes
    assert!(!machine.bus.rdram.hidden_bit(dst_ram));
    assert_eq!(machine.bus.read_u32(dst_ram), 0xA000_0000);
    assert_eq!(machine.bus.read_u32(dst_ram + 16), 0xB000_0000);
}

#[test]
fn audio_hle_synthetic_abi1_and_abi2_tasks() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Synthetic ABI1 command list in RDRAM at 0x0008_0000:
    // 1. A_SEGMENT(seg=1, base=0x0009_0000)
    // 2. A_CLEARBUFF(dmem=0x0200, len=64)
    // 3. A_SETBUFF(in=0x0000, out=0x0200, count=32)  (16 mono samples = 32 bytes)
    // 4. A_LOADBUFF(seg1 + 0x0000)                    -> loads L mono samples to DMEM 0x0000
    // 5. A_MIXER(gain=0x4000 (+0.5), in=0x0000, out=0x0200) -> adds 0.5 * L to DMEM 0x0200
    // 6. A_SETBUFF(in=0x0080, out=0x0300, count=32)
    // 7. A_LOADBUFF(seg1 + 0x0100)                    -> loads R mono samples to DMEM 0x0080
    // 8. A_RESAMPLE(A_INIT, pitch=0x8000 (1.0x), state=0) -> resamples 0x0080 to 0x0300
    // 9. A_SETBUFF(in=0, out=0x0400, count=32)
    // 10. A_INTERLEAVE(left=0x0200, right=0x0300)     -> writes 64 stereo bytes to DMEM 0x0400
    // 11. A_SETBUFF(in=0, out=0x0400, count=64)
    // 12. A_SAVEBUFF(seg1 + 0x0200)                   -> saves 64 stereo bytes to 0x0009_0200
    let left_in_addr: u32 = 0x0009_0000;
    let right_in_addr: u32 = 0x0009_0100;
    let stereo_out_addr: u32 = 0x0009_0200;

    for i in 0..16u32 {
        machine.bus.rdram.write_u16(left_in_addr + i * 2, 0x4000); // +16384
        machine.bus.rdram.write_u16(right_in_addr + i * 2, 0x2000); // +8192
    }

    const fn cmd_setbuff(flags: u32, in_buf: u32, out_buf: u32, count: u32) -> (u32, u32) {
        (
            (0x08 << 24) | (flags << 16) | in_buf,
            (out_buf << 16) | count,
        )
    }
    const fn cmd_mixer(gain: u32, in_buf: u32, out_buf: u32) -> (u32, u32) {
        ((0x0C << 24) | gain, (in_buf << 16) | out_buf)
    }

    let cmds: &[(u32, u32)] = &[
        (0x07 << 24, (1 << 24) | 0x0009_0000),     // A_SEGMENT
        ((0x02 << 24) | 0x0200, 64),               // A_CLEARBUFF
        cmd_setbuff(0, 0x0000, 0x0200, 32),        // A_SETBUFF
        (0x04 << 24, 0x0100_0000),                 // A_LOADBUFF
        cmd_mixer(0x4000, 0x0000, 0x0200),         // A_MIXER (gain = 0.5)
        cmd_setbuff(0, 0x0080, 0x0300, 32),        // A_SETBUFF
        (0x04 << 24, 0x0100_0100),                 // A_LOADBUFF
        ((0x05 << 24) | (0x01 << 16) | 0x8000, 0), // A_RESAMPLE (A_INIT, 1.0x)
        cmd_setbuff(0, 0x0000, 0x0400, 32),        // A_SETBUFF
        (0x0D << 24, (0x0200 << 16) | 0x0300),     // A_INTERLEAVE
        cmd_setbuff(0, 0x0000, 0x0400, 64),        // A_SETBUFF
        (0x06 << 24, 0x0100_0200),                 // A_SAVEBUFF
    ];

    let list_addr: u32 = 0x0008_0000;
    for (i, &(w0, w1)) in cmds.iter().enumerate() {
        machine.bus.write_u32(list_addr + (i as u32) * 8, w0);
        machine.bus.write_u32(list_addr + (i as u32) * 8 + 4, w1);
    }

    write_ostask(
        &mut machine,
        OS_TASK_AUDIO,
        list_addr,
        (cmds.len() * 8) as u32,
    );
    // Clear HALT (bit 0) and BROKE (bit 2) to start RSP task.
    machine.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));

    let status = machine.bus.read_u32(0x0404_0010);
    assert_ne!(status & SP_STATUS_HALT, 0);
    assert_ne!(status & SP_STATUS_BROKE, 0);
    assert_ne!(status & SP_STATUS_SIGNAL_2, 0);
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);

    // 16384 * 0.5 = 8192 (0x2000) in L; R passes through 8192 (0x2000) from resample after 4-sample zero history.
    let first_l = machine.bus.rdram.read_u16(stereo_out_addr) as i16;
    assert_eq!(first_l, 8192);
    // Sample 4 (after 4-sample zero history in A_RESAMPLE A_INIT) has right = 8192.
    let fourth_r = machine.bus.rdram.read_u16(stereo_out_addr + 4 * 4 + 2) as i16;
    assert_eq!(fourth_r, 8192);

    // Clear SP interrupt and test ABI2 (A_LOADBUFF2, A_ADDMIXER, A_SAVEBUFF2).
    machine.bus.write_u32(0x0404_0010, 1 << 3);
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);

    let abi2_in: u32 = 0x000A_0000;
    let abi2_out: u32 = 0x000A_0100;
    for i in 0..8u32 {
        machine.bus.rdram.write_u16(abi2_in + i * 2, 1000);
    }
    let abi2_cmds: &[(u32, u32)] = &[
        ((0x13 << 24) | (16 << 12) | 0x0100, abi2_in), // A_LOADBUFF2 -> DMEM 0x0100
        ((0x02 << 24) | 0x0200, 16),                   // A_CLEARBUFF2 -> DMEM 0x0200
        ((0x04 << 24) | (16 << 12), (0x0100 << 16) | 0x0200), // A_ADDMIXER
        ((0x14 << 24) | (16 << 12) | 0x0200, abi2_out), // A_SAVEBUFF2 -> RDRAM
    ];
    let abi2_list: u32 = 0x000A_1000;
    for (i, &(w0, w1)) in abi2_cmds.iter().enumerate() {
        machine.bus.write_u32(abi2_list + (i as u32) * 8, w0);
        machine.bus.write_u32(abi2_list + (i as u32) * 8 + 4, w1);
    }
    write_ostask(
        &mut machine,
        OS_TASK_AUDIO,
        abi2_list,
        (abi2_cmds.len() * 8) as u32,
    );
    machine.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));
    assert_ne!(machine.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);
    assert_eq!(machine.bus.rdram.read_u16(abi2_out) as i16, 1000);
}

#[test]
fn audio_hle_adpcm_and_envmixer() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Codebook entry 0: identity-like predictor (v0 = 0, v1 = 0) so decoded samples come purely
    // from residuals: residual[i] << 11 >> 11 = nibble << shift.
    let table_addr: u32 = 0x000B_0000;
    // 1 predictor = 32 bytes (zeroed by default).

    // 1 ADPCM frame = 9 bytes -> 16 samples (32 bytes):
    // header = 0x40 (shift = 4, predictor = 0); nibbles = +1, -1 repeated.
    let adpcm_in: u32 = 0x000B_0100;
    machine.bus.rdram.write_u8(adpcm_in, 0x40);
    for i in 1..9u32 {
        machine.bus.rdram.write_u8(adpcm_in + i, 0x1F); // hi=+1, lo=-1
    }

    let dry_l_out: u32 = 0x000B_0200;
    let dry_r_out: u32 = 0x000B_0300;
    let state_adpcm: u32 = 0x000B_0400;
    let state_env: u32 = 0x000B_0500;

    const fn cmd_setbuff(flags: u32, in_buf: u32, out_buf: u32, count: u32) -> (u32, u32) {
        (
            (0x08 << 24) | (flags << 16) | in_buf,
            (out_buf << 16) | count,
        )
    }

    let cmds: &[(u32, u32)] = &[
        ((0x0B << 24) | 32, table_addr),            // A_LOADADPCM (32 bytes)
        cmd_setbuff(0, 0x0000, 0x0100, 16),         // A_SETBUFF (load 16 bytes)
        (0x04 << 24, adpcm_in),                     // A_LOADBUFF
        cmd_setbuff(0, 0x0000, 0x0100, 32),         // A_SETBUFF (out=0x0100, 32 bytes)
        ((0x01 << 24) | (0x01 << 16), state_adpcm), // A_ADPCM (A_INIT)
        ((0x02 << 24) | 0x0200, 32),                // A_CLEARBUFF dry L
        ((0x02 << 24) | 0x0280, 32),                // A_CLEARBUFF dry R
        cmd_setbuff(0, 0x0100, 0x0200, 32),         // A_SETBUFF (in=0x0100, out=0x0200, 32 bytes)
        cmd_setbuff(0x08, 0x0280, 0x0300, 0x0380),  // A_SETBUFF (A_AUX: aux1=0x0280)
        ((0x09 << 24) | (0x06 << 16) | 0x7FFF, 0),  // A_SETVOL (A_VOL | A_LEFT, 0x7FFF)
        ((0x09 << 24) | (0x04 << 16) | 0x4000, 0),  // A_SETVOL (A_VOL | A_RIGHT, 0x4000)
        ((0x09 << 24) | (0x08 << 16) | 0x7FFF, 0),  // A_SETVOL (A_AUX dry=0x7FFF, wet=0)
        ((0x03 << 24) | (0x01 << 16), state_env),   // A_ENVMIXER (A_INIT)
        cmd_setbuff(0, 0x0000, 0x0200, 32),         // A_SETBUFF (out=0x0200, 32 bytes)
        (0x06 << 24, dry_l_out),                    // A_SAVEBUFF dry L
        cmd_setbuff(0, 0x0000, 0x0280, 32),         // A_SETBUFF (out=0x0280, 32 bytes)
        (0x06 << 24, dry_r_out),                    // A_SAVEBUFF dry R
    ];

    let list_addr: u32 = 0x000B_1000;
    for (i, &(w0, w1)) in cmds.iter().enumerate() {
        machine.bus.write_u32(list_addr + (i as u32) * 8, w0);
        machine.bus.write_u32(list_addr + (i as u32) * 8 + 4, w1);
    }

    write_ostask(
        &mut machine,
        OS_TASK_AUDIO,
        list_addr,
        (cmds.len() * 8) as u32,
    );
    machine.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));

    // Sample 0 = +16 (+1 << 4), Sample 1 = -16 (-1 << 4).
    // With dry_l ~= 1.0 (0x7FFF) and dry_r ~= 0.5 (0x4000):
    assert_eq!(machine.bus.rdram.read_u16(dry_l_out) as i16, 16);
    assert_eq!(machine.bus.rdram.read_u16(dry_l_out + 2) as i16, -16);
    assert_eq!(machine.bus.rdram.read_u16(dry_r_out) as i16, 8);
    assert_eq!(machine.bus.rdram.read_u16(dry_r_out + 2) as i16, -8);
}

#[test]
fn graphics_task_completes_and_raises_sp_interrupt() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);

    write_ostask(&mut machine, OS_TASK_GFX, 0x0010_0000, 64);
    assert_eq!(machine.bus.mi.interrupt & (MiInterrupt::Sp as u8), 0);

    // Clear HALT (bit 0) to start the graphics task (left for #166).
    machine.bus.write_u32(0x0404_0010, 1 << 0);

    let status = machine.bus.read_u32(0x0404_0010);
    assert_ne!(status & SP_STATUS_HALT, 0);
    assert_ne!(status & SP_STATUS_BROKE, 0);
    assert_ne!(status & SP_STATUS_SIGNAL_2, 0);
    assert_ne!(
        machine.bus.mi.interrupt & (MiInterrupt::Sp as u8),
        0,
        "graphics task stub must raise MI_INTERRUPT.SP so games do not hang"
    );
}

#[test]
fn rsp_task_completion_sets_taskdone_signal2_not_yield_signal0() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);
    write_ostask(&mut machine, OS_TASK_GFX, 0x0010_0000, 64);
    machine.bus.write_u32(0x0404_0010, 1 << 0); // clear HALT

    let status = machine.bus.read_u32(0x0404_0010);
    // Libultra SP ISR checks `SP_STATUS & (YIELDED | TASKDONE)` (`0x0300` = SIGNAL_1 | SIGNAL_2).
    assert_eq!(
        status & SP_STATUS_SIGNAL_0,
        0,
        "SIGNAL_0 (YIELD) must stay clear"
    );
    assert_eq!(
        status & SP_STATUS_SIGNAL_1,
        0,
        "SIGNAL_1 (YIELDED) must stay clear"
    );
    assert_ne!(
        status & SP_STATUS_SIGNAL_2,
        0,
        "SIGNAL_2 (TASKDONE) must be set"
    );
}

#[test]
fn audio_hle_naudio_adpcm_uses_w0_state_and_preserves_w1_target() {
    let mut machine = Machine::blank(DEFAULT_RDRAM_BYTES);

    // Codebook entry 0: zero predictors so decoded samples equal nibble << shift.
    let table_addr: u32 = 0x000B_0000;
    let adpcm_in: u32 = 0x000B_0100;
    machine.bus.rdram.write_u8(adpcm_in, 0x40); // shift=4, pred=0
    for i in 1..9u32 {
        machine.bus.rdram.write_u8(adpcm_in + i, 0x1F); // +1, -1
    }

    // Put bit 16 = 1 in state_addr (0x000B_0400 -> byte 0x0B has bit 0 set), matching real
    // n_audio addresses: if misidentified as ABI1, A_ADPCM treats `w1 & 0x00FF_FFFF` as a
    // segmented RDRAM state address and overwrites the canary below with zeroes.
    let state_adpcm: u32 = 0x000B_0400;
    let out_addr: u32 = 0x000B_0500;
    let w1_adpcm: u32 = (1 << 28) | (32 << 16) | 0x0170; // A_INIT, count=32, in=0, out=0x0170
    let canary_addr: u32 = w1_adpcm & 0x00FF_FFFF;
    machine.bus.rdram.write_u32(canary_addr, 0xCAFE_BABE);

    let cmds: &[(u32, u32)] = &[
        ((0x0B << 24) | 32, table_addr),                // n_aLoadADPCM
        ((0x04 << 24) | (16 << 12), adpcm_in),          // n_aLoadBuffer (16B -> DMEM 0x04F0)
        ((0x01 << 24) | state_adpcm, w1_adpcm),         // n_aADPCMdec (w0=state, out=0x0170+0x4F0)
        ((0x06 << 24) | (32 << 12) | 0x0170, out_addr), // n_aSaveBuffer (32B from 0x0170+0x4F0)
    ];

    let list_addr: u32 = 0x000B_1000;
    for (i, &(w0, w1)) in cmds.iter().enumerate() {
        machine.bus.write_u32(list_addr + (i as u32) * 8, w0);
        machine.bus.write_u32(list_addr + (i as u32) * 8 + 4, w1);
    }

    write_ostask(
        &mut machine,
        OS_TASK_AUDIO,
        list_addr,
        (cmds.len() * 8) as u32,
    );
    machine.bus.write_u32(0x0404_0010, (1 << 0) | (1 << 2));

    assert_eq!(
        machine.bus.rdram.read_u32(canary_addr),
        0xCAFE_BABE,
        "n_audio ADPCM must not treat w1 as an RDRAM state address"
    );
    assert_eq!(machine.bus.rdram.read_u16(out_addr) as i16, 16);
    assert_eq!(machine.bus.rdram.read_u16(out_addr + 2) as i16, -16);
    assert_eq!(machine.bus.rdram.read_u16(state_adpcm + 30) as i16, -16);
}
