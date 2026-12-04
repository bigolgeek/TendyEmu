//! RSP HLE for N64 JPEG decompression tasks (`M_NJPEGTASK`, `OSTask.type == 4`).
//!
//! Public documentation sources:
//! - Nintendo 64 Programming Manual Ch. 25, "JPEG Microcode" (`ultra64.ca`)
//! - n64brew, "Reality Signal Processor/Vector Unit" (`VMULF`/`VMACF`/`VMUDM`/`VMUDH`/`VMUDN`)
//!
//! All arithmetic is strictly integer / fixed-point (`i16`/`i32`/`i64`), matching the RSP
//! vector unit with zero floating-point operations.

use crate::rdram::Rdram;

use super::OsTask;

/// `OSTask.type` value for N64 JPEG tasks (`M_NJPEGTASK`, `ultra64.ca` Programming Manual Ch. 25).
pub const OS_TASK_NJPEG: u32 = 4;

/// 8x8 zigzag-to-transposed-matrix (`u * 8 + v`) index map matching the RSP `SSV` scatter pass.
#[rustfmt::skip]
const UNZIGZAG_TRANSPOSED: [usize; 64] = [
     0,  8,  1,  2,  9, 16, 24, 17,
    10,  3,  4, 11, 18, 25, 32, 40,
    33, 26, 19, 12,  5,  6, 13, 20,
    27, 34, 41, 48, 56, 49, 42, 35,
    28, 21, 14,  7, 15, 22, 29, 36,
    43, 50, 57, 58, 51, 44, 37, 30,
    23, 31, 38, 45, 52, 59, 60, 53,
    46, 39, 47, 54, 61, 62, 55, 63,
];

// RSP 1D IDCT cosine constants in `s0.15` (`round(32768 * cos(k * pi / 16))`).
const C1: i32 = 32138; // 0x7D8A: cos(1*pi/16)
const C2: i32 = 30274; // 0x7642: cos(2*pi/16)
const C3: i32 = 27246; // 0x6A6E: cos(3*pi/16)
const C4: i32 = 23170; // 0x5A82: cos(4*pi/16) = 1/sqrt(2)
const C5: i32 = 18205; // 0x471D: cos(5*pi/16)
const C6: i32 = 12540; // 0x30FC: cos(6*pi/16)
const C7: i32 = 6393; // 0x18F9: cos(7*pi/16)

// YCbCr -> RGB fractional multipliers (`u0.16`, used with signed `VMUDM`).
const KR_FRAC: i64 = 0x670A; // +1.4025 - 1.0
const KG_U: i64 = 0x5824; // 0.3443
const KG_V: i64 = 0xB6E3; // 0.7144
const KB_FRAC: i64 = 0xC5E3; // +1.7730 - 1.0

/// Returns `true` when `task` carries a valid `M_NJPEGTASK` parameter block within RDRAM bounds.
pub fn is_supported_jpeg_task(task: &OsTask, rdram: &Rdram) -> bool {
    let dptr = task.data_ptr & 0x00FF_FFFF;
    if task.data_ptr == 0 || task.data_size < 24 || (dptr as usize).saturating_add(24) > rdram.len()
    {
        return false;
    }
    let buf_base = rdram.dma_read_u32(dptr) & 0x00FF_FFFF;
    let mbs = rdram.dma_read_u32(dptr + 4);
    let qy_addr = rdram.dma_read_u32(dptr + 12) & 0x00FF_FFFF;
    let qu_addr = rdram.dma_read_u32(dptr + 16) & 0x00FF_FFFF;
    let qv_addr = rdram.dma_read_u32(dptr + 20) & 0x00FF_FFFF;
    if mbs == 0 || (buf_base as usize) >= rdram.len() {
        return false;
    }
    let rdram_len = rdram.len();
    [qy_addr, qu_addr, qv_addr]
        .into_iter()
        .all(|addr| (addr as usize).saturating_add(128) <= rdram_len)
}

