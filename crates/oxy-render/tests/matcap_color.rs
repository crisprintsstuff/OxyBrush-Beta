use oxy_render::{
    BackgroundStyle, Camera, DrawItem, DrawKind, MATCAP_SIZE, RenderTarget, ViewSettings, ViewportRenderer,
};
use std::collections::HashMap;

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_same_matcap_updates_live_with_tint_brightness_and_intact_highlights() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        required_features: adapter.features() & oxy_render::optional_features(),
        ..Default::default()
    }))
    .unwrap();

    const SIDE: u32 = 64;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let size = wgpu::Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: 1 };
    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Matcap color test"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = output.create_view(&Default::default());
    let target =
        RenderTarget { view: &view, size: (SIDE, SIDE), viewport: [0.0, 0.0, SIDE as f32, SIDE as f32], clear: true };
    let mut renderer = ViewportRenderer::new(&device, &queue, format);
    let mut sphere = oxy_mesh::primitives::icosphere(4, 1.0);
    renderer.sync(&device, &queue, 1, &mut sphere, oxy_render::DEFAULT_SPLIT_ANGLE_DEG, false);

    // A white glint in the center of a gray surface with different shade levels.
    let middle = MATCAP_SIZE / 2;
    let mut texture = Vec::new();
    for y in 0..MATCAP_SIZE {
        for x in 0..MATCAP_SIZE {
            let value = if x.abs_diff(middle) < middle / 5 && y.abs_diff(middle) < middle / 5 {
                255
            } else if x < middle {
                110
            } else {
                155
            };
            texture.extend_from_slice(&[value, value, value, 255]);
        }
    }
    renderer.set_matcap_pixels(&queue, &texture);
    renderer.set_material_slot(&queue, 1, &texture);
    let camera = Camera { yaw: 0.0, pitch: 0.0, distance: 3.2, ..Default::default() };
    let settings = ViewSettings {
        background_style: BackgroundStyle::Flat,
        background: [0.0; 3],
        ambient_occlusion: 0.0,
        cavity: 0.0,
        ..Default::default()
    };
    let item = DrawItem {
        id: 1,
        active: true,
        kind: DrawKind::Piece,
        material: 0,
        instances: None,
        wireframe: false,
        color_map: false,
        fur_colors: None,
        glass: None,
    };
    let mut render = |scene_color, overrides, item, settings: &ViewSettings| {
        renderer.set_matcap_colors(scene_color, overrides);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIDE * SIDE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.render(&device, &queue, &mut encoder, &target, &camera, settings, &[item]);
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SIDE * 4), rows_per_image: None },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        slice.get_mapped_range().unwrap().as_chunks::<4>().0.to_vec()
    };

    let neutral = render([1.0; 4], HashMap::new(), item, &settings);
    let blue = [0.08, 0.3, 0.9, 1.0];
    let tinted = render(blue, HashMap::new(), item, &settings);
    let dimmed = render([blue[0], blue[1], blue[2], 0.5], HashMap::new(), item, &settings);
    let own = DrawItem { material: 1, ..item };
    assert_eq!(render(blue, HashMap::new(), own, &settings), neutral);
    assert_eq!(render([1.0; 4], HashMap::from([(1, blue)]), own, &settings), tinted);
    assert_eq!(render([1.0; 4], HashMap::new(), item, &settings), neutral);
    let center = (SIDE / 2 * SIDE + SIDE / 2) as usize;
    assert!(neutral[center][0] > 245);
    assert_eq!(tinted[center], neutral[center], "the baked white highlight survives the tint");
    assert!(dimmed[center][0] < tinted[center][0]);
    for midtone in [110, 155] {
        assert!(
            neutral.iter().zip(&tinted).zip(&dimmed).any(|((before, after), darker)| {
                before[0].abs_diff(midtone) <= 2 && after[2] > after[0] && darker[2] < after[2]
            }),
            "the tint and brightness affect the shade level {midtone}"
        );
    }
    let mut lit = settings;
    lit.lighting.enabled = true;
    lit.lighting.light_matcap = true;
    lit.lighting.shadows = false;
    let lit_neutral = render([1.0; 4], HashMap::new(), item, &lit);
    let lit_tinted = render(blue, HashMap::new(), item, &lit);
    assert_ne!(lit_neutral, lit_tinted);
    assert_eq!(lit_neutral[center], lit_tinted[center], "the glint survives with viewport lights on");
}
