//! Read the rendered viewport or window for image export, the local agent,
//! and automated screenshots.

use image::ImageEncoder;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    #[default]
    Viewport,
    Window,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    #[default]
    Png,
    Jpeg,
    WebP,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::WebP => "WebP",
        }
    }

    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Png => &["png"],
            Self::Jpeg => &["jpg", "jpeg"],
            Self::WebP => &["webp"],
        }
    }

    pub fn export_path(self, path: PathBuf) -> Result<PathBuf, String> {
        export_path(path, self.extensions(), self.label())
    }
}

pub(crate) fn export_path(path: PathBuf, extensions: &[&str], label: &str) -> Result<PathBuf, String> {
    if let Some(ext) = path.extension() {
        if ext.to_str().is_some_and(|ext| extensions.iter().any(|e| e.eq_ignore_ascii_case(ext))) {
            return Ok(path);
        }
        return Err(format!("Use a .{} file name for {label} export.", extensions[0]));
    }
    let path = path.with_extension(extensions[0]);
    // The save dialog can only confirm an overwrite at the path it returns.
    if path.try_exists().map_err(|e| e.to_string())? {
        return Err(format!("{} already exists. Select it by its full name to replace it.", path.display()));
    }
    Ok(path)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub area: Area,
    pub format: Format,
}

pub struct Request {
    pub path: PathBuf,
    pub format: Format,
    pub source: Source,
}

#[derive(Debug)]
pub enum Source {
    Screen(Area),
    Camera { document: u64, shot: oxy_doc::cameras::Shot },
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Screen(_) => "screenshot",
            Self::Camera { .. } => "viewport render",
        }
    }
}

pub struct Pending {
    buffer: wgpu::Buffer,
    width: u32,
    height: u32,
    padded_row: u32,
    bgra: bool,
}

pub fn viewport_crop([x, y, width, height]: [f32; 4]) -> [u32; 4] {
    [
        x.round().max(0.0) as u32,
        y.round().max(0.0) as u32,
        width.round().max(1.0) as u32,
        height.round().max(1.0) as u32,
    ]
}

pub(crate) fn camera_size_supported([width, height]: [u32; 2]) -> bool {
    use oxy_doc::cameras::MAX_OUTPUT_SIDE;
    (1..=MAX_OUTPUT_SIDE).contains(&width)
        && (1..=MAX_OUTPUT_SIDE).contains(&height)
        && u64::from(width) * u64::from(height) <= 4096 * 4096
}

/// Render a saved camera directly into its output frame and queue readback.
/// The caller submits the live frame before reusing the viewport's uniforms.
pub(crate) fn render_camera(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut oxy_render::ViewportRenderer,
    format: wgpu::TextureFormat,
    shot: &oxy_doc::cameras::Shot,
    settings: oxy_render::ViewSettings,
    items: &[oxy_render::DrawItem],
) -> Result<Pending, String> {
    let [width, height] = shot.output;
    if !camera_size_supported(shot.output) {
        return Err("Reduce the camera output to 16 megapixels or less".into());
    }
    let limits = device.limits();
    if width.max(height) > limits.max_texture_dimension_2d || readback_size(width, height) > limits.max_buffer_size {
        return Err("The camera output exceeds this graphics device's image size limit".into());
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Presentation viewport render"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let viewport = [0.0, 0.0, width as f32, height as f32];
    let camera = crate::shot_camera::raster_camera(shot);
    let settings = crate::shot_camera::raster_settings(settings);
    renderer.set_reference_planes(device, queue, std::iter::empty());
    renderer.set_splat_reference(device, queue, 0, None, &camera, viewport);
    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("Presentation viewport render") });
    renderer.render(
        device,
        queue,
        &mut encoder,
        &oxy_render::RenderTarget { view: &view, size: (width, height), viewport, clear: true },
        &camera,
        &settings,
        items,
    );
    let pending = copy_to_buffer(device, &mut encoder, &texture, None)
        .ok_or("This graphics device does not support viewport render readback")?;
    queue.submit([encoder.finish()]);
    Ok(pending)
}

fn aligned_row(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

fn readback_size(width: u32, height: u32) -> u64 {
    u64::from(aligned_row(width)) * u64::from(height)
}

pub fn copy_to_buffer(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    crop: Option<[u32; 4]>,
) -> Option<Pending> {
    if !texture.usage().contains(wgpu::TextureUsages::COPY_SRC) {
        return None;
    }
    let bgra = match texture.format().remove_srgb_suffix() {
        wgpu::TextureFormat::Bgra8Unorm => true,
        wgpu::TextureFormat::Rgba8Unorm => false,
        _ => return None,
    };
    let (full_width, full_height) = (texture.width(), texture.height());
    let [x, y, width, height] = crop.unwrap_or([0, 0, full_width, full_height]);
    let x = x.min(full_width - 1);
    let y = y.min(full_height - 1);
    let width = width.clamp(1, full_width - x);
    let height = height.clamp(1, full_height - y);
    let padded_row = aligned_row(width);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("screenshot"),
        size: u64::from(padded_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut src = texture.as_image_copy();
    src.origin = wgpu::Origin3d { x, y, z: 0 };
    encoder.copy_texture_to_buffer(
        src,
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded_row), rows_per_image: None },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    Some(Pending { buffer, width, height, padded_row, bgra })
}

impl Pending {
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn encode(self, device: &wgpu::Device, format: Format) -> Result<Vec<u8>, String> {
        let slice = self.buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
        let rgb = unpack_rgb(&mapped, self.width, self.height, self.padded_row, self.bgra);
        drop(mapped);
        encode_image(self.width, self.height, &rgb, format)
    }

    pub fn save(self, device: &wgpu::Device, path: &Path, format: Format) -> Result<(), String> {
        let bytes = self.encode(device, format)?;
        oxy_io::write_atomic(path, &bytes).map_err(|e| e.to_string())
    }
}

fn unpack_rgb(bytes: &[u8], width: u32, height: u32, padded_row: u32, bgra: bool) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for row in bytes.chunks_exact(padded_row as usize).take(height as usize) {
        for pixel in row[..width as usize * 4].as_chunks::<4>().0 {
            if bgra {
                rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
            } else {
                rgb.extend_from_slice(&pixel[..3]);
            }
        }
    }
    rgb
}

