use oxy_doc::{Piece, Scene};
use oxy_history::History;
use oxy_sculpt::{BrushKind, BrushSettings, Stroke, StrokeSample, Symmetry};

use super::*;

#[test]
#[ignore = "requires a wgpu adapter"]
fn paged_vertices_match_rendering_through_stroke_and_undo() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let features = adapter.features() & optional_features();
    const CAP: u64 = 256 * 1024;
    let low = wgpu::Limits { max_buffer_size: CAP, max_storage_buffer_binding_size: CAP, ..adapter.limits() };
    let [(large, large_queue), (small, small_queue)] = [adapter.limits(), low].map(|required_limits| {
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits,
            required_features: features,
            ..Default::default()
        }))
        .unwrap()
    });
    let mut mesh = oxy_mesh::primitives::cube(42, 1.0);
    mesh.set_groups((0..mesh.triangle_count()).map(|i| (i / 123) as u32 % 5).collect());
    mesh.set_hidden(
        mesh.triangles
            .iter()
            .enumerate()
            .map(|(i, t)| i % 23 == 0 && t.iter().all(|&id| mesh.positions[id as usize].z < 0.49))
            .collect(),
    );
    let mut scene = Scene::new(Piece::new("Paged cube", mesh));
    let id = scene.pieces[0].id;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut reference = ViewportRenderer::new(&large, &large_queue, format);
    let mut paged = ViewportRenderer::new(&small, &small_queue, format);
    let settings = ViewSettings { wireframe: true, show_groups: true, ..Default::default() };
    let angle = settings.hard_edge_angle;
    let mesh = &mut scene.pieces[0].mesh;
    assert!(mesh.vertex_count() as u64 * size_of::<GpuVertex>() as u64 > CAP);
    let mut camera = Camera { yaw: 0.43, pitch: 0.29, ..Default::default() };
    camera.frame(mesh.bounds());
    let draw = |renderer: &mut ViewportRenderer, device, queue, id| {
        draw_frame(renderer, device, queue, id, &camera, &settings)
    };
    let start = std::time::Instant::now();
    reference.sync(&large, &large_queue, id, &mut mesh.clone(), angle, true);
    let single_upload = start.elapsed();
    let start = std::time::Instant::now();
    paged.sync(&small, &small_queue, id, mesh, angle, true);
    let paged_upload = start.elapsed();
    let buffers = &paged.meshes[&id];
    assert!(buffers.vertices.len() > 2);
    assert!(buffers.partitions.iter().all(|partition| partition.index_format == wgpu::IndexFormat::Uint16));
    assert_eq!(reference.meshes[&id].partitions[0].index_format, wgpu::IndexFormat::Uint32);
    assert_eq!(reference.meshes[&id].vertices.len(), 1);
    assert!(paged.mesh_buffer_profile().largest <= CAP);
    assert!(!buffers.hard.is_empty());
    assert!(buffers.line_indices.iter().all(Option::is_some));
    let before = draw(&mut paged, &small, &small_queue, id);
    assert_eq!(before, draw(&mut reference, &large, &large_queue, id));

    let copy_id = id + 1;
    let mut copy = mesh.clone_for_viewport();
    paged.sync(&small, &small_queue, id, mesh, angle, true);
    assert_eq!(paged.sync(&small, &small_queue, copy_id, &mut copy, angle, true), 0);
    let shared_pages = |renderer: &ViewportRenderer| {
        renderer.meshes[&id]
            .vertices
            .iter()
            .zip(&renderer.meshes[&copy_id].vertices)
            .filter(|(source, copy)| Arc::ptr_eq(&source.buffer, &copy.buffer))
            .count()
    };
    let total_pages = paged.meshes[&id].vertices.len();
    assert_eq!(shared_pages(&paged), total_pages);
    let mut history = History::default();
    history.begin("Draw across pages", id, mesh);
    let mut stroke = Stroke::new(
        BrushSettings { kind: BrushKind::Draw, radius: 0.14, strength: 0.6, ..Default::default() },
        Symmetry::default(),
        false,
    );
    for i in 0..14 {
        let y = 0.45 - i as f32 * 0.068;
        let x = 0.43 - i as f32 * 0.047;
        let hit = mesh.raycast(glam::Vec3::new(x, y, 3.0), -glam::Vec3::Z).unwrap();
        stroke.add_sample(
            mesh,
            StrokeSample { position: hit.point, normal: hit.normal, pressure: 1.0 },
            &mut |m, c| history.touch(m, c),
        );
    }
    stroke.finish(mesh, &mut |m, c| history.touch(m, c));
    history.commit();

    let start = std::time::Instant::now();
    reference.sync(&large, &large_queue, id, &mut mesh.clone(), angle, true);
    let single_edit = start.elapsed();
    let start = std::time::Instant::now();
    paged.sync(&small, &small_queue, id, mesh, angle, true);
    let paged_edit = start.elapsed();
    let still_shared = shared_pages(&paged);
    assert!(still_shared > 0, "the edit should leave some shared pages alone");
    assert!(total_pages - still_shared >= 2, "the edit must cross a page boundary");
    let edited = draw(&mut paged, &small, &small_queue, id);
    assert_ne!(edited, before);
    assert_eq!(edited, draw(&mut reference, &large, &large_queue, id));
    assert_eq!(before, draw(&mut paged, &small, &small_queue, copy_id));

    assert_eq!(history.undo(&mut scene).as_deref(), Some("Draw across pages"));
    paged.sync(&small, &small_queue, id, &mut scene.pieces[0].mesh, angle, true);
    assert_eq!(before, draw(&mut paged, &small, &small_queue, id));
    println!(
        "{total_pages} vertex pages. Initial sync: {single_upload:?} single, {paged_upload:?} paged. Edit sync: {single_edit:?} single, {paged_edit:?} paged with shared pages."
    );
}