/// Executes an `M_NJPEGTASK` (`OSTask.type == 4`) decompression task in RDRAM.
///
/// Reads `buffer`, `mbs`, `mode`, and `(qTableY, qTableU, qTableV)` from `task.data_ptr`
/// (24+ bytes), dequantizes and un-zigzags each 8x8 DCT sub-block, runs the 2D RSP IDCT,
/// and writes decoded 16-bit RGBA5551 pixels back to `buffer` in place (`16x16` when
/// `mode > 0`, `16x8` when `mode == 0`).
pub fn run_jpeg_task(task: &OsTask, rdram: &mut Rdram) {
    let dptr = task.data_ptr & 0x00FF_FFFF;
    if (dptr as usize).saturating_add(24) > rdram.len() || task.data_size < 24 {
        return;
    }

    let buf_base = rdram.dma_read_u32(dptr) & 0x00FF_FFFF;
    let mbs = rdram.dma_read_u32(dptr + 4);
    let mode = rdram.dma_read_u32(dptr + 8);
    let qy_addr = rdram.dma_read_u32(dptr + 12) & 0x00FF_FFFF;
    let qu_addr = rdram.dma_read_u32(dptr + 16) & 0x00FF_FFFF;
    let qv_addr = rdram.dma_read_u32(dptr + 20) & 0x00FF_FFFF;

    if mbs == 0 {
        return;
    }

    let rdram_len = rdram.len();
    for addr in [qy_addr, qu_addr, qv_addr] {
        if (addr as usize).saturating_add(128) > rdram_len {
            return;
        }
    }

    let qy = read_qtable(rdram, qy_addr);
    let qu = read_qtable(rdram, qu_addr);
    let qv = read_qtable(rdram, qv_addr);

    let is_420 = mode > 0;
    let in_bytes: u32 = if is_420 { 768 } else { 512 };
    let num_y = if is_420 { 4 } else { 2 };

    let mut cur = buf_base;
    for _ in 0..mbs {
        if (cur as usize).saturating_add(in_bytes as usize) > rdram_len {
            break;
        }

        let mut blocks = [[0i16; 64]; 6];
        for (b, block) in blocks.iter_mut().enumerate().take(num_y) {
            decode_block(rdram, cur.wrapping_add((b as u32) * 128), &qy, block);
        }
        decode_block(
            rdram,
            cur.wrapping_add((num_y as u32) * 128),
            &qu,
            &mut blocks[4],
        );
        decode_block(
            rdram,
            cur.wrapping_add(((num_y + 1) as u32) * 128),
            &qv,
            &mut blocks[5],
        );

        let mut out_rgba = [0u16; 256];
        if is_420 {
            ycbcr420_to_rgba5551(
                [&blocks[0], &blocks[1], &blocks[2], &blocks[3]],
                &blocks[4],
                &blocks[5],
                &mut out_rgba,
            );
            for (i, &px) in out_rgba.iter().enumerate() {
                rdram.dma_write_u16(cur.wrapping_add((i as u32) * 2), px);
            }
        } else {
            ycbcr422_to_rgba5551(
                &blocks[0],
                &blocks[1],
                &blocks[4],
                &blocks[5],
                &mut out_rgba[..128],
            );
            for (i, &px) in out_rgba[..128].iter().enumerate() {
                rdram.dma_write_u16(cur.wrapping_add((i as u32) * 2), px);
            }
        }
        cur = cur.wrapping_add(in_bytes);
    }
}

fn read_qtable(rdram: &Rdram, addr: u32) -> [i16; 64] {
    let mut q = [0i16; 64];
    for (i, entry) in q.iter_mut().enumerate() {
        *entry = rdram.dma_read_u16(addr.wrapping_add((i as u32) * 2)) as i16;
    }
    q
}

#[inline]
const fn clamp_i16(v: i32) -> i16 {
    if v < -32768 {
        -32768
    } else if v > 32767 {
        32767
    } else {
        v as i16
    }
}

#[inline]
const fn vmulf_acc(a: i16, b: i32) -> i64 {
    (a as i64) * (b as i64) * 2 + 0x8000
}

