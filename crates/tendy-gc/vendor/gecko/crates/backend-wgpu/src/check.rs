//! TendyEmu spike edit (whole file): builds GameCube draw pipelines ahead of any draw, so a
//! driver that refuses the shader is found while a disc can still be refused (the caller holds an
//! error scope; without one wgpu closes the program).

use crate::pipeline::{self, PipelineKey, UberPipelineKey};
use crate::shader_specialization::{self, ShaderKey, ShaderSpecializationKey};
use crate::{FullPipelineKey, GxRenderer};

impl GxRenderer {
    /// Builds and drops the draw pipeline of the smallest shader shape. With `full`, every
    /// optional part is on, both as the general shader and as a specialised one.
    pub fn build_check_pipelines(&self, device: &wgpu::Device, full: bool) {
        let shader = ShaderKey {
            num_tev_stages: if full { 2 } else { 1 },
            num_indirect_stages: if full { 4 } else { 0 },
            has_lighting_c0: full,
            has_lighting_c1: full,
            alpha_test_enabled: full,
            active_texcoords: if full { 8 } else { 0 },
        };
        let mut fixed = PipelineKey::from_bytes(&[0; PipelineKey::BYTES]);
        // The entry point that writes depth and alpha holds the most code.
        fixed.per_pixel_depth = full;
        fixed.dst_alpha = full;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gx_shader_check"),
            source: wgpu::ShaderSource::Wgsl(shader_specialization::compile_variant(shader).into()),
        });
        pipeline::create_uber_pipeline(
            device,
            &self.pipeline_layout,
            self.surface_format,
            &module,
            &UberPipelineKey { shader, fixed },
        );
        if full {
            pipeline::create_specialized_pipeline(
                device,
                &self.pipeline_layout,
                self.surface_format,
                &module,
                &FullPipelineKey {
                    shader,
                    specialization: ShaderSpecializationKey::default(),
                    fixed,
                },
            );
        }
    }
}
