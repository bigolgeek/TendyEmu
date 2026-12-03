//! N64 Reality Display Processor (RDP) two-cycle Color & Alpha Combiner
//! (n64brew, "Reality Display Processor/Commands"; SGI/Nintendo N64 Programming Manual, Table 19).

/// Per-pixel input colors and registers fed into the RDP Color Combiner.
#[derive(Clone, Copy, Debug, Default)]
pub struct CombinerInputs {
    pub texel0: [u8; 4],
    pub texel1: [u8; 4],
    pub shade: [u8; 4],
    pub primitive: [u8; 4],
    pub environment: [u8; 4],
    pub prim_lod_frac: u8,
    pub lod_frac: u8,
    pub key_center: [u8; 3],
    pub key_scale: [u8; 3],
    pub k4: u8,
    pub k5: u8,
    pub noise: u8,
}

/// Decoded `SetCombineMode` (`0x3C`) mux configuration for Cycles 0 and 1.
///
/// Each cycle computes `((A - B) * C + D)` clamped to `0..=255` independently for RGB and Alpha
/// (n64brew, "Reality Display Processor/Commands").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CombineMode {
    pub raw: u64,
    // Cycle 0 RGB
    pub sub_a_rgb0: u8,
    pub sub_b_rgb0: u8,
    pub mul_rgb0: u8,
    pub add_rgb0: u8,
    // Cycle 0 Alpha
    pub sub_a_a0: u8,
    pub sub_b_a0: u8,
    pub mul_a0: u8,
    pub add_a0: u8,
    // Cycle 1 RGB
    pub sub_a_rgb1: u8,
    pub sub_b_rgb1: u8,
    pub mul_rgb1: u8,
    pub add_rgb1: u8,
    // Cycle 1 Alpha
    pub sub_a_a1: u8,
    pub sub_b_a1: u8,
    pub mul_a1: u8,
    pub add_a1: u8,
}

impl CombineMode {
    /// Updates all 16 mux selectors from a 64-bit `SetCombineMode` (`0x3C`) command word.
    pub fn set_combine_mode(&mut self, cmd: u64) {
        self.raw = cmd;
        self.sub_a_rgb0 = ((cmd >> 52) & 0x0F) as u8;
        self.mul_rgb0 = ((cmd >> 47) & 0x1F) as u8;
        self.sub_a_a0 = ((cmd >> 44) & 0x07) as u8;
        self.mul_a0 = ((cmd >> 41) & 0x07) as u8;
        self.sub_a_rgb1 = ((cmd >> 37) & 0x0F) as u8;
        self.mul_rgb1 = ((cmd >> 32) & 0x1F) as u8;
        self.sub_b_rgb0 = ((cmd >> 28) & 0x0F) as u8;
        self.sub_b_rgb1 = ((cmd >> 24) & 0x0F) as u8;
        self.sub_a_a1 = ((cmd >> 21) & 0x07) as u8;
        self.mul_a1 = ((cmd >> 18) & 0x07) as u8;
        self.add_rgb0 = ((cmd >> 15) & 0x07) as u8;
        self.sub_b_a0 = ((cmd >> 12) & 0x07) as u8;
        self.add_a0 = ((cmd >> 9) & 0x07) as u8;
        self.add_rgb1 = ((cmd >> 6) & 0x07) as u8;
        self.sub_b_a1 = ((cmd >> 3) & 0x07) as u8;
        self.add_a1 = (cmd & 0x07) as u8;
    }

    /// Returns `true` if 1-cycle RGB combiner output is identically `TEXEL0.rgb`.
    #[inline]
    pub const fn is_texel0_rgb_1cycle(&self) -> bool {
        (self.sub_a_rgb1 >= 8 || self.mul_rgb1 >= 16) && self.add_rgb1 == 1
    }

    /// Returns `true` if the active combiner configuration references `NOISE` (`sub_a_rgb == 7`).
    #[inline]
    pub const fn needs_noise(&self, two_cycle: bool) -> bool {
        self.sub_a_rgb1 == 7 || (two_cycle && self.sub_a_rgb0 == 7)
    }

    /// Returns `true` if the active combiner configuration references `TEXEL0` or `TEXEL0_ALPHA`.
    #[inline]
    pub const fn needs_texel0(&self, two_cycle: bool) -> bool {
        let c1 = self.sub_a_rgb1 == 1
            || self.sub_b_rgb1 == 1
            || self.mul_rgb1 == 1
            || self.mul_rgb1 == 8
            || self.add_rgb1 == 1
            || self.sub_a_a1 == 1
            || self.sub_b_a1 == 1
            || self.mul_a1 == 1
            || self.add_a1 == 1;
        if !two_cycle {
            return c1;
        }
        c1 || self.sub_a_rgb0 == 1
            || self.sub_b_rgb0 == 1
            || self.mul_rgb0 == 1
            || self.mul_rgb0 == 8
            || self.add_rgb0 == 1
            || self.sub_a_a0 == 1
            || self.sub_b_a0 == 1
            || self.mul_a0 == 1
            || self.add_a0 == 1
    }