fn draw_frame(
    renderer: &mut ViewportRenderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    id: u64,
    camera: &Camera,
    settings: &ViewSettings,
) -> Vec<u8> {
    const SIDE: u32 = 128;
    let size = wgpu::Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: 1 };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("paged vertex regression"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        size: u64::from(SIDE * SIDE * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
        label: None,
    });
    let view = texture.create_view(&Default::default());
    let target =
        RenderTarget { view: &view, size: (SIDE, SIDE), viewport: [0.0, 0.0, SIDE as f32, SIDE as f32], clear: true };
    let items = [DrawItem {
        id,
        active: true,
        kind: DrawKind::Piece,
        material: 0,
        instances: None,
        wireframe: false,
        color_map: false,
        fur_colors: None,
        glass: None,
    }];
    let mut encoder = device.create_command_encoder(&Default::default());
    renderer.render(device, queue, &mut encoder, &target, camera, settings, &items);
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SIDE * 4), rows_per_image: None },
        },
        size,
    );
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (send, recv) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| send.send(result).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    recv.recv().unwrap().unwrap();
    slice.get_mapped_range().unwrap().to_vec()
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn resident_pages_reload_edits_and_keep_both_panes_complete() {
    use glam::Vec3;

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    const CAP: u64 = 512 * 1024;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits {
            max_buffer_size: CAP,
            max_storage_buffer_binding_size: CAP,
            ..adapter.limits()
        },
        required_features: adapter.features() & optional_features(),
        ..Default::default()
    }))
    .unwrap();
    let cubes = [-6.0, 6.0].map(|x| {
        let mut data = oxy_mesh::primitives::cube(42, 1.0).to_data();
        data.positions.iter_mut().for_each(|p| p.x += x);
        data
    });
    let data = oxy_mesh::MeshData::join(&cubes);
    let order: Vec<_> = (0..data.triangles.len() as u32).collect();
    let mesh = Mesh::from_data_in_order(data, Some(&order));
    let full_count = mesh.triangle_count();
    let mut scene = Scene::new(Piece::new("Distant surfaces", mesh));
    let id = scene.pieces[0].id;
    let [left, right] = [-6.0, 6.0].map(|x| Camera {
        target: Vec3::new(x, 0.0, 0.0),
        orthographic: true,
        distance: 2.8,
        ..Default::default()
    });
    let view_left = left.view_projection(1.0);
    let view_right = right.view_projection(1.0);
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let mut eager = ViewportRenderer::new(&device, &queue, format);
    let mut paged = ViewportRenderer::new(&device, &queue, format);
    let settings = ViewSettings { wireframe: true, show_groups: true, ..Default::default() };
    let angle = settings.hard_edge_angle;
    let sync = |viewport: &mut ViewportRenderer, id, mesh: &mut Mesh, views: &[glam::Mat4]| {
        // Force eviction on every move between the two surfaces.
        viewport.sync_with_budget(
            &device,
            &queue,
            id,
            mesh,
            MeshView { split_angle_deg: angle, wireframe: true, frustums: views },
            1,
        )
    };
    let draw = |viewport: &mut ViewportRenderer, id, camera: &Camera| {
        draw_frame(viewport, &device, &queue, id, camera, &settings)
    };
    let mesh = &mut scene.pieces[0].mesh;
    eager.sync(&device, &queue, id, &mut mesh.clone(), angle, true);
    let full_bytes = eager.mesh_buffer_profile().bytes;
    let before = draw(&mut eager, id, &right);
    sync(&mut paged, id, mesh, &[view_left]);
    assert!(paged.mesh_buffer_profile().bytes < full_bytes);
    assert!(paged.meshes[&id].partitions.iter().map(|p| p.index_count as usize / 3).sum::<usize>() < full_count);

    // The first upload of a duplicate shares page allocations, and so does
    // a later upload of a page both copies evicted.
    let copy_id = id + 1;
    let mut copy = mesh.clone_for_viewport();
    for (camera, view) in [(&left, view_left), (&right, view_right), (&left, view_left)] {
        sync(&mut paged, id, mesh, &[view]);
        sync(&mut paged, copy_id, &mut copy, &[view]);
        let source = &paged.meshes[&id];
        let duplicate = &paged.meshes[&copy_id];
        assert_eq!(source.vertices.len(), duplicate.vertices.len());
        assert!(source.vertices.iter().zip(&duplicate.vertices).all(|(a, b)| Arc::ptr_eq(&a.buffer, &b.buffer)));
        assert!(draw(&mut paged, id, camera) == draw(&mut eager, id, camera));
    }
    paged.retain(|piece| piece != copy_id);

    let mut history = History::default();
    history.begin("Draw off-screen", id, mesh);
    let mut stroke = Stroke::new(
        BrushSettings { kind: BrushKind::Draw, radius: 0.25, strength: 0.8, ..Default::default() },
        Symmetry::default(),
        false,
    );
    let hit = mesh.raycast(Vec3::new(6.0, 0.0, 3.0), Vec3::NEG_Z).unwrap();
    assert!(
        paged.meshes[&id]
            .vertices
            .iter()
            .all(|page| { !page.layout.as_ref().unwrap().faces.contains(&(hit.triangle as usize)) })
    );
    stroke.add_sample(mesh, StrokeSample { position: hit.point, normal: hit.normal, pressure: 1.0 }, &mut |m, c| {
        history.touch(m, c);
    });
    stroke.finish(mesh, &mut |m, c| history.touch(m, c));
    history.commit();
    eager.sync(&device, &queue, id, &mut mesh.clone(), angle, true);
    sync(&mut paged, id, mesh, &[view_left]);
    sync(&mut paged, id, mesh, &[view_left, view_right]);
    let edited = draw(&mut paged, id, &right);
    assert!(edited != before);
    assert!(edited == draw(&mut eager, id, &right));
    assert!(draw(&mut paged, id, &left) == draw(&mut eager, id, &left));

    sync(&mut paged, id, mesh, &[view_left]);
    assert!(paged.mesh_buffer_profile().bytes < full_bytes);
    assert_eq!(history.undo(&mut scene).as_deref(), Some("Draw off-screen"));
    let mesh = &mut scene.pieces[0].mesh;
    sync(&mut paged, id, mesh, &[view_left]);
    sync(&mut paged, id, mesh, &[view_right]);
    assert!(before == draw(&mut paged, id, &right));

    // A caller can display a preview while each call uploads one page.
    // Check that the finished view matches the eager view after Undo.
    let step_to_right = |paged: &mut ViewportRenderer, mesh: &mut Mesh| {
        sync(paged, id, mesh, &[view_left]);
        let mut pending = usize::MAX;
        let mut steps = 0;
        while pending > 0 {
            let mut next_pending = 0;
            paged.sync_with_upload_limit(
                &device,
                &queue,
                id,
                mesh,
                MeshView { split_angle_deg: angle, wireframe: true, frustums: &[view_right] },
                PageUploadBudget { cache_bytes: 1, max_new_pages: 1, pending: Some(&mut next_pending) },
            );
            assert!(next_pending < pending);
            if steps > 0 {
                assert_eq!(next_pending, pending - 1);
            }
            pending = next_pending;
            steps += 1;
        }
        assert!(steps > 1);
    };
    step_to_right(&mut paged, mesh);
    assert!(before == draw(&mut paged, id, &right));

    // Moving vertices across the boundary must invalidate off-screen bounds.
    let vertex = mesh.triangles[hit.triangle as usize][0];
    mesh.positions[vertex as usize].x -= 12.0;
    mesh.update_after_move(&[vertex]);
    eager.sync(&device, &queue, id, &mut mesh.clone(), angle, true);
    sync(&mut paged, id, mesh, &[view_left]);
    assert!(
        paged.meshes[&id]
            .vertices
            .iter()
            .any(|page| { page.layout.as_ref().unwrap().faces.contains(&(hit.triangle as usize)) })
    );
    assert!(draw(&mut paged, id, &left) == draw(&mut eager, id, &left));
    sync(&mut paged, id, mesh, &[view_right]);
    let right_after_move = draw(&mut paged, id, &right);
    step_to_right(&mut paged, mesh);
    assert!(right_after_move == draw(&mut paged, id, &right));

    // Shadow maps and transformed instances request full geometry.
    paged.sync(&device, &queue, id, mesh, angle, true);
    assert_eq!(paged.meshes[&id].partitions.iter().map(|p| p.index_count as usize / 3).sum::<usize>(), full_count);
}