pub(crate) fn encode_image(width: u32, height: u32, rgb: &[u8], format: Format) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    match format {
        Format::Png => {
            let mut encoder = png::Encoder::new(&mut bytes, width, height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            writer.write_image_data(rgb).map_err(|e| e.to_string())?;
            writer.finish().map_err(|e| e.to_string())?;
        }
        Format::Jpeg => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90)
            .write_image(rgb, width, height, image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?,
        Format::WebP => image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
            .write_image(rgb, width, height, image::ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?,
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_export_size_accepts_portrait_and_caps_readback() {
        assert!(camera_size_supported([321, 513]));
        assert!(camera_size_supported([4096, 4096]));
        assert!(!camera_size_supported([4097, 4096]));
        assert!(!camera_size_supported([0, 1080]));
        assert!(!camera_size_supported([u32::MAX, 1]));
        assert_eq!(readback_size(321, 513), 1536 * 513);
    }

    #[test]
    #[ignore = "requires a wgpu adapter"]
    fn viewport_camera_export_uses_the_saved_frame() {
        use oxy_render::{BackgroundStyle, DrawItem, ViewSettings, ViewportRenderer};
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            required_features: adapter.features() & oxy_render::optional_features(),
            ..Default::default()
        }))
        .unwrap();
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut renderer = ViewportRenderer::new(&device, &queue, format);
        let mut mesh = oxy_mesh::primitives::icosphere(3, 0.65);
        renderer.sync(&device, &queue, 1, &mut mesh, oxy_render::DEFAULT_SPLIT_ANGLE_DEG, false);
        let items = [DrawItem {
            id: 1,
            active: true,
            kind: oxy_render::DrawKind::Piece,
            material: 0,
            instances: None,
            wireframe: false,
            color_map: false,
            fur_colors: None,
            glass: None,
        }];
        let settings = ViewSettings {
            background_style: BackgroundStyle::Flat,
            ambient_occlusion: 0.0,
            cavity: 0.0,
            anti_aliasing: true,
            ..Default::default()
        };
        let mut shot = oxy_doc::cameras::Shot { output: [321, 513], ..Default::default() };
        let mut export = |shot: &oxy_doc::cameras::Shot| {
            let pending = render_camera(&device, &queue, &mut renderer, format, shot, settings, &items).unwrap();
            let png = pending.encode(&device, Format::Png).unwrap();
            image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap().into_rgb8()
        };
        let portrait = export(&shot);
        assert_eq!(portrait.dimensions(), (321, 513));
        assert_ne!(portrait.get_pixel(160, 256), portrait.get_pixel(0, 0));
        shot.output = [513, 321];
        shot.target = glam::Vec3::X * 10.0;
        let panned = export(&shot);
        assert_eq!(panned.dimensions(), (513, 321));
        assert_eq!(panned.get_pixel(256, 160), panned.get_pixel(0, 0));
    }

    #[test]
    fn screenshot_formats_round_trip_rgb() {
        let pixel = [67, 128, 210];
        let rgb = pixel.repeat(32);
        let png = encode_image(8, 4, &rgb, Format::Png).unwrap();
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().unwrap();
        let mut output = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut output).unwrap();
        assert_eq!((info.width, info.height), (8, 4));
        assert_eq!(output, rgb);

        for (format, codec, tolerance) in
            [(Format::Jpeg, image::ImageFormat::Jpeg, 3), (Format::WebP, image::ImageFormat::WebP, 0)]
        {
            let bytes = encode_image(8, 4, &rgb, format).unwrap();
            let decoded = image::load_from_memory_with_format(&bytes, codec).unwrap().into_rgb8();
            assert_eq!(decoded.dimensions(), (8, 4));
            assert!(decoded.as_raw().iter().zip(&rgb).all(|(a, b)| a.abs_diff(*b) <= tolerance));
        }
    }

    #[test]
    fn readback_ignores_alignment_and_restores_channel_order() {
        let bytes = [20, 10, 200, 0, 0, 0, 0, 0, 50, 30, 254, 0, 0, 0, 0, 0];
        assert_eq!(unpack_rgb(&bytes, 1, 2, 8, true), [200, 10, 20, 254, 30, 50]);
        assert_eq!(unpack_rgb(&bytes, 1, 2, 8, false), [20, 10, 200, 50, 30, 254]);
    }

    #[test]
    fn screenshot_path_respects_the_selected_format() {
        assert_eq!(Format::Jpeg.export_path("image.JPEG".into()).unwrap(), Path::new("image.JPEG"));
        assert!(Format::Png.export_path("project.oxb".into()).is_err());
        assert!(Format::Png.export_path("image.jpg".into()).is_err());

        let dir = std::env::temp_dir().join(format!("oxy-screenshot-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("capture");
        let png = base.with_extension("png");
        assert_eq!(Format::Png.export_path(base.clone()).unwrap(), png);
        std::fs::write(&png, b"keep this").unwrap();
        assert!(Format::Png.export_path(base).is_err());
        assert_eq!(std::fs::read(&png).unwrap(), b"keep this");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
