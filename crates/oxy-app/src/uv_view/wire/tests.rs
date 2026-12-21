use super::*;
use crate::uv_view::{Component, Layout, UvView};
use egui::{Rect, pos2, vec2};
use glam::Vec2;

#[test]
fn pan_and_zoom_keep_the_last_island_across_the_old_draw_limits() {
    for count in [11_999, 12_000, 12_001, 32_001] {
        for (scale, pan) in [(1.0, 0.0), (1.0, 31.0), (1.2, -10.0)] {
            let mut wire = Wire::default();
            let mut dots = Wire::default();
            for i in 0..count {
                // Twenty dense cells followed by a separate island in mesh order.
                let cell = i % 20;
                let p = if i == count - 1 {
                    pos2(470.0, 150.0)
                } else {
                    pos2(64.0 * (cell % 5) as f32, 64.0 * (cell / 5) as f32)
                };
                let a = p * scale + vec2(pan, 0.0);
                wire.line([a, a + vec2(scale, scale)], Stroke::new(1.0, Color32::GRAY));
                dots.point(a, 1.6, Color32::GRAY);
            }
            wire.append(dots);
            assert_eq!(wire.marks.len(), 2 * count);
            let last = [470.0 * scale + pan, 150.0 * scale];
            assert_eq!(wire.marks[count - 1].ends[0], last);
            assert_eq!(wire.marks[2 * count - 1].ends, [last; 2]);
        }
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn dense_uv_wire_draws_late_borders_interiors_and_points() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut renderer = egui_wgpu::Renderer::new(&device, format, Default::default());
    renderer.callback_resources.insert(UvTargetFormat(format));

    // Each independent quad supplies four borders, one shared diagonal and
    // four points. Inspect the last quad with all three former limits exceeded.
    let mut triangles = Vec::new();
    let mut corners = Vec::new();
    for i in 0..=12_000 {
        let n = i * 4;
        triangles.extend([[n, n + 1, n + 2], [n, n + 2, n + 3]]);
        let (a, side) = if i == 12_000 {
            (Vec2::splat(0.5), 0.25)
        } else {
            (Vec2::new((i % 120) as f32, (i / 120) as f32) / 300.0, 0.002)
        };
        corners
            .extend([[a, a + Vec2::X * side, a + Vec2::splat(side)], [a, a + Vec2::splat(side), a + Vec2::Y * side]]);
    }
    let mut pane =
        UvView { layout: Some(Layout::build(triangles, corners)), component: Component::Point, ..Default::default() };
    let ctx = egui::Context::default();
    let rect = Rect::from_min_size(Pos2::ZERO, vec2(640.0, 480.0));
    let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(rect), ..Default::default() }, |ui| {
        pane.panel(ui, "", false, false, None);
    });
    let canvas = output.shapes.iter().find(|s| matches!(s.shape, egui::Shape::Callback(_))).unwrap().clip_rect;
    let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
    for (id, changes) in output.textures_delta.set.drain() {
        for delta in changes {
            renderer.update_texture(&device, &queue, id, &delta);
        }
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: 640, height: 480, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let screen = ScreenDescriptor { size_in_pixels: [640, 480], pixels_per_point: 1.0 };
    let mut encoder = device.create_command_encoder(&Default::default());
    let extra = renderer.update_buffers(&device, &queue, &mut encoder, &shapes, &screen);
    {
        let view = texture.create_view(&Default::default());
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Default::default(),
                })],
                ..Default::default()
            })
            .forget_lifetime();
        renderer.render(&mut pass, &shapes, &screen);
    }
    let pixels = crate::snapshot::copy_to_buffer(&device, &mut encoder, &texture, None).unwrap();
    queue.submit(extra.into_iter().chain([encoder.finish()]));
    let png = pixels.encode(&device, crate::snapshot::Format::Png).unwrap();
    let image = image::load_from_memory(&png).unwrap().to_rgb8();
    let start = canvas.center();
    let side = canvas.shrink(10.0).size().min_elem() * 0.25;
    let brightest = |p: Pos2| {
        let x = p.x as u32;
        let y = p.y as u32;
        (y - 1..=y + 1)
            .flat_map(|j| (x - 1..=x + 1).map(move |i| (i, j)))
            .map(|(i, j)| image.get_pixel(i, j)[0])
            .max()
            .unwrap()
    };
    assert!(brightest(start) > 140, "point");
    assert!(brightest(start + vec2(0.5 * side, 0.0)) > 95, "border");
    assert!(brightest(start + vec2(0.5 * side, -0.5 * side)) > 60, "diagonal");
    assert!(brightest(start + vec2(0.5 * side, -0.2 * side)) < 50, "empty interior");
}