#[inline]
const fn vmacf_acc(acc: i64, a: i16, b: i32) -> i64 {
    acc + (a as i64) * (b as i64) * 2
}

#[inline]
const fn acc_to_i16(acc: i64) -> i16 {
    let hi = acc >> 16;
    if hi < -32768 {
        -32768
    } else if hi > 32767 {
        32767
    } else {
        hi as i16
    }
}

#[inline]
const fn vmudm_u16(vs: i16, vt_u16: i64) -> i16 {
    let hi = ((vs as i64) * vt_u16) >> 16;
    if hi < -32768 {
        -32768
    } else if hi > 32767 {
        32767
    } else {
        hi as i16
    }
}

/// Dequantizes, un-zigzags, and performs the 2D IDCT on one 8x8 DCT block.
fn decode_block(rdram: &Rdram, addr: u32, qtable: &[i16; 64], out: &mut [i16; 64]) {
    let mut temp = [0i16; 64];
    for (i, &q) in qtable.iter().enumerate() {
        let coeff = rdram.dma_read_u16(addr.wrapping_add((i as u32) * 2)) as i16;
        let deq = clamp_i16(i32::from(coeff) * i32::from(q));
        let scaled = (i32::from(deq) * 16) as i16;
        temp[UNZIGZAG_TRANSPOSED[i]] = scaled;
    }

    // Pass 1: 1D IDCT across rows `0..8` (which hold frequency `u`), storing transposed `(v, x)`.
    let mut transposed = [0i16; 64];
    for col in 0..8 {
        let x0 = temp[col];
        let x1 = temp[8 + col];
        let x2 = temp[16 + col];
        let x3 = temp[24 + col];
        let x4 = temp[32 + col];
        let x5 = temp[40 + col];
        let x6 = temp[48 + col];
        let x7 = temp[56 + col];

        let y = idct_1d([x0, x1, x2, x3, x4, x5, x6, x7], false);
        for (row, &val) in y.iter().enumerate() {
            transposed[col * 8 + row] = val;
        }
    }

    // Pass 2: 1D IDCT across rows `0..8` of `transposed` (which hold `v`), scaling by `1/4`.
    for col in 0..8 {
        let x = [
            transposed[col],
            transposed[8 + col],
            transposed[16 + col],
            transposed[24 + col],
            transposed[32 + col],
            transposed[40 + col],
            transposed[48 + col],
            transposed[56 + col],
        ];
        let y = idct_1d(x, true);
        for (row, &val) in y.iter().enumerate() {
            out[row * 8 + col] = val;
        }
    }
}

