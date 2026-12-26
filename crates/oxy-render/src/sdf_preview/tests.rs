use super::Scene;
use crate::{BackgroundStyle, Camera, DrawItem, DrawKind, RenderTarget, SdfPreview, ViewSettings, ViewportRenderer};
use glam::{Vec2, Vec3};
use oxy_mesh::sdf::{
    BlendProfile, EdgeProfile, Group, OperandMirrors, OperandStyle, OperandStyles, OperandSymmetry, Operation,
    Primitive, Shape, SplinePoints, Stack,
};
use oxy_mesh::symmetry::Axis;
use std::cell::Cell;

#[test]
#[ignore = "requires a wgpu adapter"]
fn sdf_preview_matches_the_contour_and_shares_mesh_depth() {
    compare_preview(false);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn nested_sdf_preview_matches_reference_and_bake() {
    compare_preview(true);
}

fn compare_preview(nested: bool) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: adapter.limits(),
        required_features: adapter.features() & crate::optional_features(),
        ..Default::default()
    }))
    .unwrap();

    const SIDE: u32 = 128;
    let size = wgpu::Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: 1 };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("SDF viewport test target"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let target = RenderTarget { view: &view, size: (SIDE, SIDE), viewport: [9.0, 6.0, 111.0, 112.0], clear: true };
    let mut renderer = ViewportRenderer::new(&device, &queue, format);

    let shapes = [
        Primitive::new(
            Shape::RoundedBox { size: Vec3::new(1.8, 1.4, 1.1), rounding: 0.17, degrees: Vec3::Z * 10.0 },
            Vec3::ZERO,
            Operation::Add,
        ),
        Primitive {
            blend: 0.16,
            ..Primitive::new(
                Shape::Capsule { radius: 0.36, length: 0.45, degrees: Vec3::Z * 22.0 },
                Vec3::X * 0.85,
                Operation::Add,
            )
        },
        Primitive {
            blend: 0.022,
            ..Primitive::new(
                Shape::Cylinder { radius: 0.12, height: 1.7, degrees: Vec3::X * 90.0 },
                Vec3::X * 0.28,
                Operation::Subtract,
            )
        },
        Primitive::new(Shape::Sphere { radius: 1.1 }, Vec3::ZERO, Operation::Intersect),
        Primitive {
            enabled: false,
            ..Primitive::new(Shape::Box { size: Vec3::splat(8.0), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add)
        },
    ];
    let mut contour = oxy_vdb::model::mesh(&shapes, 112).unwrap().unwrap();
    let mut sphere = oxy_mesh::primitives::icosphere(4, 1.0);
    let plate = |z| {
        oxy_mesh::Mesh::new(
            [Vec3::new(-1.4, -0.8, z), Vec3::new(1.4, -0.8, z), Vec3::new(1.4, 0.8, z), Vec3::new(-1.4, 0.8, z)]
                .to_vec(),
            vec![[0, 1, 2], [0, 2, 3]],
        )
    };
    let mut front = plate(0.8);
    let mut rear = plate(-0.8);
    let mut crossing = plate(0.48);
    for (id, mesh) in [(1, &mut contour), (2, &mut front), (3, &mut rear), (4, &mut sphere), (5, &mut crossing)] {
        renderer.sync(&device, &queue, id, mesh, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    }
    let jade = crate::matcap::generate(crate::MatcapPreset::Jade, crate::MATCAP_SIZE);
    renderer.set_material_slot(&queue, 1, &jade);
    let mesh = DrawItem {
        id: 1,
        active: true,
        kind: DrawKind::MaterialPreview,
        material: 0,
        instances: None,
        wireframe: false,
        color_map: false,
        fur_colors: None,
        glass: None,
    };
    let front = DrawItem { id: 2, material: 1, kind: DrawKind::Piece, ..mesh };
    let rear = DrawItem { id: 3, ..front };
    let crossing = DrawItem { id: 5, ..front };
    let sphere = DrawItem { id: 4, ..mesh };
    let settings = ViewSettings {
        ambient_occlusion: 0.0,
        cavity: 0.0,
        background_style: BackgroundStyle::Flat,
        background: [0.0; 3],
        ..Default::default()
    };
    let force_full_evaluation = Cell::new(false);
    let mirrors = Cell::new(OperandMirrors::default());
    let styles = Cell::new(OperandStyles::default());
    use oxy_mesh::sdf::ColorBlendMode;
    let mode = Cell::new(ColorBlendMode::Legacy);
    let render_stack = |renderer: &mut ViewportRenderer,
                        camera: &Camera,
                        settings: &ViewSettings,
                        items: &[DrawItem],
                        stack: Option<(Stack<'_>, bool)>| {
        renderer.set_sdf_preview_with_appearance(
            &device,
            stack.map(|(stack, interactive)| SdfPreview {
                stack,
                material: 0,
                matcap_color: [1.0; 4],
                tinted: false,
                interactive,
            }),
            mirrors.get(),
            styles.get().appearance(mode.get()),
        );
        if force_full_evaluation.get()
            && let Some(scene) = renderer.sdf_preview.as_mut().and_then(|pass| pass.scene.as_mut())
        {
            scene.flags[3] = 0;
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIDE * SIDE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.render(&device, &queue, &mut encoder, &target, camera, settings, items);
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
        slice.get_mapped_range().unwrap().as_chunks::<4>().0.to_vec()
    };
    let camera = Camera { yaw: 0.0, pitch: 0.0, distance: 3.2, ..Camera::default() };
    let visible = |rgba: &[u8; 4]| rgba[0] != 0 || rgba[1] != 0 || rgba[2] != 0;
    let similarity = |a: &[[u8; 4]], b: &[[u8; 4]]| {
        let common = a.iter().zip(b).filter(|(a, b)| visible(a) && visible(b)).count();
        let union = a.iter().zip(b).filter(|(a, b)| visible(a) || visible(b)).count();
        (common, union)
    };
    // Two transformed ancestors cancel. Only the inner group cuts the
    // body. This also checks sibling masks after returning from a cutter.
    if nested {
        let size = Vec3::new(1.8, 1.4, 0.6);
        for (resolution, shape) in [
            (56, Shape::Box { size, degrees: Vec3::ZERO }),
            (96, Shape::RoundedBox { size, rounding: 0.1, degrees: Vec3::ZERO }),
        ] {
            let body = Primitive::new(shape, Vec3::ZERO, Operation::Add);
            let hole = Primitive::new(
                Shape::Cylinder { radius: 0.16, height: 1.6, degrees: Vec3::X * 90.0 },
                Vec3::X * 0.42,
                Operation::Add,
            );
            let paint = Primitive::new(Shape::Sphere { radius: 0.24 }, Vec3::Z * 0.3, Operation::Add);
            let rows = [body, hole, paint];
            let groups = [
                Group { scale: 2., center: Vec3::Y, ..Group::new(0, 3, Vec3::ZERO) },
                Group { scale: 0.5, center: -Vec3::Y * 0.5, ..Group::new(0, 3, Vec3::ZERO).with_parent(0) },
                Group {
                    operation: Operation::Subtract,
                    symmetry: OperandSymmetry::Mirror { axis: Axis::X, width: 0.03, profile: BlendProfile::Smooth },
                    ..Group::new(1, 1, Vec3::ZERO).with_parent(1)
                },
                Group::new(2, 1, Vec3::ZERO).with_parent(1),
            ];
            let stack = Stack { primitives: &rows, groups: &groups };
            let mut colors = OperandStyles::default();
            colors.shapes[0].color = Some([225, 40, 20]);
            colors.groups[3] = OperandStyle { paint_only: true, color: Some([10, 20, 240]) };
            styles.set(colors);
            let mut baked =
                oxy_vdb::model::bake_stack_with_styles(None, stack, &colors, &[], resolution, false).unwrap().unwrap();
            renderer.sync(&device, &queue, u64::from(resolution), &mut baked, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
            let raster = render_stack(
                &mut renderer,
                &camera,
                &settings,
                &[DrawItem { id: u64::from(resolution), ..mesh }],
                None,
            );
            let ray = render_stack(&mut renderer, &camera, &settings, &[], Some((stack, false)));
            let (common, union) = similarity(&raster, &ray);
            eprintln!("nested {resolution} coverage {common}/{union}");
            assert!(union > 1000);
            if resolution == 96 {
                assert!(common * 100 > union * 97);
            } else {
                // At 56 cells a single voxel spans about two pixels on
                // the front face. Check the whole silhouette both ways.
                let side = SIDE as usize;
                let viewport = Vec2::new(target.viewport[2], target.viewport[3]);
                let project = |x| camera.project(Vec3::new(x, 0., size.z / 2.), viewport).unwrap().x;
                let radius = ((project(size.x / 2.) - project(-size.x / 2.)) / resolution as f32).ceil() as usize;
                for (a, b) in [(&ray, &raster), (&raster, &ray)] {
                    for (i, _) in a.iter().enumerate().filter(|(_, pixel)| visible(pixel)) {
                        let (x, y) = (i % side, i / side);
                        assert!((y.saturating_sub(radius)..=(y + radius).min(side - 1)).any(|row| {
                            b[row * side + x.saturating_sub(radius)..=row * side + (x + radius).min(side - 1)]
                                .iter()
                                .any(visible)
                        }));
                    }
                }
            }
            let mid = ray[62 * SIDE as usize + 64];
            assert!(mid[2] > mid[0]);
            let roots = [groups[2], groups[3]].map(|g| Group { parent: None, ..g });
            let reference = Stack { primitives: &rows, groups: &roots };
            colors.groups[1] = colors.groups[3];
            colors.groups[3] = OperandStyle::default();
            styles.set(colors);
            assert!(ray == render_stack(&mut renderer, &camera, &settings, &[], Some((reference, false))));
            let expected = oxy_vdb::model::bake_stack_with_styles(None, reference, &colors, &[], resolution, false)
                .unwrap()
                .unwrap();
            assert_eq!(baked.positions, expected.positions);
            assert_eq!(baked.triangles, expected.triangles);
            assert_eq!(baked.color, expected.color);
        }
        return;
    }
    for view in [camera, Camera { yaw: 0.21, pitch: -0.16, orthographic: true, ..camera }] {
        let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
        let ray = render_stack(&mut renderer, &view, &settings, &[], Some((Stack::flat(&shapes), false)));
        let moving = render_stack(&mut renderer, &view, &settings, &[], Some((Stack::flat(&shapes), true)));
        let (common, union) = similarity(&raster, &ray);
        assert!(union > 1000 && common * 100 > union * 97, "silhouette overlap {common}/{union}");
        let (common, union) = similarity(&moving, &ray);
        assert!(common * 1000 > union * 995, "moving silhouette overlap {common}/{union}");
        assert_eq!(
            render_stack(&mut renderer, &view, &settings, &[], Some((Stack::flat(&shapes), false))),
            ray,
            "settled redraw"
        );
    }

    // Post-processing the Dual Contouring mesh must preserve the ray
    // silhouette and the small through-hole at both marching budgets.
    let mut smoothed = oxy_vdb::model::bake_colored_stack_with_options(
        Stack::flat(&shapes),
        OperandMirrors::default(),
        &OperandStyles::default(),
        112,
        false,
        oxy_mesh::sdf::BakeOptions { smooth_passes: 4 },
    )
    .unwrap()
    .unwrap();
    renderer.sync(&device, &queue, 81, &mut smoothed, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    let smooth_pixels = render_stack(&mut renderer, &camera, &settings, &[DrawItem { id: 81, ..mesh }], None);
    for interactive in [true, false] {
        let preview = render_stack(&mut renderer, &camera, &settings, &[], Some((Stack::flat(&shapes), interactive)));
        let (common, union) = similarity(&smooth_pixels, &preview);
        eprintln!("smoothed contour interactive={interactive} silhouette {common}/{union}");
        assert!(union > 1000 && common * 100 > union * 97);
    }
    let raster = render_stack(&mut renderer, &camera, &settings, &[mesh], None);
    let ray = render_stack(&mut renderer, &camera, &settings, &[], Some((Stack::flat(&shapes), false)));
    let see_front = render_stack(&mut renderer, &camera, &settings, &[front], Some((Stack::flat(&shapes), false)));
    let only_front = render_stack(&mut renderer, &camera, &settings, &[front], None);
    let see_rear = render_stack(&mut renderer, &camera, &settings, &[rear], Some((Stack::flat(&shapes), false)));
    let only_rear = render_stack(&mut renderer, &camera, &settings, &[rear], None);
    let index = |p: Vec3| {
        let offset = Vec2::new(target.viewport[0], target.viewport[1]);
        let size = Vec2::new(target.viewport[2], target.viewport[3]);
        let pixel = (camera.project(p, size).unwrap() + offset).floor().as_uvec2();
        (pixel.y * SIDE + pixel.x) as usize
    };
    let solid = index(Vec3::new(-0.3, 0.0, 0.3));
    assert!(visible(&ray[solid]));
    assert_eq!(see_front[solid], only_front[solid]);
    assert_eq!(see_rear[solid], ray[solid]);
    let hole = index(Vec3::X * 0.28);
    assert!(!visible(&raster[hole]) && !visible(&ray[hole]) && !visible(&smooth_pixels[hole]));
    assert_eq!(see_rear[hole], only_rear[hole]);

    let moving = render_stack(&mut renderer, &camera, &settings, &[], Some((Stack::flat(&shapes), true)));
    let moving_front = render_stack(&mut renderer, &camera, &settings, &[front], Some((Stack::flat(&shapes), true)));
    let moving_rear = render_stack(&mut renderer, &camera, &settings, &[rear], Some((Stack::flat(&shapes), true)));
    assert_eq!(moving_front[solid], only_front[solid]);
    assert_eq!(moving_rear[solid], moving[solid]);
    assert!(!visible(&moving[hole]));
    assert_eq!(moving_rear[hole], only_rear[hole]);

    // Where the polygon plate crosses the SDF itself, compare which surface
    // wins the depth test, including the rim of the thin subtraction.
    let full_crossing =
        render_stack(&mut renderer, &camera, &settings, &[crossing], Some((Stack::flat(&shapes), false)));
    let moving_crossing =
        render_stack(&mut renderer, &camera, &settings, &[crossing], Some((Stack::flat(&shapes), true)));
    let plate_pixels = render_stack(&mut renderer, &camera, &settings, &[crossing], None);
    let mut changed = 0;
    let mut overlap = 0;
    for ((full, moving), plate) in full_crossing.iter().zip(&moving_crossing).zip(&plate_pixels) {
        if visible(plate) {
            overlap += 1;
            changed += usize::from((full == plate) != (moving == plate));
        }
    }
    assert!(overlap > 1000 && changed * 100 < overlap, "polygon depth differs at {changed}/{overlap} samples");

    let ball = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
    let empty = [ball, Primitive { operation: Operation::Subtract, ..ball }];
    let background = render_stack(&mut renderer, &camera, &settings, &[], None);
    assert_eq!(render_stack(&mut renderer, &camera, &settings, &[], Some((Stack::flat(&empty), false))), background);

    assert_eq!(render_stack(&mut renderer, &camera, &settings, &[], Some((Stack::flat(&empty), true))), background);

    let inside = Camera { distance: 0.45, ..camera };
    let ray = render_stack(&mut renderer, &inside, &settings, &[], Some((Stack::flat(&[ball]), false)));
    let raster = render_stack(&mut renderer, &inside, &settings, &[sphere], None);
    let center = 62 * SIDE as usize + 64;
    assert!(visible(&ray[center]) && visible(&raster[center]));
    assert!(ray[center].iter().zip(&raster[center]).all(|(&a, &b)| a.abs_diff(b) < 6));

    let moving_inside = render_stack(&mut renderer, &inside, &settings, &[], Some((Stack::flat(&[ball]), true)));
    assert!(moving_inside[center].iter().zip(&ray[center]).all(|(&a, &b)| a.abs_diff(b) < 4));

    // The normal and linear depth targets must also be populated for the
    // existing post-processing path, even with no polygon draw items.
    let shaded = ViewSettings { anti_aliasing: true, cavity: 0.8, ambient_occlusion: 0.7, ..settings };
    let shaded_ray = render_stack(&mut renderer, &camera, &shaded, &[], Some((Stack::flat(&shapes), false)));
    assert!(visible(&shaded_ray[solid]));
    let shaded_moving = render_stack(&mut renderer, &camera, &shaded, &[], Some((Stack::flat(&shapes), true)));
    assert!(visible(&shaded_moving[solid]));

    // Mix far and near operands in stack order. The cylindrical intersection
    // trims the blended pair, and the rounded box after it adds new volume.
    let dispersed = skipping_fixture(&shapes);
    assert_ne!(
        Scene::new(
            SdfPreview {
                stack: Stack::flat(&dispersed),
                material: 0,
                matcap_color: [1.0; 4],
                tinted: false,
                interactive: false
            },
            OperandMirrors::default(),
            &OperandStyles::default(),
        )
        .unwrap()
        .flags[3],
        0
    );
    for view in [camera, Camera { orthographic: true, yaw: -0.36, pitch: 0.25, ..camera }, inside] {
        for moving in [false, true] {
            force_full_evaluation.set(true);
            let reference =
                render_stack(&mut renderer, &view, &shaded, &[crossing], Some((Stack::flat(&dispersed), moving)));
            force_full_evaluation.set(false);
            let optimized =
                render_stack(&mut renderer, &view, &shaded, &[crossing], Some((Stack::flat(&dispersed), moving)));
            assert!(
                reference.iter().zip(&optimized).all(|(a, b)| a == b),
                "shape skipping changed the render, camera {view:?}, moving {moving}"
            );
        }
    }
    let mut disjoint = dispersed;
    // An intersection that is completely outside the accumulated field
    // must still erase that field, even though its own bounds are far away.
    disjoint.push(Primitive::new(
        Shape::Box { size: Vec3::splat(0.3), degrees: Vec3::ZERO },
        Vec3::new(50.0, 30.0, 40.0),
        Operation::Intersect,
    ));
    for moving in [false, true] {
        assert_eq!(
            render_stack(&mut renderer, &camera, &settings, &[], Some((Stack::flat(&disjoint), moving))),
            background
        );
    }
    let grouped_shapes = [
        Primitive::new(
            Shape::RoundedBox { size: Vec3::new(1.9, 1.6, 1.1), rounding: 0.11, degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        ),
        Primitive::new(Shape::Capsule { radius: 0.16, length: 1.7, degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add),
        Primitive {
            blend: 0.10,
            ..Primitive::new(
                Shape::Cylinder { radius: 0.15, height: 1.8, degrees: Vec3::ZERO },
                Vec3::X * 0.23,
                Operation::Add,
            )
        },
        Primitive { blend: 0.18, ..Primitive::new(Shape::Sphere { radius: 1.12 }, Vec3::ZERO, Operation::Intersect) },
    ];
    let group = Group {
        center: Vec3::X * 0.21,
        degrees: Vec3::X * 90.0,
        scale: 1.28,
        blend: 0.05,
        operation: Operation::Subtract,
        ..Group::new(1, 2, Vec3::ZERO)
    };
    let group_stack = Stack { primitives: &grouped_shapes, groups: &[group] };
    let mut contour = oxy_vdb::model::bake_stack(None, group_stack, &[], 128, false).unwrap().unwrap();
    assert!(contour.raycast(group.center + Vec3::Z, Vec3::NEG_Z).is_none(), "the transformed group cuts through");
    assert!(contour.raycast(Vec3::new(-0.4, 0.0, 1.0), Vec3::NEG_Z).is_some());
    // Finish the previous readbacks before replacing the polygon reference.
    renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    let raster = render_stack(&mut renderer, &camera, &settings, &[mesh], None);
    for moving in [false, true] {
        let ray = render_stack(&mut renderer, &camera, &settings, &[], Some((group_stack, moving)));
        let (common, union) = similarity(&raster, &ray);
        assert!(union > 1000 && common * 100 > union * 97, "group silhouette overlap {common}/{union}");
        let hole = index(group.center);
        assert!(!visible(&raster[hole]) && !visible(&ray[hole]), "the group tunnel stays open");
    }
    let group_solid = Group { start: 0, operation: Operation::Add, ..group };
    let only_group = Stack { primitives: &grouped_shapes[1..3], groups: &[group_solid] };
    let added = render_stack(&mut renderer, &camera, &settings, &[], Some((only_group, false)));
    assert!(visible(&added[index(group.center)]), "a group can seed the main stack");

    let intersect_group = Group { operation: Operation::Intersect, ..group };
    let intersect = Stack { primitives: &grouped_shapes, groups: &[intersect_group] };
    let overlap = render_stack(&mut renderer, &camera, &settings, &[], Some((intersect, false)));
    assert!(visible(&overlap[index(group.center)]));
    assert!(!visible(&overlap[index(Vec3::NEG_X * 0.4)]));

    // An asymmetric, transformed group keeps its internal tunnel on each
    // side. The Group's subtract acts once after mirroring the entire field.
    let mirror_group = Group { center: Vec3::new(0.49, 0.08, 0.12), ..group };
    let mirrored = Stack { primitives: &grouped_shapes[..3], groups: &[mirror_group] };
    let mut planes = OperandMirrors::default();
    planes.groups[0] = Some(Axis::X);
    mirrors.set(planes);
    let mut contour = oxy_vdb::model::bake_mirrored_stack(mirrored, planes, 128, false).unwrap().unwrap();
    renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    let raster = render_stack(&mut renderer, &camera, &settings, &[mesh], None);
    for moving in [false, true] {
        let ray = render_stack(&mut renderer, &camera, &settings, &[], Some((mirrored, moving)));
        let (common, union) = similarity(&raster, &ray);
        assert!(union > 1000 && common * 100 > union * 97, "mirrored group overlap {common}/{union}");
        for x in [-mirror_group.center.x, mirror_group.center.x] {
            let hole = index(Vec3::new(x, mirror_group.center.y, 0.0));
            assert!(!visible(&raster[hole]) && !visible(&ray[hole]), "both reflected cuts stay open");
        }
    }

    // First-operand reflection exercises the flat-stack shortcut as well.
    let primitive = [Primitive::new(
        Shape::Capsule { radius: 0.19, length: 0.52, degrees: Vec3::Z * 31.0 },
        Vec3::new(0.54, 0.20, 0.0),
        Operation::Add,
    )];
    planes.groups[0] = None;
    planes.shapes[0] = Some(Axis::X);
    mirrors.set(planes);
    let mirrored = Stack::flat(&primitive);
    let mut contour = oxy_vdb::model::bake_mirrored_stack(mirrored, planes, 128, false).unwrap().unwrap();
    renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    let raster = render_stack(&mut renderer, &camera, &settings, &[mesh], None);
    let ray = render_stack(&mut renderer, &camera, &settings, &[], Some((mirrored, false)));
    let (common, union) = similarity(&raster, &ray);
    assert!(union > 300 && common * 100 > union * 97, "mirrored primitive overlap {common}/{union}");
    assert!(visible(&ray[index(primitive[0].center)]));
    assert!(visible(&ray[index(primitive[0].center * Vec3::new(-1.0, 1.0, 1.0))]));

    // Match the CPU contour for a cone in either direction and a frustum
    // with two different caps. Use a rotated profile to exercise local Y.
    mirrors.set(OperandMirrors::default());
    for (bottom_radius, top_radius) in [(0.57, 0.0), (0.0, 0.57), (0.65, 0.22)] {
        let tapered = [Primitive::new(
            Shape::TaperedCylinder { bottom_radius, top_radius, height: 1.55, degrees: Vec3::new(18.0, 0.0, 22.0) },
            Vec3::new(0.12, 0.06, 0.0),
            Operation::Add,
        )];
        let stack = Stack::flat(&tapered);
        let mut contour = oxy_vdb::model::bake_stack(None, stack, &[], 128, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let raster = render_stack(&mut renderer, &camera, &settings, &[mesh], None);
        for moving in [false, true] {
            let ray = render_stack(&mut renderer, &camera, &settings, &[], Some((stack, moving)));
            let (common, union) = similarity(&raster, &ray);
            assert!(
                union > 400 && common * 100 > union * 97,
                "taper silhouette {bottom_radius}/{top_radius}, moving {moving}: {common}/{union}"
            );
        }
    }

    let degrees = Vec3::new(26.0, 18.0, 20.0);
    let size = Vec3::new(1.45, 1.2, 1.25);
    for shape in [
        Shape::RoundedBox { size, rounding: 0.26, degrees },
        Shape::ChamferedBox { size, width: 0.26, degrees },
        Shape::ProfiledCylinder { radius: 0.62, height: 1.48, profile: EdgeProfile::Fillet, width: 0.27, degrees },
        Shape::ProfiledCylinder { radius: 0.62, height: 1.48, profile: EdgeProfile::Chamfer, width: 0.27, degrees },
    ] {
        let edge = [Primitive::new(shape, Vec3::new(0.04, -0.11, 0.13), Operation::Add)];
        let stack = Stack::flat(&edge);
        let mut contour = oxy_vdb::model::bake_stack(None, stack, &[], 128, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let raster = render_stack(&mut renderer, &camera, &settings, &[mesh], None);
        for moving in [false, true] {
            let ray = render_stack(&mut renderer, &camera, &settings, &[], Some((stack, moving)));
            let (common, union) = similarity(&raster, &ray);
            assert!(
                union > 500 && common * 100 > union * 97,
                "profiled silhouette {shape:?}, moving {moving}: {common}/{union}"
            );
        }
    }

    let view = Camera { yaw: 0.30, pitch: 0.36, ..camera };
    let root = Primitive::new(
        Shape::Box { size: Vec3::new(1.85, 1.42, 1.1), degrees: Vec3::ZERO },
        Vec3::ZERO,
        Operation::Add,
    );
    for operation in [Operation::Add, Operation::Subtract, Operation::Intersect] {
        let operand = Primitive::new(
            Shape::Box { size: Vec3::new(0.9, 0.9, 1.8), degrees: Vec3::Z * 12.0 },
            Vec3::new(0.55, 0.31, 0.12),
            Operation::Add,
        );
        let mut shapes = [root, operand];
        let mut groups = Vec::new();
        if operation == Operation::Intersect {
            groups.push(Group {
                operation,
                blend: 0.28,
                blend_profile: BlendProfile::Chamfer,
                ..Group::new(1, 1, Vec3::ZERO)
            });
        } else {
            shapes[1] = Primitive { operation, blend: 0.28, blend_profile: BlendProfile::Chamfer, ..operand };
        }
        let stack = Stack { primitives: &shapes, groups: &groups };
        let mut contour = oxy_vdb::model::bake_stack(None, stack, &[], 128, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
        for moving in [false, true] {
            let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, moving)));
            let (common, union) = similarity(&raster, &ray);
            assert!(
                union > 500 && common * 100 > union * 97,
                "chamfer silhouette {operation:?}, moving {moving}: {common}/{union}"
            );
        }
    }

    let controls = SplinePoints::new(&[
        Vec3::new(-0.88, -0.32, -0.08),
        Vec3::new(-0.55, 0.35, 0.20),
        Vec3::new(0.10, 0.48, 0.32),
        Vec3::new(0.52, -0.34, 0.15),
        Vec3::new(0.88, -0.37, -0.12),
    ])
    .unwrap();
    for (grouped, variable) in [(false, false), (true, false), (false, true), (true, true)] {
        let controls = if variable { controls.with_radii(&[0.09, 0.13, 0.26, 0.22, 0.34]).unwrap() } else { controls };
        let sweep = [Primitive::new(
            Shape::Spline { controls, radius: 0.18, degrees: Vec3::new(5.0, 12.0, -9.0) },
            Vec3::ZERO,
            Operation::Add,
        )
        .with_local_scale(if variable { Vec3::new(1.05, 0.8, 1.15) } else { Vec3::ONE })];
        let groups = [Group {
            center: Vec3::new(0.12, if variable { 0.38 } else { -0.08 }, -0.08),
            scale: 0.83,
            degrees: Vec3::Z * 14.0,
            ..Group::new(0, 1, Vec3::ZERO)
        }];
        let stack = Stack { primitives: &sweep, groups: if grouped { &groups } else { &[] } };
        let mut spline_mirrors = OperandMirrors::default();
        if variable && grouped {
            spline_mirrors.groups[0] = Some(Axis::Y);
        }
        mirrors.set(spline_mirrors);
        let mut contour = oxy_vdb::model::bake_mirrored_stack(stack, spline_mirrors, 128, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
        for moving in [false, true] {
            let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, moving)));
            let (common, union) = similarity(&raster, &ray);
            assert!(
                union > 500 && common * 100 > union * 97,
                "spline silhouette grouped {grouped}, variable {variable}, moving {moving}: {common}/{union}"
            );
        }
    }
    mirrors.set(OperandMirrors::default());

    let scaled_cylinder = Primitive::new(
        Shape::Cylinder { radius: 0.65, height: 1.55, degrees: Vec3::new(22.0, -28.0, 18.0) },
        Vec3::new(0.04, 0.12, 0.04),
        Operation::Add,
    )
    .with_local_scale(Vec3::new(1.55, 0.81, 0.52));
    let scaled_cut = Primitive::new(
        Shape::TaperedCylinder { bottom_radius: 0.34, top_radius: 0.25, height: 2.4, degrees: Vec3::X * 13.0 },
        Vec3::ZERO,
        Operation::Subtract,
    )
    .with_local_scale(Vec3::new(0.8, 1.15, 1.42));
    for grouped in [false, true] {
        let shapes = [scaled_cylinder, scaled_cut];
        let groups = [Group {
            center: Vec3::new(-0.10, 0.05, 0.0),
            degrees: Vec3::new(-10.0, 15.0, -23.0),
            scale: 1.1,
            ..Group::new(0, 2, Vec3::ZERO)
        }];
        let stack = if grouped { Stack { primitives: &shapes, groups: &groups } } else { Stack::flat(&shapes[..1]) };
        let mut contour = oxy_vdb::model::bake_stack(None, stack, &[], 128, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        for view in [view, Camera { yaw: 1.04, pitch: 0.72, ..view }] {
            let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
            for moving in [false, true] {
                let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, moving)));
                let (common, union) = similarity(&raster, &ray);
                assert!(
                    union > 500 && common * 100 > union * 97,
                    "local scale silhouette grouped {grouped}, moving {moving}: {common}/{union}"
                );
            }
        }
    }

    let aligned =
        [Primitive::new(Shape::Cylinder { radius: 0.6, height: 1.6, degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add)
            .with_local_scale(Vec3::new(1.5, 0.75, 0.55))];
    let aligned_stack = Stack::flat(&aligned);
    let mut contour = oxy_vdb::model::bake_stack(None, aligned_stack, &[], 128, false).unwrap().unwrap();
    renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    let depth_view = Camera { orthographic: true, ..camera };
    // At 60% of the X radius, the front surface is at 80% of the Z radius.
    let ellipse = Vec3::new(0.9 * 0.6, 0.0, 0.33 * 0.8);
    let pixel = depth_view.project(ellipse, Vec2::new(111.0, 112.0)).unwrap() + Vec2::new(9.0, 6.0);
    let pixel = pixel.y as usize * SIDE as usize + pixel.x as usize;
    for delta in [-0.025, 0.025] {
        let mut probe = plate(ellipse.z + delta);
        renderer.sync(&device, &queue, 5, &mut probe, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let plate_pixels = render_stack(&mut renderer, &depth_view, &settings, &[crossing], None);
        assert!(visible(&plate_pixels[pixel]));
        let raster = render_stack(&mut renderer, &depth_view, &settings, &[mesh, crossing], None);
        assert_eq!(raster[pixel] == plate_pixels[pixel], delta > 0.0, "elliptical cylinder bake depth");
        for moving in [false, true] {
            let ray = render_stack(&mut renderer, &depth_view, &settings, &[crossing], Some((aligned_stack, moving)));
            assert_eq!(ray[pixel] == plate_pixels[pixel], delta > 0.0, "elliptical cylinder preview depth");
        }
    }

    // Use polygon plates to bracket the actual depth, since the relief
    // lies on the front face and would pass a silhouette-only comparison.
    let relief_body =
        Primitive::new(Shape::Box { size: Vec3::new(2.0, 1.4, 0.9), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add);
    let emboss_at = Vec3::new(-0.46, 0.0, 0.45);
    let engrave_at = Vec3::new(0.48, 0.12, 0.45);
    let mut relief_shapes = [
        relief_body,
        Primitive::new(
            Shape::Box { size: Vec3::new(0.68, 0.74, 0.9), degrees: Vec3::ZERO },
            emboss_at,
            Operation::Emboss { height: 0.22 },
        ),
        Primitive::new(
            Shape::Box { size: Vec3::new(0.76, 0.72, 0.88), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        ),
    ];
    relief_shapes[1].blend = 0.035;
    relief_shapes[1].relief_edge = Some(oxy_mesh::sdf::ReliefEdge { width: 0.18, profile: BlendProfile::Chamfer });
    let engrave = [Group {
        relief_edge: Some(oxy_mesh::sdf::ReliefEdge { width: 0.22, profile: BlendProfile::Smooth }),
        center: engrave_at,
        degrees: Vec3::Z * 24.0,
        scale: 0.9,
        operation: Operation::Engrave { depth: 0.23 },
        blend: 0.09,
        blend_profile: BlendProfile::Chamfer,
        ..Group::new(2, 1, Vec3::ZERO)
    }];
    let relief_stack = Stack { primitives: &relief_shapes, groups: &engrave };
    let mut relief_mirrors = OperandMirrors::default();
    relief_mirrors.groups[0] = Some(Axis::Y);
    mirrors.set(relief_mirrors);
    let mut relief_mesh =
        oxy_vdb::model::bake_mirrored_stack(relief_stack, relief_mirrors, 112, false).unwrap().unwrap();
    renderer.sync(&device, &queue, 1, &mut relief_mesh, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    let view = Camera { orthographic: true, ..camera };
    let pixel_at = |point| {
        let pixel = view.project(point, Vec2::new(111.0, 112.0)).unwrap() + Vec2::new(9.0, 6.0);
        pixel.y as usize * SIDE as usize + pixel.x as usize
    };
    // Probe inside the two secondary blends too. At 0.08 inside
    // the top bevel, height is 0.22 - (0.18 - 0.08). At 0.04 inside
    // the floor fillet the offset is (sqrt(0.22) - sqrt(0.04))².
    let floor = engrave_at + glam::Quat::from_rotation_z(24f32.to_radians()) * Vec3::X * 0.302;
    for (point, surface) in [(emboss_at, 0.67), (engrave_at, 0.22), (emboss_at + Vec3::X * 0.26, 0.57), (floor, 0.2924)]
    {
        for delta in [-0.035, 0.035] {
            let mut probe = plate(surface + delta);
            renderer.sync(&device, &queue, 5, &mut probe, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
            let pixel = pixel_at(point);
            let plate_pixels = render_stack(&mut renderer, &view, &settings, &[crossing], None);
            assert!(visible(&plate_pixels[pixel]));
            let raster = render_stack(&mut renderer, &view, &settings, &[mesh, crossing], None);
            assert_eq!(raster[pixel] == plate_pixels[pixel], delta > 0.0, "bake depth at {point:?}");
            for moving in [false, true] {
                let ray = render_stack(&mut renderer, &view, &settings, &[crossing], Some((relief_stack, moving)));
                assert_eq!(ray[pixel] == plate_pixels[pixel], delta > 0.0, "ray depth at {point:?}, moving {moving}");
            }
        }
    }

    let mut relief_styles = OperandStyles::default();
    relief_styles.shapes[1].color = Some([240, 30, 30]);
    relief_styles.groups[0].color = Some([30, 30, 240]);
    styles.set(relief_styles);
    let colored = render_stack(&mut renderer, &view, &settings, &[], Some((relief_stack, false)));
    let raised = colored[pixel_at(emboss_at)];
    let cut = colored[pixel_at(engrave_at)];
    assert!(u16::from(raised[0]) > u16::from(raised[2]) * 2 && u16::from(cut[2]) > u16::from(cut[0]) * 2);
    styles.set(OperandStyles::default());

    // Bracket the floors of the expanded cutter in both preview modes.
    let cut_at = Vec3::new(0.47, 0.12, 0.60);
    for (grouped, clearance) in [(false, 0.18), (true, 0.0), (true, 0.18)] {
        let cutter = Primitive::new(
            Shape::Box { size: Vec3::new(0.52, 0.46, 0.60), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        );
        let operation = Operation::Push { clearance };
        let group = [Group {
            center: cut_at,
            degrees: Vec3::Z * 24.0,
            scale: 0.9,
            operation,
            blend: 0.04,
            blend_profile: BlendProfile::Chamfer,
            ..Group::new(1, 1, Vec3::ZERO)
        }];
        let shapes = [
            relief_body,
            if grouped { cutter } else { Primitive { center: cut_at, operation, blend: 0.04, ..cutter } },
        ];
        let stack = Stack { primitives: &shapes, groups: if grouped { &group } else { &[] } };
        let mut cut_mirrors = OperandMirrors::default();
        if grouped {
            cut_mirrors.groups[0] = Some(Axis::X);
        } else {
            cut_mirrors.shapes[1] = Some(Axis::X);
        }
        mirrors.set(cut_mirrors);
        let mut cut_styles = OperandStyles::default();
        cut_styles.shapes[0].color = Some([240, 30, 30]);
        if grouped {
            cut_styles.groups[0].color = Some([30, 30, 240]);
        } else {
            cut_styles.shapes[1].color = Some([30, 30, 240]);
        }
        styles.set(cut_styles);
        let mut contour =
            oxy_vdb::model::bake_colored_stack(stack, cut_mirrors, &cut_styles, 96, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let floor = cut_at.z - if grouped { 0.27 } else { 0.30 } - clearance;
        let pixels = [pixel_at(cut_at), pixel_at(cut_at * Vec3::new(-1.0, 1.0, 1.0))];
        for delta in [-0.035, 0.035] {
            let mut probe = plate(floor + delta);
            renderer.sync(&device, &queue, 5, &mut probe, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
            let plate_pixels = render_stack(&mut renderer, &view, &settings, &[crossing], None);
            let raster = render_stack(&mut renderer, &view, &settings, &[mesh, crossing], None);
            for pixel in pixels {
                assert!(visible(&plate_pixels[pixel]));
                assert_eq!(raster[pixel] == plate_pixels[pixel], delta > 0.0, "Push bake depth");
            }
            for moving in [false, true] {
                let ray = render_stack(&mut renderer, &view, &settings, &[crossing], Some((stack, moving)));
                for pixel in pixels {
                    assert_eq!(ray[pixel] == plate_pixels[pixel], delta > 0.0, "Push preview depth, moving {moving}");
                    if delta < 0.0 {
                        assert!(u16::from(ray[pixel][2]) > u16::from(ray[pixel][0]) * 2, "Push floor color");
                    }
                }
            }
        }
    }

    // A through socket exposes the gap even with the insert in front.
    for (grouped, gap, profile) in
        [(false, 0.0, BlendProfile::Smooth), (false, 0.13, BlendProfile::Smooth), (true, 0.13, BlendProfile::Chamfer)]
    {
        let operation = Operation::RetainedPush { gap };
        let center = Vec3::X * 0.48;
        let insert = Primitive::new(
            Shape::Box { size: Vec3::new(0.40, 0.42, 1.7), degrees: Vec3::ZERO },
            Vec3::ZERO,
            Operation::Add,
        )
        .with_local_scale(Vec3::new(1.1, 0.75, 1.0));
        let group = Group {
            center,
            degrees: Vec3::Z * 24.0,
            scale: 0.9,
            operation,
            blend: 0.11,
            blend_profile: profile,
            ..Group::new(1, 1, Vec3::ZERO)
        };
        let shapes = [
            relief_body,
            if grouped {
                insert
            } else {
                Primitive { operation, center, blend: 0.11, blend_profile: profile, ..insert }
            },
        ];
        let groups = [group];
        let stack = Stack { primitives: &shapes, groups: if grouped { &groups } else { &[] } };
        let mut push_mirrors = OperandMirrors::default();
        if grouped {
            push_mirrors.groups[0] = Some(Axis::X);
        } else {
            push_mirrors.shapes[1] = Some(Axis::X);
        }
        let mut push_styles = OperandStyles::default();
        push_styles.shapes[0].color = Some([240, 30, 30]);
        push_styles.shapes[1].color = Some([30, 30, 240]);
        mirrors.set(push_mirrors);
        styles.set(push_styles);
        let mut contour =
            oxy_vdb::model::bake_colored_stack(stack, push_mirrors, &push_styles, 96, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let side = Vec3::Y * (0.21 * 0.75 + 0.045);
        let in_gap = if grouped { group.to_world(side) } else { center + side };
        let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
        for moving in [false, true] {
            let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, moving)));
            let (common, union) = similarity(&raster, &ray);
            assert!(common * 100 > union * 96, "retained Push silhouette {common}/{union}, moving {moving}");
            for sign in [Vec3::ONE, Vec3::new(-1.0, 1.0, 1.0)] {
                let gap_pixel = pixel_at(in_gap * sign);
                assert_eq!(visible(&ray[gap_pixel]), gap == 0.0, "retained Push gap, moving {moving}");
                assert_eq!(visible(&ray[gap_pixel]), visible(&raster[gap_pixel]));
                let color = ray[pixel_at(center * sign)];
                assert!(u16::from(color[2]) > u16::from(color[0]) * 2, "retained insert color");
            }
        }
    }

    // Copies agree with the colored contour after operand transforms and Booleans.
    mirrors.set(OperandMirrors::default());
    let sphere = |radius, center, op| Primitive::new(Shape::Sphere { radius }, center, op);
    let radial = |axis, repetitions| OperandSymmetry::Radial { axis, repetitions };
    for (grouped, profile) in
        [(false, BlendProfile::Smooth), (true, BlendProfile::Smooth), (true, BlendProfile::Chamfer)]
    {
        let cutter = Primitive::new(
            Shape::Cylinder { radius: 0.105, height: 1.7, degrees: Vec3::X * 90.0 },
            Vec3::X * 0.36,
            Operation::Subtract,
        )
        .with_local_scale(Vec3::new(1.25, 1.0, 0.8))
        .with_symmetry(radial(Axis::Z, 4));
        let a = sphere(0.44, Vec3::X * 0.4, Operation::Add);
        let b = sphere(0.145, Vec3::new(0.50, 0.14, 0.53), Operation::Add).with_symmetry(radial(Axis::X, 3));
        let shape_mirror = OperandSymmetry::Mirror { axis: Axis::X, width: 0.28, profile };
        let mut shapes = vec![a.with_symmetry(shape_mirror), cutter];
        let mut groups = Vec::new();
        let mut colors = OperandStyles::default();
        colors.shapes[0].color = Some([230, 28, 20]);
        if grouped {
            shapes = vec![a, b, cutter];
            groups.push(Group {
                center: Vec3::Y * -0.04,
                degrees: Vec3::X * 15.0,
                scale: 1.12,
                ..Group::new(0, 2, Vec3::ZERO).with_symmetry(shape_mirror)
            });
            colors.shapes[1].color = Some([20, 28, 230]);
        }
        styles.set(colors);
        let stack = Stack { primitives: &shapes, groups: &groups };
        let mut contour =
            oxy_vdb::model::bake_colored_stack(stack, mirrors.get(), &colors, 96, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
        for moving in [false, true] {
            let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, moving)));
            let (common, union) = similarity(&raster, &ray);
            assert!(common * 100 > union * 95, "operand symmetry silhouette {common}/{union}, moving {moving}");
            assert!(visible(&ray[pixel_at(Vec3::ZERO)]), "blended mirror bridge");
            for sign in [-1.0, 1.0] {
                assert!(!visible(&ray[pixel_at(Vec3::X * 0.36 * sign)]), "radial cut");
                if grouped {
                    let point = groups[0].to_world(b.center) * Vec3::new(sign, 1.0, 1.0);
                    let blue = ray[pixel_at(point)];
                    assert!(u16::from(blue[2]) > u16::from(blue[0]) * 2, "member color survives group mirror");
                }
            }
        }
    }

    let grouped_shapes = [sphere(0.23, Vec3::ZERO, Operation::Add), sphere(0.09, Vec3::Z * 0.2, Operation::Subtract)];
    let radial_groups = [Group {
        center: Vec3::X * 0.55,
        degrees: Vec3::Y * 15.0,
        ..Group::new(0, 2, Vec3::ZERO).with_symmetry(radial(Axis::Z, 5))
    }];
    let mut group_colors = OperandStyles::default();
    group_colors.groups[0].color = Some([20, 220, 35]);
    styles.set(group_colors);
    let stack = Stack { primitives: &grouped_shapes, groups: &radial_groups };
    let mut contour =
        oxy_vdb::model::bake_colored_stack(stack, mirrors.get(), &group_colors, 96, false).unwrap().unwrap();
    renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
    let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
    let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, false)));
    let (common, union) = similarity(&raster, &ray);
    assert!(common * 100 > union * 95, "radial group silhouette {common}/{union}");
    for i in 0..5 {
        let angle = std::f32::consts::TAU * i as f32 / 5.0;
        let position = glam::Quat::from_rotation_z(angle) * radial_groups[0].center;
        let green = ray[pixel_at(position)];
        assert!(u16::from(green[1]) > u16::from(green[0]) * 2, "group color survives radial repetition");
    }

    // An array must render exactly like consecutive source duplicates, including
    // the flat unstyled path and the grouped path with a nonzero pivot.
    {
        use oxy_mesh::sdf::{ArraySpace, LinearArray};
        let step = LinearArray { enabled: true, count: 2, spacing: Vec3::X * 0.74, space: ArraySpace::World };
        let body = sphere(0.22, Vec3::NEG_X * 0.37, Operation::Add).with_local_scale(Vec3::new(1.1, 0.88, 1.0));
        let array = [body.with_array(step)];
        styles.set(OperandStyles::default());
        let flat = [body, Primitive { center: body.center + step.spacing, ..body }];
        let draw = |renderer: &mut ViewportRenderer, stack| {
            render_stack(renderer, &view, &settings, &[], Some((stack, false)))
        };
        assert_eq!(draw(&mut renderer, Stack::flat(&array)), draw(&mut renderer, Stack::flat(&flat)));

        let group = Group {
            center: Vec3::new(-0.37, -0.35, 0.0),
            degrees: Vec3::Z * 35.0,
            scale: 1.25,
            ..Group::new(0, 1, body.center)
        };
        let rise = LinearArray { spacing: Vec3::Y * 0.7, ..step };
        let groups = [group.with_array(rise)];
        let stack = Stack { primitives: &array, groups: &groups };
        let mut colors = OperandStyles::default();
        colors.groups[0].color = Some([40, 200, 35]);
        styles.set(colors);
        let ray = draw(&mut renderer, stack);
        let second =
            Primitive { center: body.center + group.rotation().conjugate() * step.spacing / group.scale, ..body };
        let explicit = [body, second, body, second];
        let pairs =
            [Group { count: 2, ..group }, Group { start: 2, count: 2, center: group.center + rise.spacing, ..group }];
        let mut repeated = colors;
        repeated.groups[1] = colors.groups[0];
        styles.set(repeated);
        assert_eq!(ray, draw(&mut renderer, Stack { primitives: &explicit, groups: &pairs }));
        let mut contour =
            oxy_vdb::model::bake_colored_stack(stack, mirrors.get(), &colors, 64, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
        let (common, union) = similarity(&raster, &ray);
        assert!(common * 100 > union * 95, "array silhouette {common}/{union}");
        for g in pairs {
            for p in [body, second] {
                for image in [&ray, &raster] {
                    let pixel = image[pixel_at(g.to_world(p.center))];
                    assert!(u16::from(pixel[1]) > u16::from(pixel[0]) * 2);
                }
            }
        }
    }

    // Follow Shell with a section cut so the same view can see both walls.
    let section = Primitive::new(
        Shape::Box { size: Vec3::new(0.94, 0.95, 1.5), degrees: Vec3::ZERO },
        Vec3::Z * 0.75,
        Operation::Subtract,
    );
    for (grouped, thickness) in [(false, 0.18), (true, 0.28)] {
        let shell = Operation::Shell { thickness };
        let carrier =
            Primitive::new(Shape::Sphere { radius: 0.2 }, Vec3::X * 4.0, if grouped { Operation::Add } else { shell });
        let shapes = [relief_body, carrier, section];
        let groups = [Group { scale: 1.5, operation: shell, ..Group::new(1, 1, Vec3::ZERO) }];
        let stack = Stack { primitives: &shapes, groups: if grouped { &groups } else { &[] } };
        let mut shell_styles = OperandStyles::default();
        shell_styles.shapes[0].color = Some([240, 30, 30]);
        if grouped {
            shell_styles.groups[0].color = Some([30, 30, 240]);
        } else {
            shell_styles.shapes[1].color = Some([30, 30, 240]);
        }
        styles.set(shell_styles);
        let mut contour =
            oxy_vdb::model::bake_colored_stack(stack, mirrors.get(), &shell_styles, 96, false).unwrap().unwrap();
        renderer.sync(&device, &queue, 1, &mut contour, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        for (point, depth) in [(Vec3::ZERO, -0.45 + thickness), (Vec3::X * 0.72, 0.45)] {
            let pixel = pixel_at(point);
            for delta in [-0.025, 0.025] {
                let mut probe = plate(depth + delta);
                renderer.sync(&device, &queue, 5, &mut probe, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
                let plate_pixels = render_stack(&mut renderer, &view, &settings, &[crossing], None);
                let raster = render_stack(&mut renderer, &view, &settings, &[mesh, crossing], None);
                assert!(visible(&plate_pixels[pixel]));
                assert_eq!(raster[pixel] == plate_pixels[pixel], delta > 0.0, "Shell bake depth at {point:?}");
                for moving in [false, true] {
                    let ray = render_stack(&mut renderer, &view, &settings, &[crossing], Some((stack, moving)));
                    let color = ray[pixel];
                    assert_eq!(color == plate_pixels[pixel], delta > 0.0, "Shell preview depth at {point:?}");
                    if delta < 0.0 {
                        assert!(u16::from(color[0]) > u16::from(color[2]) * 2, "Shell inherits the prefix color");
                    }
                }
            }
        }
    }

    // A transformed and mirrored group paints two footprints on a flat face.
    let body =
        Primitive::new(Shape::Box { size: Vec3::new(2.0, 1.4, 0.9), degrees: Vec3::ZERO }, Vec3::ZERO, Operation::Add);
    let mask = Primitive::new(Shape::Sphere { radius: 0.29 }, Vec3::Z * 0.45, Operation::Add);
    let shapes = [body, mask];
    let group = [Group {
        center: Vec3::X * 0.54,
        operation: Operation::Intersect,
        blend: 0.2,
        symmetry: OperandSymmetry::Mirror { axis: Axis::X, width: 0.0, profile: BlendProfile::Smooth },
        ..Group::new(1, 1, Vec3::ZERO)
    }];
    let stack = Stack { primitives: &shapes, groups: &group };
    let mut colors = OperandStyles::default();
    colors.shapes[0].color = Some([231, 42, 30]);
    colors.groups[0] = OperandStyle { color: Some([30, 102, 234]), paint_only: true };
    let painted = oxy_vdb::model::bake_stack_with_styles(None, stack, &colors, &[], 96, false).unwrap().unwrap();
    let plain = oxy_vdb::model::bake_stack(None, Stack::flat(&[body]), &[], 96, false).unwrap().unwrap();
    assert_eq!(painted.positions, plain.positions);
    assert_eq!(painted.triangles, plain.triangles);

    mirrors.set(OperandMirrors::default());
    styles.set(colors);
    let view = Camera { orthographic: true, ..camera };
    let to_linear = |c: Vec3| c.map(|x| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) });
    for moving in [false, true] {
        let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, moving)));
        for x in [-0.54, 0.0, 0.25, 0.54] {
            let expected_point = Vec3::new(x, 0.0, 0.45);
            let (i, &point) = painted
                .positions
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    a.distance_squared(expected_point).total_cmp(&b.distance_squared(expected_point))
                })
                .unwrap();
            let pixel = view.project(point, Vec2::new(111.0, 112.0)).unwrap() + Vec2::new(9.0, 6.0);
            let rgba = ray[pixel.y as usize * SIDE as usize + pixel.x as usize];
            let actual = to_linear(Vec3::new(rgba[0].into(), rgba[1].into(), rgba[2].into()) / 255.0);
            let expected = to_linear(painted.color[i]);
            let difference = (actual.normalize_or_zero() - expected.normalize()).length();
            assert!(difference < 0.12, "color at {point:?}, moving {moving}: {actual:?} vs {expected:?}");
        }
    }
    // Probe the front of an asymmetric blend at several points inside
    // the transition. Compare linear chromaticity to cancel viewport light.
    let mut swatches = OperandStyles::default();
    swatches.shapes[0].color = Some([236, 32, 45]);
    swatches.shapes[1].color = Some([25, 55, 236]);
    styles.set(swatches);
    for profile in [BlendProfile::Smooth, BlendProfile::Chamfer] {
        let pair = [
            Primitive::new(Shape::Sphere { radius: 0.74 }, Vec3::NEG_X * 0.34, Operation::Add),
            Primitive {
                blend: 0.48,
                blend_profile: profile,
                ..Primitive::new(Shape::Sphere { radius: 0.64 }, Vec3::X * 0.34, Operation::Add)
            },
        ];
        let stack = Stack::flat(&pair);
        let mut original = None;
        for policy in [ColorBlendMode::Legacy, ColorBlendMode::Continuous] {
            mode.set(policy);
            let mut baked = oxy_vdb::model::bake_colored_stack_with_appearance(
                stack,
                OperandMirrors::default(),
                swatches.appearance(policy),
                80,
                false,
                Default::default(),
            )
            .unwrap()
            .unwrap();
            renderer.sync(&device, &queue, 91, &mut baked, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
            let pixels = render_stack(&mut renderer, &view, &settings, &[DrawItem { id: 91, ..mesh }], None);
            for moving in [false, true] {
                let now = std::time::Instant::now();
                let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, moving)));
                let elapsed = now.elapsed();
                let (common, union) = similarity(&pixels, &ray);
                assert!(union > 1000 && common * 100 > union * 97);
                if !moving && policy == ColorBlendMode::Legacy {
                    original = Some(ray.clone());
                }
                if !moving && policy == ColorBlendMode::Continuous {
                    assert_ne!(original.as_ref().unwrap(), &ray);
                }
                let mut worst = 0f32;
                for x in [-0.17, -0.08, 0., 0.08, 0.16, 0.25, 0.32] {
                    let hit = baked.raycast(Vec3::new(x, 0., 2.), Vec3::NEG_Z).unwrap();
                    let point = hit.point;
                    let screen = view.project(point, Vec2::new(111., 112.)).unwrap() + Vec2::new(9., 6.);
                    let pixel = ray[screen.y as usize * SIDE as usize + screen.x as usize];
                    let actual = to_linear(Vec3::new(pixel[0].into(), pixel[1].into(), pixel[2].into()) / 255.);
                    let i = baked
                        .positions
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| a.distance_squared(point).total_cmp(&b.distance_squared(point)))
                        .unwrap()
                        .0;
                    worst = worst.max(actual.normalize_or_zero().distance(to_linear(baked.color[i]).normalize()));
                }
                eprintln!(
                    "{profile:?} {policy:?} interactive={moving} worst color {worst:.5}, silhouette {common}/{union}, draw+readback {elapsed:?}"
                );
                assert!(worst < 0.12);
            }
        }
    }
    mode.set(ColorBlendMode::Legacy);
    // Exercise the final primitive, group and spline texture row. The
    // blue paint on the front of the block disappears if any is truncated.
    for count in [16, 32, 64] {
        let mut shapes = vec![body];
        let mut colors = OperandStyles::default();
        colors.shapes[0].color = Some([220, 30, 20]);
        for i in 1..count - 1 {
            let x = 0.20 + 0.115 * ((i - 1) % 7) as f32;
            let y = -0.56 + 0.136 * ((i - 1) / 7) as f32;
            shapes.push(sphere(0.052, Vec3::new(x, y, 0.45), Operation::Subtract));
        }
        let controls =
            SplinePoints::new(&[Vec3::NEG_Y * 0.29, Vec3::Y * 0.29]).unwrap().with_radii(&[0.11, 0.17]).unwrap();
        shapes.push(Primitive::new(
            Shape::Spline { controls, radius: 0.14, degrees: Vec3::ZERO },
            Vec3::Z * 0.45,
            Operation::Add,
        ));
        let mut groups: Vec<_> = (0..count).map(|i| Group::new(i, 1, Vec3::ZERO)).collect();
        for (i, g) in groups.iter_mut().enumerate().take(count - 1).skip(1) {
            g.operation = Operation::Subtract;
            shapes[i].operation = Operation::Add;
        }
        let last = &mut groups[count - 1];
        last.center = Vec3::NEG_X * 0.43;
        last.degrees = Vec3::Z * 14.;
        last.symmetry = OperandSymmetry::Mirror { axis: Axis::X, width: 0., profile: BlendProfile::Smooth };
        colors.groups[count - 1] = OperandStyle { color: Some([20, 45, 220]), paint_only: true };
        styles.set(colors);
        let stack = Stack { primitives: &shapes, groups: &groups };
        assert_eq!(stack.expanded_len(), Ok(count));
        let start = std::time::Instant::now();
        let mut dense = oxy_vdb::model::bake_stack_with_styles(None, stack, &colors, &[], 48, false).unwrap().unwrap();
        let bake = start.elapsed();
        let center = Vec3::new(-0.43, 0., 0.45);
        assert!(dense.positions.iter().zip(&dense.color).any(|(&p, c)| p.distance(center) < 0.06 && c.z > 0.8));
        renderer.sync(&device, &queue, 1, &mut dense, crate::DEFAULT_SPLIT_ANGLE_DEG, false);
        let raster = render_stack(&mut renderer, &view, &settings, &[mesh], None);
        let start = std::time::Instant::now();
        let ray = render_stack(&mut renderer, &view, &settings, &[], Some((stack, false)));
        let elapsed = start.elapsed();
        let (common, union) = similarity(&ray, &raster);
        eprintln!(
            "dense {count}: uniform={} bake={bake:?} ray+readback={elapsed:?} silhouette={common}/{union}",
            std::mem::size_of::<super::Uniforms>()
        );
        assert!(common * 100 > union * 95);
        for pixels in [&ray, &raster] {
            let pixel = pixels[pixel_at(center)];
            assert!(u16::from(pixel[2]) > u16::from(pixel[0]) * 2, "slot {count}: {pixel:?}");
        }
    }
}

