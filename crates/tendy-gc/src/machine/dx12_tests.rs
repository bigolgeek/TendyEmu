use super::*;

/// The GameCube shaders must compile with FXC, DirectX 12's compiler, which refuses things Vulkan
/// takes (an array written at a computed index). Every Windows PC has it and a software adapter,
/// so this needs no graphics card.
#[test]
fn the_gamecube_shaders_compile_on_directx_12() {
    let (device, queue) = match acquire_on(wgpu::Backends::DX12) {
        Ok(found) => found,
        Err(why) => {
            eprintln!("skipped, no DirectX 12 here: {why}");
            return;
        }
    };
    let (gx, _sink) = InlineSink::new(device.clone(), queue, wgpu::TextureFormat::Rgba8Unorm);
    let gx = gx.lock().unwrap();
    for full in [false, true] {
        let built = guarded(&device, || gx.build_check_pipelines(&device, full));
        assert_eq!(built, Ok(()), "every part on: {full}");
    }

    // A shader the driver refuses is handed back, not a closed program.
    let broken = guarded(&device, || {
        device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl("fn broken(".into()),
        })
    });
    assert!(broken.is_err());
}