#[inline]
fn idct_1d(x: [i16; 8], scale_quarter: bool) -> [i16; 8] {
    let v10 = acc_to_i16(vmacf_acc(vmulf_acc(x[3], C3), x[5], C5));
    let v11 = acc_to_i16(vmacf_acc(vmulf_acc(x[7], C7), x[1], C1));
    let v8 = acc_to_i16(vmacf_acc(vmulf_acc(x[1], C7), x[7], -C1));
    let v9 = acc_to_i16(vmacf_acc(vmulf_acc(x[5], C3), x[3], -C5));
    let v6 = acc_to_i16(vmacf_acc(vmulf_acc(x[0], C4), x[4], -C4));

    let v5 = clamp_i16(i32::from(v11) - i32::from(v10));
    let v4 = clamp_i16(i32::from(v8) - i32::from(v9));
    let v12 = clamp_i16(i32::from(v8) + i32::from(v9));
    let v15 = clamp_i16(i32::from(v11) + i32::from(v10));

    let v13 = acc_to_i16(vmacf_acc(vmulf_acc(v5, C4), v4, -C4));
    let v14 = acc_to_i16(vmacf_acc(vmulf_acc(v5, C4), v4, C4));

    let v4_even = acc_to_i16(vmacf_acc(vmulf_acc(x[0], C4), x[4], C4));
    let v5_even = acc_to_i16(vmacf_acc(vmulf_acc(x[6], C6), x[2], C2));
    let v7_even = acc_to_i16(vmacf_acc(vmulf_acc(x[2], C6), x[6], -C2));

    let v8_even = clamp_i16(i32::from(v4_even) + i32::from(v5_even));
    let v11_even = clamp_i16(i32::from(v4_even) - i32::from(v5_even));
    let v9_even = clamp_i16(i32::from(v6) + i32::from(v7_even));
    let v10_even = clamp_i16(i32::from(v6) - i32::from(v7_even));

    if !scale_quarter {
        [
            clamp_i16(i32::from(v8_even) + i32::from(v15)),
            clamp_i16(i32::from(v9_even) + i32::from(v14)),
            clamp_i16(i32::from(v10_even) + i32::from(v13)),
            clamp_i16(i32::from(v11_even) + i32::from(v12)),
            clamp_i16(i32::from(v11_even) - i32::from(v12)),
            clamp_i16(i32::from(v10_even) - i32::from(v13)),
            clamp_i16(i32::from(v9_even) - i32::from(v14)),
            clamp_i16(i32::from(v8_even) - i32::from(v15)),
        ]
    } else {
        const QTR: i32 = 0x2000;
        const NEG_HALF: i32 = -0x4000;
        let pair = |even: i16, odd: i16| -> (i16, i16) {
            let acc_plus = vmacf_acc(vmulf_acc(even, QTR), odd, QTR);
            let plus = acc_to_i16(acc_plus);
            let minus = acc_to_i16(vmacf_acc(acc_plus, odd, NEG_HALF));
            (plus, minus)
        };
        let (y0, y7) = pair(v8_even, v15);
        let (y1, y6) = pair(v9_even, v14);
        let (y2, y5) = pair(v10_even, v13);
        let (y3, y4) = pair(v11_even, v12);
        [y0, y1, y2, y3, y4, y5, y6, y7]
    }
}

#[inline]
fn yuv_pixel_to_rgba5551(y_in: i16, u_in: i16, v_in: i16) -> u16 {
    let y = clamp_i16(i32::from(y_in) + 0x0800);
    let r_off = clamp_i16(i32::from(vmudm_u16(v_in, KR_FRAC)) + i32::from(v_in));
    let b_off = clamp_i16(i32::from(vmudm_u16(u_in, KB_FRAC)) + i32::from(u_in));
    let g_off = clamp_i16(i32::from(vmudm_u16(u_in, KG_U)) + i32::from(vmudm_u16(v_in, KG_V)));

    let r5 = (clamp_i16(i32::from(y) + i32::from(r_off)).clamp(0, 0x0FF0) >> 7) as u16;
    let g5 = (clamp_i16(i32::from(y) - i32::from(g_off)).clamp(0, 0x0FF0) >> 7) as u16;
    let b5 = (clamp_i16(i32::from(y) + i32::from(b_off)).clamp(0, 0x0FF0) >> 7) as u16;

    (r5 << 11) | (g5 << 6) | (b5 << 1) | 1
}

fn ycbcr422_to_rgba5551(
    y0: &[i16; 64],
    y1: &[i16; 64],
    u: &[i16; 64],
    v: &[i16; 64],
    out: &mut [u16],
) {
    for row in 0..8 {
        for col in 0..8 {
            let u_val = u[row * 8 + (col >> 1)];
            let v_val = v[row * 8 + (col >> 1)];
            out[row * 16 + col] = yuv_pixel_to_rgba5551(y0[row * 8 + col], u_val, v_val);

            let u_val_r = u[row * 8 + 4 + (col >> 1)];
            let v_val_r = v[row * 8 + 4 + (col >> 1)];
            out[row * 16 + 8 + col] = yuv_pixel_to_rgba5551(y1[row * 8 + col], u_val_r, v_val_r);
        }
    }
}

