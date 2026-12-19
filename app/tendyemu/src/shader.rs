//! The CRT filter's GLSL (#50): curvature and bloom on the GPU, scanline and mask in the
//! fragment shader.
//!
//! No window code here, so the source and its uniforms are unit-tested on the host: the test
//! reads the GLSL and compares its uniform declarations with [`UNIFORMS`], the list the Rust side
//! sets. `main.rs` hands the source to a macroquad material and falls back to the plain texture
//! (plus the one-time notice [`UNAVAILABLE`]) when the driver refuses it, which is the only part
//! that needs a GL context.
//!
//! The fragment shader computes the same [`crate::crt::crt_weight`] the CPU reference does —
//! scanline period and mask period in picture pixels — and adds the two GPU-only terms the
//! weight deliberately ignores: the barrel warp (`curvature`) and four neighbour taps
//! (`bloom`), per docs/specs/snes/16-video-options.md §3.5.

use macroquad::material::{
    Material, MaterialParams, gl_use_default_material, gl_use_material, load_material,
};
use macroquad::miniquad::{
    BlendFactor, BlendState, BlendValue, Equation, PipelineParams, UniformDesc, UniformType,
};
use macroquad::prelude::{ShaderSource, Texture2D};

use crate::crt::Params;

/// The one-time notice the window shows when the driver refuses the shader.
pub const UNAVAILABLE: &str = "CRT shader unavailable";

/// Every uniform the Rust side sets, in the order the material declares them. Uniforms the
/// source declares that this list does not name are macroquad's own (`Projection`, `Model`,
/// `Texture`).
pub const UNIFORMS: [&str; 6] = [
    "frame_size",
    "scanline",
    "mask_mode",
    "mask_strength",
    "curvature",
    "bloom",
];

/// The uniforms the GLSL source declares that the material's own pipeline supplies.
pub const BUILTIN_UNIFORMS: [&str; 3] = ["Model", "Projection", "Texture"];

/// The vertex shader: macroquad's own attribute layout, projected as the quad says.
pub const VERTEX: &str = r#"#version 100
attribute vec3 position;
attribute vec2 texcoord;
attribute vec4 color0;
uniform mat4 Model;
uniform mat4 Projection;
varying lowp vec2 uv;
varying lowp vec4 color;
void main() {
    gl_Position = Projection * Model * vec4(position, 1.0);
    uv = texcoord;
    color = color0 / 255.0;
}
"#;

/// The fragment shader: the warp, the glow, then the scanline and mask weight.
pub const FRAGMENT: &str = r#"#version 100
precision mediump float;
uniform sampler2D Texture;
uniform vec2 frame_size;
uniform float scanline;
uniform float mask_mode;
uniform float mask_strength;
uniform float curvature;
uniform float bloom;
varying lowp vec2 uv;
varying lowp vec4 color;

// The picture pixel under a texture coordinate, the same integer the CPU weight keys on.
float column_of(vec2 at, float width) { return floor(at.x * width); }
float row_of(vec2 at, float height) { return floor(at.y * height); }

void main() {
    // The glass's barrel warp: the picture bends away from the centre.
    vec2 centre = uv * 2.0 - 1.0;
    vec2 bent = centre * (1.0 + curvature * 0.25 * dot(centre, centre)) * 0.5 + 0.5;
    if (bent.x < 0.0 || bent.x > 1.0 || bent.y < 0.0 || bent.y > 1.0) {
        gl_FragColor = vec4(0.0, 0.0, 0.0, 1.0);
        return;
    }
    vec4 picture = texture2D(Texture, bent);
    // The phosphor glow: four neighbour taps of the same picture.
    vec2 tap = 1.0 / frame_size;
    vec4 glow = texture2D(Texture, bent + vec2(tap.x, 0.0))
              + texture2D(Texture, bent - vec2(tap.x, 0.0))
              + texture2D(Texture, bent + vec2(0.0, tap.y))
              + texture2D(Texture, bent - vec2(0.0, tap.y));
    picture.rgb += glow.rgb * bloom * 0.25;
    // The weight the CPU reference computes: two rows per scanline, the second one the dip.
    float row = row_of(bent, frame_size.y);
    float column = column_of(bent, frame_size.x);
    float weight = 1.0;
    if (mod(row, 2.0) > 0.5) {
        weight *= 1.0 - scanline;
    }
    if (mask_mode > 1.5) {
        // Slot mask: two open columns, two covered, staggered on alternate rows.
        if (mod(column + 2.0 * mod(row, 2.0), 4.0) > 1.5) {
            weight *= 1.0 - mask_strength;
        }
    } else if (mask_mode > 0.5) {
        // Aperture grille: the dark column after each three-stripe triad.
        if (mod(column, 3.0) > 1.5) {
            weight *= 1.0 - mask_strength;
        }
    }
    gl_FragColor = vec4(picture.rgb * weight * color.a, picture.a);
}
"#;

/// The CRT material: macroquad's pipeline plus the fragment shader above.
pub struct CrtMaterial {
    material: Material,
}

