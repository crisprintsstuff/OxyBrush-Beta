use glam::{Mat4, Vec3};
use oxy_render::{
    Camera, DrawItem, ModelingEdge, ModelingEdgeStyle, ReferencePlane, RenderTarget, ViewSettings, ViewportRenderer,
    XrayScope,
};

#[test]
#[ignore = "requires a wgpu adapter"]
fn xray_and_glass_respect_opaque_depth() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        required_features: adapter.features() & oxy_render::optional_features(),
        ..Default::default()
    }))
    .unwrap();

    const SIDE: u32 = 64;
    let size = wgpu::Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: 1 };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("X-ray test target"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let target = RenderTarget { view: &view, size: (SIDE, SIDE), viewport: [4.0, 4.0, 56.0, 56.0], clear: true };
    let next_view = std::cell::Cell::new(None);
    let modeling_depth = std::cell::Cell::<Option<f32>>::new(None);
    let point_visible = std::cell::Cell::new(false);
    let seam_visible = std::cell::Cell::new(false);
    let mut viewport = ViewportRenderer::new(&device, &queue, format);
    let mut front = oxy_mesh::primitives::icosphere(3, 0.85);
    let mut back = front.to_data();
    for p in &mut back.positions {
        *p -= Vec3::Z * 0.4;
    }
    let mut back = oxy_mesh::Mesh::from_data(back);
    let mut back_wire = back.clone();
    for (id, mesh) in [(1, &mut front), (2, &mut back), (3, &mut back_wire)] {
        viewport.sync(&device, &queue, id, mesh, oxy_render::DEFAULT_SPLIT_ANGLE_DEG, true);
    }
    let mut open = oxy_mesh::Mesh::new(
        vec![
            Vec3::new(-1.0, -1.0, 0.0),
            Vec3::new(1.0, -1.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new(-1.0, 1.0, 0.0),
        ],
        vec![[0, 1, 2], [0, 2, 3]],
    );
    viewport.sync(&device, &queue, 4, &mut open, oxy_render::DEFAULT_SPLIT_ANGLE_DEG, false);
    let mut reversed = open.to_data();
    reversed.triangles.iter_mut().for_each(|triangle| triangle.swap(1, 2));
    reversed.uv = vec![[glam::Vec2::ZERO, glam::Vec2::X, glam::Vec2::Y]; reversed.triangles.len()];
    let mut reversed = oxy_mesh::Mesh::from_data(reversed);
    for id in [6, 7] {
        viewport.sync(&device, &queue, id, &mut reversed, oxy_render::DEFAULT_SPLIT_ANGLE_DEG, false);
    }
    viewport.sync_base_color(
        &device,
        &queue,
        7,
        &reversed,
        oxy_render::TexturePreviews::default(),
        Some(oxy_render::UvInspection { islands: &[1, 1], checker: true, selected: None, draft: None }),
    );
    let mut pane = oxy_mesh::primitives::cube(1, 2.0);
    let tilt = glam::Quat::from_rotation_y(40.0_f32.to_radians());
    pane.replace_positions(pane.positions.iter().map(|p| tilt * (*p * Vec3::new(1.2, 1.1, 0.02))).collect());
    viewport.sync(&device, &queue, 5, &mut pane, oxy_render::DEFAULT_SPLIT_ANGLE_DEG, false);
    viewport.set_instances(&device, &queue, 1, &[Mat4::IDENTITY]);
    let exact_face_colors = viewport.exact_face_colors();
    if exact_face_colors {
        let mut uniform_group = front.clone();
        let n = uniform_group.triangle_count();
        uniform_group.set_groups(vec![17; n]);
        let mut hidden = vec![false; n];
        hidden[0] = true;
        uniform_group.set_hidden(hidden);
        let mut varying_groups = uniform_group.clone();
        let mut groups = vec![17; n];
        groups[0] = 9;
        varying_groups.set_groups(groups);
        for (id, mesh) in [(8, &mut uniform_group), (9, &mut varying_groups)] {
            viewport.sync(&device, &queue, id, mesh, oxy_render::DEFAULT_SPLIT_ANGLE_DEG, false);
        }
    }
    let jade = oxy_render::matcap::generate(oxy_render::MatcapPreset::Jade, oxy_render::MATCAP_SIZE);
    viewport.set_material_slot(&queue, 1, &jade);
    let camera = Camera::default();
    let item = DrawItem {
        id: 1,
        active: true,
        kind: oxy_render::DrawKind::Piece,
        material: 0,
        instances: None,
        wireframe: false,
        color_map: false,
        fur_colors: None,
        glass: None,
    };
    let rear = DrawItem { id: 2, active: false, ..item };
    let settings = ViewSettings { ambient_occlusion: 0.0, cavity: 0.0, ..Default::default() };
    let regions = std::cell::Cell::new(None);
    let fill = std::cell::Cell::new(None);
    let fill_mode = std::cell::Cell::new(oxy_render::UvInspection::COMPLETE_FACE);
    let mut render = |settings: &ViewSettings, items: &[DrawItem], plane: Option<ReferencePlane>| -> Vec<u8> {
        if let Some((labels, revision)) = fill.get() {
            viewport.sync_base_color(
                &device,
                &queue,
                7,
                &reversed,
                oxy_render::TexturePreviews::default(),
                Some(oxy_render::UvInspection {
                    islands: labels,
                    checker: true,
                    selected: Some(fill_mode.get()),
                    draft: Some(oxy_render::UvDraft { corners: reversed.uvs(), revision }),
                }),
            );
        }
        if let Some(preview) = regions.get() {
            viewport.sync_seam_regions(&device, &queue, 4, &open, preview);
        }
        viewport.set_reference_planes(&device, &queue, plane.into_iter());
        let depth = modeling_depth.get();
        let seam = seam_visible.get();
        let point = point_visible.get();
        viewport.sync_modeling_edges(
            &device,
            depth.map(|z| (item.id, [u64::from(z.to_bits()), 0, point.into(), seam.into()])),
            || {
                depth
                    .map(|z| {
                        if point {
                            ModelingEdge { ends: [Vec3::Z * z; 2], style: ModelingEdgeStyle::UvPoint }
                        } else {
                            ModelingEdge {
                                ends: [Vec3::new(-0.3, 0.0, z), Vec3::new(0.3, 0.0, z)],
                                style: if seam { ModelingEdgeStyle::UvSeam } else { ModelingEdgeStyle::Crease(1.0) },
                            }
                        }
                    })
                    .into_iter()
                    .collect()
            },
        );
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIDE * SIDE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let (target, camera) = next_view.take().unwrap_or((target, camera));
        viewport.render(&device, &queue, &mut encoder, &target, &camera, settings, items);
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SIDE * 4), rows_per_image: None },
            },
            size,
        );
        queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        slice.get_mapped_range().unwrap().to_vec()
    };
    fn sample(frame: &[u8], x: u32, y: u32) -> &[u8] {
        let offset = ((y * SIDE + x) * 4) as usize;
        &frame[offset..offset + 4]
    }
    let bg = render(&settings, &[], None);
    let solid = render(&settings, &[item], None);
    if exact_face_colors {
        let face_groups = ViewSettings { show_groups: true, ..settings };
        assert_eq!(
            render(&face_groups, &[DrawItem { id: 8, ..item }], None),
            render(&face_groups, &[DrawItem { id: 9, ..item }], None),
            "the shared uniform face color matches individually uploaded colors"
        );
    }
    let orbit = Camera { yaw: 0.35, pitch: 0.22, ..camera };
    next_view.set(Some((target, orbit)));
    let after_orbit = render(&settings, &[item], None);
    assert_ne!(after_orbit, solid, "camera changes reach the shader");
    next_view.set(Some((target, orbit)));
    assert_eq!(render(&settings, &[item], None), after_orbit, "an unchanged piece retains its settings");

    let different_material = DrawItem { material: 1, ..item };
    next_view.set(Some((target, orbit)));
    assert_ne!(render(&settings, &[different_material], None), after_orbit, "a changed material uploads immediately");
    let wire = ViewSettings { wireframe: true, ..settings };
    let strong = render(&wire, &[item], None);
    let faint = render(&ViewSettings { wireframe_opacity: 0.2, ..wire }, &[item], None);
    assert_ne!(faint, strong, "wireframe opacity changes upload without a rebuild");
    let selected = render(&settings, &[item, rear], None);
    assert_ne!(
        render(&settings, &[DrawItem { active: false, ..item }, DrawItem { active: true, ..rear }], None),
        selected,
        "selection updates both pieces"
    );
    assert_eq!(render(&settings, &[item], None), solid, "restoring settings redraws the original colors");

    let smooth_settings = ViewSettings { anti_aliasing: true, ..settings };
    let smooth = render(&smooth_settings, &[item], None);
    assert_eq!(sample(&smooth, 32, 32), sample(&solid, 32, 32), "interior colors stay sharp");
    assert!(
        bg.as_chunks::<4>()
            .0
            .iter()
            .zip(solid.as_chunks::<4>().0)
            .zip(smooth.as_chunks::<4>().0)
            .any(|((background, original), filtered)| background == original && filtered != original),
        "anti-aliasing adds coverage along the silhouette"
    );
    modeling_depth.set(Some(-0.8));
    assert_eq!(render(&settings, &[item], None), solid, "a back-side crease is occluded");
    modeling_depth.set(Some(0.85));
    assert_ne!(render(&settings, &[item], None), solid, "a front-side crease stays visible");
    let hidden = ViewSettings { xray: true, xray_opacity: 0.0, xray_scope: XrayScope::AllVisible, ..settings };
    assert_eq!(render(&hidden, &[item], None), bg, "a fully transparent piece has no floating crease");
    seam_visible.set(true);
    modeling_depth.set(Some(-0.8));
    assert_eq!(render(&settings, &[item], None), solid, "a back-side UV seam is occluded");
    modeling_depth.set(Some(0.85));
    assert_ne!(render(&settings, &[item], None), solid, "a front-side UV seam stays visible");
    point_visible.set(true);
    let dot = render(&settings, &[item], None);
    assert_ne!(sample(&dot, 33, 33), sample(&solid, 33, 33), "off-axis pixel inside UV dot");
    assert_eq!(sample(&dot, 34, 34), sample(&solid, 34, 34), "corner outside UV dot");
    modeling_depth.set(Some(-0.8));
    assert_eq!(render(&settings, &[item], None), solid, "a back-side UV dot is occluded");
    modeling_depth.set(None);
    let mut xray = ViewSettings { xray: true, xray_scope: XrayScope::AllVisible, ..settings };
    let ghost = render(&xray, &[item], None);
    let center = |frame: &[u8]| sample(frame, SIDE / 2, SIDE / 2).to_vec();
    let jade_item = DrawItem { material: 1, ..item };
    let primitive = DrawItem { kind: oxy_render::DrawKind::TintedPreview, ..jade_item };
    let jade_center = center(&render(&settings, &[jade_item], None));
    assert_ne!(center(&render(&settings, &[primitive], None)), jade_center, "primitive previews normally tint blue");
    let untinted = DrawItem { kind: oxy_render::DrawKind::MaterialPreview, ..primitive };
    assert_eq!(center(&render(&settings, &[untinted], None)), jade_center, "untinted previews keep the material");
    let culled = ViewSettings { backface_culling: true, ..settings };
    let front_card = DrawItem { id: 4, ..item };
    assert_ne!(center(&render(&culled, &[front_card], None)), center(&bg), "front faces remain visible");
    for id in [6, 7] {
        let back_card = DrawItem { id, ..item };
        assert_ne!(center(&render(&settings, &[back_card], None)), center(&bg), "off draws both sides");
        assert_eq!(center(&render(&culled, &[back_card], None)), center(&bg), "on culls the back face");
    }
    let instance_card = DrawItem { id: 6, instances: Some(1), ..item };
    assert_ne!(center(&render(&culled, &[instance_card], None)), center(&bg), "surface instances stay double sided");

    let gradient = oxy_mesh::fur::Colors::new([255, 0, 0], Some([0, 0, 255]));
    let strand = DrawItem { id: 4, instances: Some(1), fur_colors: Some(gradient), ..item };
    let no_paint = ViewSettings { show_vertex_color: false, ..settings };
    let dyed = render(&no_paint, &[strand], None);
    let root = sample(&dyed, 32, 42);
    let tip = sample(&dyed, 32, 18);
    assert!(root[0] > root[2], "root should be red: {root:?}");
    assert!(tip[2] > tip[0], "tip should be blue: {tip:?}");
    let shifted = oxy_mesh::fur::Colors { center: 85, spread: 10, ..gradient };
    let shifted_frame = render(&no_paint, &[DrawItem { fur_colors: Some(shifted), ..strand }], None);
    let wide = oxy_mesh::fur::Colors { spread: 100, ..shifted };
    let wide_frame = render(&no_paint, &[DrawItem { fur_colors: Some(wide), ..strand }], None);
    let a = sample(&shifted_frame, 32, 18);
    let b = sample(&wide_frame, 32, 18);
    assert!(a[0] > a[2], "moving the transition toward the tip extends the red area: {a:?}");
    assert!(a[2] < b[2], "the narrower transition has less blue below its midpoint");
    let undyed = render(&no_paint, &[DrawItem { fur_colors: None, ..strand }], None);
    assert_ne!(sample(&undyed, 32, 42), root, "clearing custom colors restores the piece material");

    assert_ne!(center(&solid), center(&ghost));
    assert_ne!(center(&bg), center(&ghost));
    let srgb_to_linear = |byte: u8| {
        let value = f32::from(byte) / 255.0;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    for channel in 0..3 {
        let expected = srgb_to_linear(center(&bg)[channel]) * 0.65 + srgb_to_linear(center(&solid)[channel]) * 0.35;
        assert!((srgb_to_linear(center(&ghost)[channel]) - expected).abs() < 0.01);
    }
    assert_eq!(sample(&bg, 1, 1), sample(&ghost, 1, 1));
    let overlap = render(&xray, &[DrawItem { instances: Some(1), ..rear }, item], None);
    assert_eq!(center(&overlap), center(&ghost));

    xray.xray_scope = XrayScope::Inactive;
    let behind_active = render(&xray, &[item, DrawItem { id: 3, wireframe: true, ..rear }], None);
    assert_eq!(center(&behind_active), center(&solid));
    let operand = DrawItem { kind: oxy_render::DrawKind::OperandPreview, active: true, ..rear };
    let overlay = render(&settings, &[item, operand], None);
    let tinted = DrawItem { kind: oxy_render::DrawKind::TintedPreview, ..operand };
    let tinted = center(&render(&settings, &[tinted], None));
    assert_ne!(center(&overlay), center(&solid), "the Boolean operand is visible behind the result");
    for (channel, &tinted) in tinted[..3].iter().enumerate() {
        let expected = srgb_to_linear(center(&solid)[channel]) * 0.7 + srgb_to_linear(tinted) * 0.3;
        assert!((srgb_to_linear(center(&overlay)[channel]) - expected).abs() < 0.01);
    }
    assert_eq!(sample(&overlay, 1, 1), sample(&solid, 1, 1), "the overlay only covers the operand");
    assert_eq!(
        center(&render(&xray, &[rear], None)),
        center(&render(&ViewSettings { xray_scope: XrayScope::AllVisible, ..xray }, &[rear], None))
    );
    let opaque_rear = render(&settings, &[rear], None);
    xray.xray_scope = XrayScope::Active;
    assert_eq!(render(&xray, &[rear], None), opaque_rear);
    assert_eq!(center(&render(&xray, &[item], None)), center(&ghost));
    let invisible_active = ViewSettings { xray_opacity: 0.0, inactive_strength: 0.0, ..xray };
    assert_eq!(render(&invisible_active, &[item, rear], None), opaque_rear);

    xray.xray_scope = XrayScope::AllVisible;
    xray.xray_opacity = 0.0;
    assert_eq!(render(&xray, &[item], None), bg);

    xray.xray_opacity = 0.35;
    xray.ambient_occlusion = 0.7;
    xray.cavity = 0.6;
    xray.wireframe = true;
    xray.lighting.enabled = true;
    let combined = render(&xray, &[item, rear], None);
    assert_ne!(center(&combined), center(&bg));
    let reference = |overlay| ReferencePlane {
        pixels: [255, 0, 0, 255].into(),
        size: [1, 1],
        corners: [[-1.0, 1.0, 0.5, 1.0], [1.0, 1.0, 0.5, 1.0], [-1.0, -1.0, 0.5, 1.0], [1.0, -1.0, 0.5, 1.0]],
        opacity: 1.0,
        overlay,
    };
    assert_eq!(center(&render(&settings, &[item], Some(reference(false)))), center(&solid));
    let image_only = render(&settings, &[], Some(reference(false)));
    assert_eq!(center(&image_only), [255, 0, 0, 255]);
    let faded = ViewSettings { xray: true, xray_scope: XrayScope::AllVisible, ..settings };
    let through_mesh = render(&faded, &[item], Some(reference(false)));
    assert!(center(&through_mesh)[0] > center(&ghost)[0]);
    assert_eq!(center(&render(&settings, &[item], Some(reference(true)))), center(&image_only));
    for (ambient_occlusion, cavity) in [(1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let shaded = ViewSettings { ambient_occlusion, cavity, ..settings };
        let shaded_ghost = ViewSettings { xray: true, xray_scope: XrayScope::AllVisible, ..shaded };
        let through = render(&shaded_ghost, &[item], Some(reference(false)));
        assert_eq!(center(&through), center(&through_mesh));
        assert_eq!(sample(&through, 5, 5), sample(&through_mesh, 5, 5));

        // Ghosts behind an opaque piece must not change its shading or depth.
        let shaded_solid = render(&shaded, &[item], None);
        let inactive = ViewSettings { xray: true, xray_scope: XrayScope::Inactive, ..shaded };
        let mixed = render(&inactive, &[item, rear], None);
        assert_eq!(center(&mixed), center(&shaded_solid));
        assert!(center(&mixed)[..3].iter().any(|&channel| channel > 0));
        assert_eq!(sample(&mixed, 5, 5), sample(&bg, 5, 5));
    }
    let transparent = ReferencePlane { pixels: [255, 0, 0, 128].into(), opacity: 0.5, ..reference(true) };
    let alpha = 0.5 * 128.0 / 255.0;
    let over_mesh = center(&render(&settings, &[item], Some(transparent)));
    for (channel, (out, original)) in over_mesh.into_iter().zip(center(&solid)).take(3).enumerate() {
        let source = if channel == 0 { alpha } else { 0.0 };
        let expected = srgb_to_linear(original) * (1.0 - alpha) + source;
        assert!((srgb_to_linear(out) - expected).abs() < 0.01);
    }
    // A second pane preserves the first pane's output, but starts with
    // empty X-ray scratch textures even when its geometry misses the pane.
    let flat = ViewSettings { background_style: oxy_render::BackgroundStyle::Flat, ..faded };
    let flat_bg = render(&flat, &[], None);
    let seeded = render(&flat, &[item], None);
    let offset_camera = Camera { target: Vec3::X * 20.0, ..camera };
    next_view.set(Some((RenderTarget { viewport: [28.0, 4.0, 32.0, 56.0], clear: false, ..target }, offset_camera)));
    let second = render(&flat, &[item], None);
    assert_eq!(sample(&second, 25, 32), sample(&seeded, 25, 32));
    assert_eq!(sample(&second, 32, 32), sample(&flat_bg, 32, 32));

    // Refraction must sample the available background, respect opaque
    // depth, and leave the viewport outside the glass unchanged.
    use oxy_render::GlassMaterial;
    let board = || ReferencePlane {
        size: [16, 16],
        pixels: (0..256)
            .flat_map(|i| {
                let c = if (i % 16 + i / 16) % 2 == 0 { 28 } else { 230 };
                [c, c, c, 255]
            })
            .collect::<Vec<_>>()
            .into(),
        ..reference(false)
    };
    let plain = render(&settings, &[], Some(board()));
    let clear = render(&settings, &[DrawItem { glass: Some(GlassMaterial::CLEAR), ..item }], Some(board()));
    let frosted = render(&settings, &[DrawItem { glass: Some(GlassMaterial::FROSTED), ..item }], Some(board()));
    let neutral = render(
        &settings,
        &[DrawItem { glass: Some(GlassMaterial { ior: 1.0, roughness: 0.0, ..GlassMaterial::CLEAR }), ..item }],
        Some(board()),
    );
    let gradient = |frame: &[u8]| {
        (23..41)
            .flat_map(|y| (23..40).map(move |x| u32::from(sample(frame, x, y)[0].abs_diff(sample(frame, x + 1, y)[0]))))
            .sum::<u32>()
    };
    assert_eq!(plain, neutral);
    assert_ne!(clear, plain);
    assert!(gradient(&frosted) < gradient(&clear));
    assert_eq!(sample(&plain, 5, 5), sample(&clear, 5, 5));
    let occluded = render(&settings, &[item, DrawItem { glass: Some(GlassMaterial::CLEAR), ..rear }], Some(board()));
    assert_eq!(center(&solid), center(&occluded));
    let shaded_glass = render(
        &ViewSettings { ambient_occlusion: 0.7, cavity: 0.6, ..settings },
        &[DrawItem { glass: Some(GlassMaterial::CLEAR), ..item }],
        Some(board()),
    );
    assert_eq!(clear, shaded_glass, "without opaque meshes the background has no AO");

    // With refraction and Fresnel disabled, the tint should follow just the
    // distance through the sphere. A flat background makes that measurable.
    let white = || ReferencePlane { pixels: [255; 4].into(), ..reference(false) };
    let tint = GlassMaterial { tint: [100, 200, 255], ior: 1.0, roughness: 0.0, ..GlassMaterial::CLEAR };
    let body = GlassMaterial { absorption: 1.0, ..tint };
    let tinted = DrawItem { glass: Some(tint), ..item };
    let absorbing = DrawItem { glass: Some(body), ..item };
    let uniform = render(&settings, &[tinted], Some(white()));
    let thickness = render(&settings, &[absorbing], Some(white()));
    assert!(center(&thickness)[0] + 15 < center(&uniform)[0]);
    assert_eq!(center(&thickness)[2], 255);
    assert!(
        (33..56).any(|x| {
            sample(&uniform, x, 32) == center(&uniform) && sample(&thickness, x, 32)[0] > center(&uniform)[0] + 10
        }),
        "the sphere should transmit more of the background close to its edge"
    );

    let orthographic = Camera { orthographic: true, ..camera };
    next_view.set(Some((target, orthographic)));
    let ortho = render(&settings, &[absorbing], Some(white()));
    assert!(center(&ortho)[0].abs_diff(center(&thickness)[0]) <= 2);

    let absorbing_rear = DrawItem { glass: Some(body), ..rear };
    for items in [[absorbing_rear, absorbing], [absorbing, absorbing_rear]] {
        assert_eq!(center(&render(&settings, &items, Some(white()))), center(&thickness));
    }
    let open_uniform = render(&settings, &[DrawItem { id: 4, ..tinted }], Some(white()));
    let open_thickness = render(&settings, &[DrawItem { id: 4, ..absorbing }], Some(white()));
    assert_ne!(center(&open_uniform), [255; 4]);
    assert_eq!(open_uniform, open_thickness, "an open sheet falls back to uniform tint");
    let instance = render(&settings, &[DrawItem { instances: Some(1), ..absorbing }], Some(white()));
    assert_eq!(instance, uniform, "instances fall back to uniform tint");

    let exit_clear = GlassMaterial { exit_refraction: true, ..GlassMaterial::CLEAR };
    let exit_frost = GlassMaterial { exit_refraction: true, ..GlassMaterial::FROSTED };
    let sphere_exit = DrawItem { glass: Some(exit_clear), ..item };
    let lens = render(&settings, &[sphere_exit], Some(board()));
    let frosted_lens = render(&settings, &[DrawItem { glass: Some(exit_frost), ..item }], Some(board()));
    assert_ne!(lens, plain);
    assert_ne!(lens, clear);
    assert!(gradient(&frosted_lens) < gradient(&lens));
    assert_eq!(sample(&plain, 5, 5), sample(&lens, 5, 5));
    let flat_lens = render(&settings, &[DrawItem { id: 4, ..sphere_exit }], Some(board()));
    let flat_entry = render(&settings, &[DrawItem { id: 4, glass: Some(GlassMaterial::CLEAR), ..item }], Some(board()));
    assert_eq!(flat_lens, flat_entry, "an open surface lacks an exit");
    let instanced_lens = render(&settings, &[DrawItem { instances: Some(1), ..sphere_exit }], Some(board()));
    assert_eq!(instanced_lens, clear);

    // Parallel sides reverse the change in angle. A slab this thin should
    // shift the checkerboard by much less than the single-entry effect.
    let pane_error = |frame: &[u8], baseline: &[u8]| {
        (23..41)
            .flat_map(|y| (23..41).map(move |x| u32::from(sample(frame, x, y)[0].abs_diff(sample(baseline, x, y)[0]))))
            .sum::<u32>()
    };
    let pane_entry = DrawItem { id: 5, glass: Some(GlassMaterial::CLEAR), ..item };
    let pane_exit = DrawItem { glass: Some(exit_clear), ..pane_entry };
    for projection in [camera, orthographic] {
        let mut render_pane = |items: &[DrawItem]| {
            next_view.set(Some((target, projection)));
            render(&settings, items, Some(board()))
        };
        let board = render_pane(&[]);
        let entry_error = pane_error(&render_pane(&[pane_entry]), &board);
        let exit_error = pane_error(&render_pane(&[pane_exit]), &board);
        assert!(exit_error * 2 < entry_error, "entry error {entry_error}, exit error {exit_error}");
    }

    let hidden_lens = render(&settings, &[item, DrawItem { id: 2, ..sphere_exit }], Some(board()));
    assert_eq!(center(&hidden_lens), center(&solid));
    let rear_lens = DrawItem { id: 2, ..sphere_exit };
    for items in [[rear_lens, sphere_exit], [sphere_exit, rear_lens]] {
        let overlapping = render(&settings, &items, Some(board()));
        assert_eq!(center(&overlapping), center(&lens));
    }

    // Put a frosted lens across the split. Even taps beyond the pane edge
    // must stay blue or neutral, and drawing the second pane preserves the first.
    let left = RenderTarget { viewport: [4.0, 4.0, 28.0, 56.0], ..target };
    let right = RenderTarget { viewport: [32.0, 4.0, 28.0, 56.0], clear: false, ..target };
    let first_camera = Camera { target: -Vec3::X * 0.67, ..orthographic };
    let second_camera = Camera { target: Vec3::X * 0.67, ..orthographic };
    let glass = DrawItem { glass: Some(exit_frost), ..item };
    for anti_aliasing in [false, true] {
        let pane_settings = ViewSettings { background: [0.8, 0.0, 0.0], anti_aliasing, ..settings };
        next_view.set(Some((left, first_camera)));
        let left_pixels = render(&pane_settings, &[glass], Some(reference(false)));
        let blue = ReferencePlane { pixels: [0, 0, 255, 255].into(), ..reference(false) };
        next_view.set(Some((right, second_camera)));
        let split = render(&pane_settings, &[glass], Some(blue));
        for y in 4..60 {
            for x in 4..32 {
                assert_eq!(sample(&split, x, y), sample(&left_pixels, x, y));
            }
        }
        let divider_pixels = || (32..38).map(|x| sample(&split, x, 32));
        assert!(divider_pixels().any(|pixel| pixel[0] > 0));
        assert!(divider_pixels().all(|pixel| pixel[0] == pixel[1] && pixel[2] > pixel[0]));
    }

    // Completing a triangle changes only its own pixels. Replacing the
    // selection must also clear the old fill without touching mesh UVs.
    const COMPLETE: u32 = oxy_render::UvInspection::COMPLETE_FACE;
    let mapped = DrawItem { id: 7, ..item };
    let card = render(&settings, &[mapped], None);
    fill.set(Some((&[COMPLETE, 1][..], 1)));
    let a = render(&settings, &[mapped], None);
    fill.set(Some((&[1, COMPLETE][..], 2)));
    let b = render(&settings, &[mapped], None);
    for (x, y) in [(24, 24), (40, 40)] {
        let original = sample(&card, x, y);
        let first = sample(&a, x, y);
        let second = sample(&b, x, y);
        assert_ne!(first == original, second == original);
        let tint = if first == original { second } else { first };
        assert!(tint[0] > tint[2], "warm selection tint: {tint:?}");
    }
    // UV checks tint only flagged triangles. Switching checks replaces
    // cached labels even when the piece and UV coordinates do not change.
    const COOL: u32 = oxy_render::UvInspection::check_tint([74, 161, 255]);
    const WARM: u32 = oxy_render::UvInspection::check_tint([255, 128, 44]);
    fill_mode.set(oxy_render::UvInspection::CHECKS);
    fill.set(Some((&[COOL, 1][..], 3)));
    let cool = render(&settings, &[mapped], None);
    fill.set(Some((&[1, WARM][..], 4)));
    let warm = render(&settings, &[mapped], None);
    for (x, y) in [(24, 24), (40, 40)] {
        let original = sample(&card, x, y);
        let low = sample(&cool, x, y);
        let high = sample(&warm, x, y);
        assert_ne!(low == original, high == original);
        if low != original {
            assert!(low[2] > low[0]);
        } else {
            assert!(high[0] > high[2]);
        }
    }
    fill.set(None);

    // The same unmapped card can split, focus and rejoin without changing its UV version.
    assert!(!open.has_uvs());
    let show = |ids: &'static [u32], revision, selected| {
        regions.set(Some(oxy_render::SeamRegionPreview { ids, revision, selected }));
    };
    show(&[1, 1], 1, None);
    let joined = render(&settings, &[front_card], None);
    show(&[1, 2], 2, None);
    let split = render(&settings, &[front_card], None);
    assert_ne!(joined, split);
    show(&[1, 2], 2, Some(1));
    assert_ne!(split, render(&settings, &[front_card], None));
    show(&[1, 1], 3, None);
    assert_eq!(joined, render(&settings, &[front_card], None));

    // The diagnostic tint must change even when connectivity is unchanged.
    const BAD: u32 = oxy_render::SeamRegionPreview::checked_label(1, true);
    const GOOD: u32 = oxy_render::SeamRegionPreview::checked_label(1, false);
    show(&[BAD, BAD], 4, None);
    let failed = render(&settings, &[front_card], None);
    show(&[BAD, BAD], 4, Some(1));
    assert_eq!(failed, render(&settings, &[front_card], None));
    show(&[GOOD, GOOD], 5, None);
    let fixed = render(&settings, &[front_card], None);
    assert_ne!(failed, fixed);
    show(&[BAD, BAD], 6, None);
    assert_eq!(failed, render(&settings, &[front_card], None));
}