    /// Returns `true` if the active combiner configuration references `TEXEL1` or `TEXEL1_ALPHA`.
    #[inline]
    pub const fn needs_texel1(&self, two_cycle: bool) -> bool {
        let c1 = self.sub_a_rgb1 == 2
            || self.sub_b_rgb1 == 2
            || self.mul_rgb1 == 2
            || self.mul_rgb1 == 9
            || self.add_rgb1 == 2
            || self.sub_a_a1 == 2
            || self.sub_b_a1 == 2
            || self.mul_a1 == 2
            || self.add_a1 == 2;
        if !two_cycle {
            return c1;
        }
        c1 || self.sub_a_rgb0 == 2
            || self.sub_b_rgb0 == 2
            || self.mul_rgb0 == 2
            || self.mul_rgb0 == 9
            || self.add_rgb0 == 2
            || self.sub_a_a0 == 2
            || self.sub_b_a0 == 2
            || self.mul_a0 == 2
            || self.add_a0 == 2
    }

    /// Evaluates the RDP Color Combiner in 1-cycle or 2-cycle mode.
    ///
    /// In 1-cycle mode only Cycle 1 (`*_1`) runs; in 2-cycle mode Cycle 0 feeds `COMBINED`
    /// into Cycle 1 (n64brew, "Reality Display Processor").
    #[inline]
    pub fn evaluate(&self, inputs: &CombinerInputs, two_cycle: bool) -> [u8; 4] {
        let combined = if two_cycle {
            Self::eval_stage(
                inputs,
                [0; 4],
                self.sub_a_rgb0,
                self.sub_b_rgb0,
                self.mul_rgb0,
                self.add_rgb0,
                self.sub_a_a0,
                self.sub_b_a0,
                self.mul_a0,
                self.add_a0,
            )
        } else {
            [0; 4]
        };

        Self::eval_stage(
            inputs,
            combined,
            self.sub_a_rgb1,
            self.sub_b_rgb1,
            self.mul_rgb1,
            self.add_rgb1,
            self.sub_a_a1,
            self.sub_b_a1,
            self.mul_a1,
            self.add_a1,
        )
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn eval_stage(
        inputs: &CombinerInputs,
        combined: [u8; 4],
        sub_a_rgb: u8,
        sub_b_rgb: u8,
        mul_rgb: u8,
        add_rgb: u8,
        sub_a_a: u8,
        sub_b_a: u8,
        mul_a: u8,
        add_a: u8,
    ) -> [u8; 4] {
        let a_rgb = mux_sub_a_rgb(sub_a_rgb, inputs, combined);
        let b_rgb = mux_sub_b_rgb(sub_b_rgb, inputs, combined);
        let c_rgb = mux_mul_rgb(mul_rgb, inputs, combined);
        let d_rgb = mux_add_rgb(add_rgb, inputs, combined);

        let a_a = mux_alpha_abd(sub_a_a, inputs, combined[3]);
        let b_a = mux_alpha_abd(sub_b_a, inputs, combined[3]);
        let c_a = mux_alpha_mul(mul_a, inputs);
        let d_a = mux_alpha_abd(add_a, inputs, combined[3]);

        [
            combine_channel(a_rgb[0], b_rgb[0], c_rgb[0], d_rgb[0]),
            combine_channel(a_rgb[1], b_rgb[1], c_rgb[1], d_rgb[1]),
            combine_channel(a_rgb[2], b_rgb[2], c_rgb[2], d_rgb[2]),
            combine_channel(a_a, b_a, c_a, d_a),
        ]
    }
}

/// Evaluates `((a - b) * c / 255) + d` clamped to `[0, 255]` in pure integer arithmetic.
#[inline]
const fn combine_channel(a: i32, b: i32, c: i32, d: i32) -> u8 {
    let prod = (a - b) * c;
    let scaled = (prod + (prod >> 8) + 128) >> 8;
    let sum = scaled + d;
    if sum < 0 {
        0
    } else if sum > 255 {
        255
    } else {
        sum as u8
    }
}

#[inline]
const fn mux_sub_a_rgb(sel: u8, i: &CombinerInputs, comb: [u8; 4]) -> [i32; 3] {
    match sel {
        0 => [comb[0] as i32, comb[1] as i32, comb[2] as i32],
        1 => [i.texel0[0] as i32, i.texel0[1] as i32, i.texel0[2] as i32],
        2 => [i.texel1[0] as i32, i.texel1[1] as i32, i.texel1[2] as i32],
        3 => [
            i.primitive[0] as i32,
            i.primitive[1] as i32,
            i.primitive[2] as i32,
        ],
        4 => [i.shade[0] as i32, i.shade[1] as i32, i.shade[2] as i32],
        5 => [
            i.environment[0] as i32,
            i.environment[1] as i32,
            i.environment[2] as i32,
        ],
        6 => [255, 255, 255],
        7 => [i.noise as i32, i.noise as i32, i.noise as i32],
        _ => [0, 0, 0],
    }
}

#[inline]
const fn mux_sub_b_rgb(sel: u8, i: &CombinerInputs, comb: [u8; 4]) -> [i32; 3] {
    match sel {
        0 => [comb[0] as i32, comb[1] as i32, comb[2] as i32],
        1 => [i.texel0[0] as i32, i.texel0[1] as i32, i.texel0[2] as i32],
        2 => [i.texel1[0] as i32, i.texel1[1] as i32, i.texel1[2] as i32],
        3 => [
            i.primitive[0] as i32,
            i.primitive[1] as i32,
            i.primitive[2] as i32,
        ],
        4 => [i.shade[0] as i32, i.shade[1] as i32, i.shade[2] as i32],
        5 => [
            i.environment[0] as i32,
            i.environment[1] as i32,
            i.environment[2] as i32,
        ],
        6 => [
            i.key_center[0] as i32,
            i.key_center[1] as i32,
            i.key_center[2] as i32,
        ],
        7 => [i.k4 as i32, i.k4 as i32, i.k4 as i32],
        _ => [0, 0, 0],
    }
}

#[inline]
const fn mux_mul_rgb(sel: u8, i: &CombinerInputs, comb: [u8; 4]) -> [i32; 3] {
    match sel {
        0 => [comb[0] as i32, comb[1] as i32, comb[2] as i32],
        1 => [i.texel0[0] as i32, i.texel0[1] as i32, i.texel0[2] as i32],
        2 => [i.texel1[0] as i32, i.texel1[1] as i32, i.texel1[2] as i32],
        3 => [
            i.primitive[0] as i32,
            i.primitive[1] as i32,
            i.primitive[2] as i32,
        ],
        4 => [i.shade[0] as i32, i.shade[1] as i32, i.shade[2] as i32],
        5 => [
            i.environment[0] as i32,
            i.environment[1] as i32,
            i.environment[2] as i32,
        ],
        6 => [
            i.key_scale[0] as i32,
            i.key_scale[1] as i32,
            i.key_scale[2] as i32,
        ],
        7 => [comb[3] as i32, comb[3] as i32, comb[3] as i32],
        8 => [i.texel0[3] as i32, i.texel0[3] as i32, i.texel0[3] as i32],
        9 => [i.texel1[3] as i32, i.texel1[3] as i32, i.texel1[3] as i32],
        10 => [
            i.primitive[3] as i32,
            i.primitive[3] as i32,
            i.primitive[3] as i32,
        ],
        11 => [i.shade[3] as i32, i.shade[3] as i32, i.shade[3] as i32],
        12 => [
            i.environment[3] as i32,
            i.environment[3] as i32,
            i.environment[3] as i32,
        ],
        13 => [i.lod_frac as i32, i.lod_frac as i32, i.lod_frac as i32],
        14 => [
            i.prim_lod_frac as i32,
            i.prim_lod_frac as i32,
            i.prim_lod_frac as i32,
        ],
        15 => [i.k5 as i32, i.k5 as i32, i.k5 as i32],
        _ => [0, 0, 0],
    }
}

#[inline]
const fn mux_add_rgb(sel: u8, i: &CombinerInputs, comb: [u8; 4]) -> [i32; 3] {
    match sel {
        0 => [comb[0] as i32, comb[1] as i32, comb[2] as i32],
        1 => [i.texel0[0] as i32, i.texel0[1] as i32, i.texel0[2] as i32],
        2 => [i.texel1[0] as i32, i.texel1[1] as i32, i.texel1[2] as i32],
        3 => [
            i.primitive[0] as i32,
            i.primitive[1] as i32,
            i.primitive[2] as i32,
        ],
        4 => [i.shade[0] as i32, i.shade[1] as i32, i.shade[2] as i32],
        5 => [
            i.environment[0] as i32,
            i.environment[1] as i32,
            i.environment[2] as i32,
        ],
        6 => [255, 255, 255],
        _ => [0, 0, 0],
    }
}

#[inline]
const fn mux_alpha_abd(sel: u8, i: &CombinerInputs, comb_a: u8) -> i32 {
    match sel {
        0 => comb_a as i32,
        1 => i.texel0[3] as i32,
        2 => i.texel1[3] as i32,
        3 => i.primitive[3] as i32,
        4 => i.shade[3] as i32,
        5 => i.environment[3] as i32,
        6 => 255,
        _ => 0,
    }
}

#[inline]
const fn mux_alpha_mul(sel: u8, i: &CombinerInputs) -> i32 {
    match sel {
        0 => i.lod_frac as i32,
        1 => i.texel0[3] as i32,
        2 => i.texel1[3] as i32,
        3 => i.primitive[3] as i32,
        4 => i.shade[3] as i32,
        5 => i.environment[3] as i32,
        6 => i.prim_lod_frac as i32,
        _ => 0,
    }
}