fn ycbcr420_to_rgba5551(y: [&[i16; 64]; 4], u: &[i16; 64], v: &[i16; 64], out: &mut [u16; 256]) {
    for row in 0..16 {
        let uv_row = row >> 1;
        let y_row = row & 7;
        let left = if row < 8 { y[0] } else { y[2] };
        let right = if row < 8 { y[1] } else { y[3] };
        for col in 0..8 {
            let u_val = u[uv_row * 8 + (col >> 1)];
            let v_val = v[uv_row * 8 + (col >> 1)];
            out[row * 16 + col] = yuv_pixel_to_rgba5551(left[y_row * 8 + col], u_val, v_val);

            let u_val_r = u[uv_row * 8 + 4 + (col >> 1)];
            let v_val_r = v[uv_row * 8 + 4 + (col >> 1)];
            out[row * 16 + 8 + col] =
                yuv_pixel_to_rgba5551(right[y_row * 8 + col], u_val_r, v_val_r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mi::Mi;
    use crate::rdp::Rdp;
    use crate::rsp::{SP_DMEM_SIZE, run_hle_task};
    use crate::vi::Vi;

    fn write_qtable(rdram: &mut Rdram, addr: u32, q0: u16, q_rest: u16) {
        rdram.dma_write_u16(addr, q0);
        for i in 1..64u32 {
            rdram.dma_write_u16(addr + i * 2, q_rest);
        }
    }

    #[test]
    fn njpeg_420_macroblock_decodes_and_renders_to_framebuffer() {
        let mut rdram = Rdram::new_4mb();
        let mut dmem = [0u8; SP_DMEM_SIZE];
        let mut rdp = Rdp::new();

        let param_addr = 0x0001_0000u32;
        let qy_addr = 0x0001_0100u32;
        let qu_addr = 0x0001_0200u32;
        let qv_addr = 0x0001_0300u32;
        let buf_addr = 0x0002_0000u32;
        let fb_addr = 0x0010_0000u32;

        write_qtable(&mut rdram, qy_addr, 4, 1);
        write_qtable(&mut rdram, qu_addr, 4, 1);
        write_qtable(&mut rdram, qv_addr, 4, 1);

        // 4:2:0 macroblock: 6 x 8x8 DCT blocks (Y0, Y1, Y2, Y3, U, V).
        let dcs: [i16; 6] = [-128, 0, 64, 128, -64, 64];
        for (b, &dc) in dcs.iter().enumerate() {
            rdram.dma_write_u16(buf_addr + (b as u32) * 128, dc as u16);
        }

        rdram.dma_write_u32(param_addr, 0x8000_0000 | buf_addr);
        rdram.dma_write_u32(param_addr + 4, 1); // mbs = 1
        rdram.dma_write_u32(param_addr + 8, 2); // mode = 2 (4:2:0 -> 16x16 RGBA5551)
        rdram.dma_write_u32(param_addr + 12, 0x8000_0000 | qy_addr);
        rdram.dma_write_u32(param_addr + 16, 0x8000_0000 | qu_addr);
        rdram.dma_write_u32(param_addr + 20, 0x8000_0000 | qv_addr);

        let task = OsTask {
            task_type: OS_TASK_NJPEG,
            data_ptr: 0x8000_0000 | param_addr,
            data_size: 0x20,
            ..Default::default()
        };
        assert!(run_hle_task(&task, &mut dmem, &mut rdram, &mut rdp));

        // Verify the four 8x8 quadrants produced distinct expected RGBA5551 colors.
        let tl = rdram.dma_read_u16(buf_addr);
        let tr = rdram.dma_read_u16(buf_addr + 8 * 2);
        let bl = rdram.dma_read_u16(buf_addr + 8 * 16 * 2);
        let br = rdram.dma_read_u16(buf_addr + (8 * 16 + 8) * 2);
        assert_eq!((tl, tr, bl, br), (0x6981, 0xab91, 0xcc99, 0xeda1));

        // Draw the decoded 16x16 RGBA5551 tile onto a 320x240 framebuffer via RDP and pin VI checksum.
        let dl: [u64; 12] = [
            // SetColorImage RGBA16, width=320, addr=fb_addr
            (0xFFu64 << 56) | (2u64 << 51) | (319u64 << 32) | u64::from(fb_addr),
            // SetScissor 0..320 x 0..240
            (0xEDu64 << 56) | ((320u64 * 4) << 12) | (240u64 * 4),
            // SetOtherModes: 1-cycle, point sample
            0xEF80_0000_0F0A_4000,
            // SetCombineMode: G_CC_DECALRGB (TEXEL0)
            0xFCFF_FFFF_FFFC_F87C,
            // SetTextureImage RGBA16, width=1, addr=buf_addr
            (0xFDu64 << 56) | (2u64 << 51) | u64::from(buf_addr),
            // SetTile load tile 7, RGBA16
            0xF510_0000_0708_0200,
            // LoadBlock tile 7, 256 texels (lrs=255), dxt=0x200 (16 texels/row)
            0xF300_0000_070F_F200,
            // SetTile render tile 0, RGBA16, line=4, clamp_s/t=1
            0xF510_0800_0008_0200,
            // SetTileSize 16x16 (lrs=15<<2=0x3c, lrt=0x3c)
            0xF200_0000_0003_C03C,
            // TextureRectangle (0,0)..(16,16)
            (0xE4u64 << 56) | ((16u64 * 4) << 44) | ((16u64 * 4) << 32),
            0x0000_0000_0400_0400,
            // SyncFull
            0xE900_0000_0000_0000,
        ];
        rdp.run_commands(&dl, &mut rdram);

        let mut vi = Vi::new();
        let mut mi = Mi::new();
        vi.write_u32(0x0440_0000, 0x0000_0002, &mut mi); // 16-bpp
        vi.write_u32(0x0440_0004, fb_addr, &mut mi);
        vi.write_u32(0x0440_0008, 320, &mut mi);
        vi.write_u32(0x0440_0024, 320, &mut mi);
        vi.write_u32(0x0440_0028, 480, &mut mi);
        vi.write_u32(0x0440_0030, 0x0000_0400, &mut mi);
        vi.write_u32(0x0440_0034, 0x0000_0400, &mut mi);
        vi.render_frame(&rdram);

        assert_ne!(vi.frame_checksum(), 0);
        assert_eq!(vi.frame_checksum(), 0xe6d4_25a2_64b5_6325);
    }

    #[test]
    fn njpeg_ac_coefficients_unzigzag_and_idct_horizontally() {
        let mut rdram = Rdram::new_4mb();
        let mut dmem = [0u8; SP_DMEM_SIZE];
        let mut rdp = Rdp::new();

        let param_addr = 0x0001_0000u32;
        let qy_addr = 0x0001_0100u32;
        let buf_addr = 0x0002_0000u32;

        write_qtable(&mut rdram, qy_addr, 4, 4);

        // Zigzag index 1 maps to (u=1, v=0): horizontal cosine gradient across columns 0..7.
        // Y0 has AC[1] = +128 (left bright, right dark); Y1 has AC[2] = +128 (top bright, bottom dark).
        rdram.dma_write_u16(buf_addr + 2, 128);
        rdram.dma_write_u16(buf_addr + 128 + 4, 128);

        rdram.dma_write_u32(param_addr, buf_addr);
        rdram.dma_write_u32(param_addr + 4, 1);
        rdram.dma_write_u32(param_addr + 8, 0); // mode = 0 (4:2:2 -> 16x8)
        rdram.dma_write_u32(param_addr + 12, qy_addr);
        rdram.dma_write_u32(param_addr + 16, qy_addr);
        rdram.dma_write_u32(param_addr + 20, qy_addr);

        let task = OsTask {
            task_type: OS_TASK_NJPEG,
            data_ptr: param_addr,
            data_size: 0x20,
            ..Default::default()
        };
        assert!(run_hle_task(&task, &mut dmem, &mut rdram, &mut rdp));

        // Y0 varies horizontally (row 0 col 0 > row 0 col 7) and is uniform vertically.
        let y0_tl = rdram.dma_read_u16(buf_addr);
        let y0_tr = rdram.dma_read_u16(buf_addr + 7 * 2);
        let y0_bl = rdram.dma_read_u16(buf_addr + (7 * 16) * 2);
        assert!(y0_tl > y0_tr);
        assert_eq!(y0_tl, y0_bl);

        // Y1 varies vertically (row 0 col 8 > row 7 col 8) and is uniform horizontally.
        let y1_tl = rdram.dma_read_u16(buf_addr + 8 * 2);
        let y1_tr = rdram.dma_read_u16(buf_addr + 15 * 2);
        let y1_bl = rdram.dma_read_u16(buf_addr + (7 * 16 + 8) * 2);
        assert!(y1_tl > y1_bl);
        assert_eq!(y1_tl, y1_tr);
    }

    #[test]
    fn njpeg_422_mode0_decodes_16x8_macroblock() {
        let mut rdram = Rdram::new_4mb();
        let mut dmem = [0u8; SP_DMEM_SIZE];
        let mut rdp = Rdp::new();

        let param_addr = 0x0001_0000u32;
        let qy_addr = 0x0001_0100u32;
        let buf_addr = 0x0002_0000u32;

        write_qtable(&mut rdram, qy_addr, 4, 1);

        // Mode 0 (4:2:2): 4 blocks (Y0, Y1, U, V) -> 16x8 RGBA5551 (256 bytes).
        rdram.dma_write_u16(buf_addr, (-128i16) as u16); // Y0 dark
        rdram.dma_write_u16(buf_addr + 128, 128); // Y1 bright
        rdram.dma_write_u16(buf_addr + 256, 0); // U neutral
        rdram.dma_write_u16(buf_addr + 384, 0); // V neutral

        rdram.dma_write_u32(param_addr, buf_addr);
        rdram.dma_write_u32(param_addr + 4, 1); // mbs = 1
        rdram.dma_write_u32(param_addr + 8, 0); // mode = 0
        rdram.dma_write_u32(param_addr + 12, qy_addr);
        rdram.dma_write_u32(param_addr + 16, qy_addr);
        rdram.dma_write_u32(param_addr + 20, qy_addr);

        let task = OsTask {
            task_type: OS_TASK_NJPEG,
            data_ptr: param_addr,
            data_size: 0x20,
            ..Default::default()
        };
        assert!(run_hle_task(&task, &mut dmem, &mut rdram, &mut rdp));

        let left_px = rdram.dma_read_u16(buf_addr);
        let right_px = rdram.dma_read_u16(buf_addr + 8 * 2);
        let row7_left = rdram.dma_read_u16(buf_addr + (7 * 16) * 2);
        let row7_right = rdram.dma_read_u16(buf_addr + (7 * 16 + 8) * 2);
        assert_eq!(left_px, row7_left);
        assert_eq!(right_px, row7_right);
        assert!(right_px > left_px);
    }

    #[test]
    fn njpeg_invalid_or_empty_params_are_safe_noops() {
        let mut rdram = Rdram::new_4mb();
        let sentinel = 0xDEAD_BEEFu32;
        rdram.dma_write_u32(0x0002_0000, sentinel);

        // data_size < 24
        let short_task = OsTask {
            task_type: OS_TASK_NJPEG,
            data_ptr: 0x0001_0000,
            data_size: 16,
            ..Default::default()
        };
        run_jpeg_task(&short_task, &mut rdram);
        assert_eq!(rdram.dma_read_u32(0x0002_0000), sentinel);

        // mbs = 0
        rdram.dma_write_u32(0x0001_0000, 0x0002_0000);
        rdram.dma_write_u32(0x0001_0004, 0);
        let zero_mbs = OsTask {
            task_type: OS_TASK_NJPEG,
            data_ptr: 0x0001_0000,
            data_size: 24,
            ..Default::default()
        };
        run_jpeg_task(&zero_mbs, &mut rdram);
        assert_eq!(rdram.dma_read_u32(0x0002_0000), sentinel);
    }
}