impl CrtMaterial {
    /// Loads the shader into a material. The driver refusing it is the caller's fallback: the
    /// window draws the plain texture and says [`UNAVAILABLE`] once.
    pub fn load() -> Result<CrtMaterial, String> {
        let uniforms = UNIFORMS
            .iter()
            .map(|name| {
                let kind = if *name == "frame_size" {
                    UniformType::Float2
                } else {
                    UniformType::Float1
                };
                UniformDesc::new(name, kind)
            })
            .collect();
        let params = MaterialParams {
            pipeline_params: PipelineParams {
                color_blend: Some(BlendState::new(
                    Equation::Add,
                    BlendFactor::Value(BlendValue::SourceAlpha),
                    BlendFactor::OneMinusValue(BlendValue::SourceAlpha),
                )),
                ..Default::default()
            },
            uniforms,
            textures: Vec::new(),
        };
        let material = load_material(
            ShaderSource::Glsl {
                vertex: VERTEX,
                fragment: FRAGMENT,
            },
            params,
        )
        .map_err(|why| format!("{why:?}"))?;
        Ok(CrtMaterial { material })
    }

    /// Sets this frame's parameters and draws `texture` where `rect` puts it.
    pub fn draw(
        &self,
        texture: &Texture2D,
        rect: (f32, f32, f32, f32),
        params: &Params,
        picture: (u32, u32),
    ) {
        self.material
            .set_uniform("frame_size", (picture.0 as f32, picture.1 as f32));
        self.material
            .set_uniform("scanline", f32::from(params.scanline_strength) / 100.0);
        self.material
            .set_uniform("mask_mode", mask_mode(params.mask) as f32);
        self.material
            .set_uniform("mask_strength", f32::from(params.mask_strength) / 100.0);
        self.material
            .set_uniform("curvature", f32::from(params.curvature) / 100.0);
        self.material
            .set_uniform("bloom", f32::from(params.bloom) / 100.0);
        gl_use_material(&self.material);
        crate::draw::blit(texture, rect);
        gl_use_default_material();
    }
}

/// The shader's `mask_mode` word for each style: 0 none, 1 aperture, 2 slot.
pub fn mask_mode(mask: crate::crt::Mask) -> u8 {
    match mask {
        crate::crt::Mask::None => 0,
        crate::crt::Mask::Aperture => 1,
        crate::crt::Mask::Slot => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every uniform the Rust side sets is declared by the GLSL, and every uniform the GLSL
    /// declares is either one of those or the pipeline's own. A typo on either side fails here,
    /// which is what lets the shader be tested without a GL context.
    #[test]
    fn shader_source_declares_every_uniform() {
        let named = |source: &str| -> Vec<String> {
            source
                .lines()
                .filter_map(|line| line.trim().strip_prefix("uniform "))
                .filter_map(|rest| rest.split(';').next())
                .filter_map(|decl| decl.split_whitespace().last())
                .map(str::to_string)
                .collect()
        };
        let declared: Vec<String> = named(VERTEX).into_iter().chain(named(FRAGMENT)).collect();
        for uniform in UNIFORMS {
            assert!(
                declared.iter().any(|name| name == uniform),
                "`{uniform}` is set but not declared: {declared:?}"
            );
        }
        for name in &declared {
            assert!(
                UNIFORMS.contains(&name.as_str()) || BUILTIN_UNIFORMS.contains(&name.as_str()),
                "`{name}` is declared but not set: {declared:?}"
            );
        }
        assert_eq!(
            declared.len(),
            UNIFORMS.len() + BUILTIN_UNIFORMS.len(),
            "no uniform is declared twice"
        );
    }

    /// The fragment shader carries both GPU-only terms and both CPU terms, so a shader that
    /// quietly dropped one is caught here.
    #[test]
    fn shader_carries_the_four_terms() {
        for term in ["curvature", "bloom", "scanline", "mask_strength"] {
            assert!(
                FRAGMENT.matches(term).count() >= 2,
                "`{term}` is declared and used"
            );
        }
        assert!(
            FRAGMENT.contains("texture2D(Texture"),
            "the picture is sampled"
        );
        assert_eq!(UNAVAILABLE, "CRT shader unavailable");
    }

    /// macroquad hands `color0` as raw 0..255 bytes, so the vertex shader must normalise it
    /// before the fragment shader multiplies the picture by `color.a`; without the divide,
    /// alpha is 255 and every shaded term clips to white.
    #[test]
    fn vertex_shader_normalises_the_vertex_colour() {
        assert!(
            VERTEX.contains("color = color0 / 255.0;"),
            "vertex colour is normalised to 0..1"
        );
        assert!(
            FRAGMENT.contains("color.a"),
            "the fragment shader consumes the normalised alpha"
        );
    }

    /// The three styles map to distinct modes, and none of them is the aperture.
    #[test]
    fn mask_modes_are_distinct() {
        let modes = [
            mask_mode(crate::crt::Mask::None),
            mask_mode(crate::crt::Mask::Aperture),
            mask_mode(crate::crt::Mask::Slot),
        ];
        assert_eq!(modes, [0, 1, 2]);
    }
}