fn skipping_fixture(shapes: &[Primitive]) -> Vec<Primitive> {
    let intersection = Primitive {
        blend: 0.14,
        ..Primitive::new(
            Shape::Cylinder { radius: 0.82, height: 1.9, degrees: Vec3::X * 72.0 },
            Vec3::X * 0.12,
            Operation::Intersect,
        )
    };
    let graft = Primitive {
        blend: 0.22,
        blend_profile: BlendProfile::Chamfer,
        ..Primitive::new(
            Shape::RoundedBox { size: Vec3::new(0.55, 0.35, 0.44), rounding: 0.1, degrees: Vec3::Y * 36.0 },
            Vec3::new(-0.72, 0.13, 0.24),
            Operation::Add,
        )
        .with_local_scale(Vec3::new(1.35, 0.68, 1.12))
    };
    let distant = |i| Primitive {
        blend: 0.04 * i as f32,
        ..Primitive::new(
            Shape::Box { size: Vec3::new(0.16, 0.51, 0.62), degrees: Vec3::Y * (11.0 * i as f32) },
            Vec3::new(0.6 + i as f32 * 0.3, -0.9, -0.12),
            if i % 2 == 0 { Operation::Add } else { Operation::Subtract },
        )
    };
    [shapes[0], distant(0), shapes[1], shapes[2], intersection, graft].into_iter().chain((1..10).map(distant)).collect()
}
