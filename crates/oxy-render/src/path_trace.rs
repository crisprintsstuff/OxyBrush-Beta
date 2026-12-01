//! CPU reference path tracer for RFC 0066. Operates on an immutable snapshot.
//! The transport and thin-lens models follow *Physically Based Rendering*, 4e,
//! "A Better Path Tracer" and "Projective Camera Models".

mod bsdf;
mod dielectric;
mod gpu;
mod light;

pub use gpu::GpuPreview;
pub use light::TraceLighting;

use crate::{Camera, GlassMaterial};
use glam::{Vec2, Vec3};
use oxy_mesh::{
    Aabb,
    render_material::{RenderMaterial, RenderTexture, RenderTextures},
};
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_TRIANGLES: usize = 1_000_000;
pub const MAX_VERTICES: usize = 1_000_000;
/// Keep full-size RGB output under 48 MiB.
pub const MAX_IMAGE_PIXELS: u64 = 4096 * 4096;

#[derive(Clone, Copy)]
pub struct Vertex {
    pub position: Vec3,
    pub normal: Vec3,
    /// sRGB vertex paint from the sculpt mesh.
    pub paint: Vec3,
}

#[derive(Clone, Copy)]
pub struct Triangle {
    pub vertices: [u32; 3],
    pub material: u32,
    pub uv: Option<[Vec2; 3]>,
}

#[derive(Clone, Copy)]
struct Primitive {
    triangle: Triangle,
    bounds: Aabb,
}

struct Node {
    bounds: Aabb,
    kind: NodeKind,
}

enum NodeKind {
    Leaf { first: usize, count: usize },
    Branch { left: usize, right: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Material {
    pub surface: RenderMaterial,
    pub glass: Option<GlassMaterial>,
    pub textures: RenderTextures,
}

impl From<RenderMaterial> for Material {
    fn from(surface: RenderMaterial) -> Self {
        Self { surface, glass: None, textures: RenderTextures::default() }
    }
}

pub struct TraceScene {
    vertices: Vec<Vertex>,
    primitives: Vec<Primitive>,
    nodes: Vec<Node>,
    materials: Vec<bsdf::Material>,
    glass: Vec<Option<dielectric::Dielectric>>,
    textures: Vec<RenderTextures>,
    lighting: TraceLighting,
}

#[derive(Clone, Copy)]
struct Ray {
    origin: Vec3,
    direction: Vec3,
}

#[derive(Clone, Copy)]
struct Hit {
    triangle: Triangle,
    distance: f32,
    weights: Vec3,
}

fn intersect(ray: Ray, [a, b, c]: [Vec3; 3]) -> Option<(f32, Vec3)> {
    let ab = b - a;
    let ac = c - a;
    let p = ray.direction.cross(ac);
    let inverse = ab.dot(p).recip();
    let offset = ray.origin - a;
    let u = offset.dot(p) * inverse;
    let q = offset.cross(ab);
    let v = ray.direction.dot(q) * inverse;
    let t = ac.dot(q) * inverse;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t > 0.0 && t.is_finite()).then_some((t, Vec3::new(1.0 - u - v, u, v)))
}

impl TraceScene {
    /// Snapshot triangles index the supplied vertices. Building the BVH can
    /// run off the UI thread and is interrupted when the shot is discarded.
    pub fn build(
        mut vertices: Vec<Vertex>,
        triangles: Vec<Triangle>,
        materials: Vec<Material>,
        lighting: TraceLighting,
        canceled: &AtomicBool,
    ) -> Option<Self> {
        let mut primitives = Vec::with_capacity(triangles.len());
        for (i, triangle) in triangles.into_iter().enumerate() {
            if i % 4096 == 0 && canceled.load(Ordering::Relaxed) {
                return None;
            }
            if triangle.material as usize >= materials.len()
                || triangle.vertices.iter().any(|&index| index as usize >= vertices.len())
            {
                continue;
            }
            let [a, b, c] = triangle.vertices.map(|index| vertices[index as usize].position);
            if a.is_finite() && b.is_finite() && c.is_finite() {
                primitives.push(Primitive { triangle, bounds: Aabb::from_points([a, b, c]) });
            }
        }
        let mut nodes = Vec::new();
        if !primitives.is_empty() {
            build_node(&mut primitives, 0, &mut nodes, canceled)?;
        }
        for (i, vertex) in vertices.iter_mut().enumerate() {
            if i % 4096 == 0 && canceled.load(Ordering::Relaxed) {
                return None;
            }
            vertex.paint = linear_from_srgb(vertex.paint);
        }
        let glass = if materials.iter().any(|material| material.glass.is_some()) {
            materials.iter().map(|material| material.glass.map(dielectric::Dielectric::from)).collect()
        } else {
            Vec::new()
        };
        let textures = if materials.iter().any(|material| !material.textures.is_empty()) {
            materials
                .iter()
                .map(|material| {
                    let valid = |slot: &Option<RenderTexture>| slot.as_ref().filter(|texture| texture.valid()).cloned();
                    RenderTextures {
                        base_color: valid(&material.textures.base_color),
                        base_color_layers: None,
                        metallic_roughness: valid(&material.textures.metallic_roughness),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let materials = materials
            .into_iter()
            .map(|material| material.surface)
            .map(|material| if material.valid() { material } else { RenderMaterial::default() })
            .map(bsdf::Material::from)
            .collect();
        Some(Self { vertices, primitives, nodes, materials, glass, textures, lighting })
    }

    fn hit(&self, ray: Ray, limit: f32) -> Option<Hit> {
        let mut best = None;
        if !self.nodes.is_empty() {
            self.hit_node(0, ray, ray.direction.recip(), limit, &mut best);
        }
        best
    }

    fn hit_node(&self, index: usize, ray: Ray, inverse: Vec3, limit: f32, best: &mut Option<Hit>) {
        let node = &self.nodes[index];
        let limit = best.map_or(limit, |hit| hit.distance);
        if entry(node.bounds, ray, inverse) >= limit {
            return;
        }
        match node.kind {
            NodeKind::Leaf { first, count } => {
                for primitive in &self.primitives[first..first + count] {
                    let positions = primitive.triangle.vertices.map(|i| self.vertices[i as usize].position);
                    if let Some((distance, weights)) = intersect(ray, positions)
                        && distance < best.map_or(limit, |hit| hit.distance)
                    {
                        *best = Some(Hit { triangle: primitive.triangle, distance, weights });
                    }
                }
            }
            NodeKind::Branch { left, right } => {
                let (near, far) =
                    if entry(self.nodes[left].bounds, ray, inverse) <= entry(self.nodes[right].bounds, ray, inverse) {
                        (left, right)
                    } else {
                        (right, left)
                    };
                self.hit_node(near, ray, inverse, limit, best);
                self.hit_node(far, ray, inverse, limit, best);
            }
        }
    }

    fn trace(&self, mut ray: Ray, random: &mut Random) -> Vec3 {
        let mut radiance = Vec3::ZERO;
        let mut throughput = Vec3::ONE;
        let mut scatter_pdf = 0.0;
        let mut mediums = dielectric::Mediums::default();
        let max_bounces = if self.glass.is_empty() { 4 } else { 8 };
        let mut opaque_bounces = 0;
        for bounce in 0..=max_bounces {
            let hit = self.hit(ray, f32::INFINITY);
            if bounce > 0
                && let Some((_, emission, light_pdf)) = self.hit_light(ray, hit.map_or(f32::INFINITY, |h| h.distance))
            {
                let weight = if scatter_pdf == 0.0 { 1.0 } else { power_heuristic(scatter_pdf, light_pdf) };
                radiance += throughput * emission * weight;
                break;
            }
            let Some(hit) = hit else {
                let weight = if scatter_pdf == 0.0 {
                    1.0
                } else {
                    power_heuristic(scatter_pdf, self.lighting.environment_pdf(ray.direction))
                };
                radiance += throughput * self.lighting.environment(ray.direction) * weight;
                break;
            };
            if bounce == max_bounces {
                break;
            }
            let [a, b, c] = hit.triangle.vertices.map(|i| self.vertices[i as usize]);
            let mut geometric = (b.position - a.position).cross(c.position - a.position).normalize_or_zero();
            let front = geometric.dot(ray.direction) <= 0.0;
            if !front {
                geometric = -geometric;
            }
            let Vec3 { x, y, z } = hit.weights;
            let mut normal = (a.normal * x + b.normal * y + c.normal * z).normalize_or(geometric);
            if normal.dot(geometric) < 0.0 {
                normal = -normal;
            }
            if normal.dot(ray.direction) >= 0.0 {
                normal = geometric;
            }
            let point = ray.origin + ray.direction * hit.distance;
            let epsilon = (point.abs().max_element() * 4.0 * f32::EPSILON).max(1e-6);
            if !self.glass.is_empty() {
                throughput *= mediums.attenuation(hit.distance);
            }
            let material = hit.triangle.material;
            if let Some(&Some(glass)) = self.glass.get(material as usize) {
                let interface = dielectric::Interface { material, front, normal, geometric, incoming: ray.direction };
                let Some((direction, weight)) = mediums.scatter(glass, interface, random) else { break };
                throughput *= weight;
                scatter_pdf = 0.0;
                let side = if direction.dot(geometric) > 0.0 { 1.0 } else { -1.0 };
                ray = Ray { origin: point + geometric * (side * epsilon), direction };
                continue;
            }
            if opaque_bounces == 4 {
                break;
            }
            opaque_bounces += 1;
            let paint = a.paint * x + b.paint * y + c.paint * z;
            let mut surface = self.materials[material as usize];
            if let (Some(textures), Some([a, b, c])) = (self.textures.get(material as usize), hit.triangle.uv) {
                let uv = a * x + b * y + c * z;
                if let Some(texture) = &textures.base_color {
                    surface.color *= sample_texture(texture, uv, true);
                }
                if let Some(texture) = &textures.metallic_roughness {
                    let map = sample_texture(texture, uv, false);
                    surface.alpha = (surface.alpha.sqrt() * map.y).max(RenderMaterial::MIN_ROUGHNESS).powi(2);
                    surface.metallic *= map.z;
                }
            }
            let surface = surface.surface(paint, normal, -ray.direction);
            let origin = point + geometric * epsilon;
            radiance += throughput * (surface.emission + self.direct(&surface, origin, geometric, random));

            // Take the final scattered ray as well. At that depth it either
            // finds a light/environment or ends on geometry. This keeps the
            // two MIS estimators paired for the last directly lit surface.
            let direction = surface.sample(random);
            let (response, pdf) = surface.evaluate(direction);
            if direction.dot(geometric) <= 0.0 || pdf <= 0.0 || response.max_element() <= 0.0 {
                return radiance;
            }
            throughput *= response / pdf;
            scatter_pdf = pdf;
            ray = Ray { origin, direction };
        }
        radiance
    }

    fn hit_light(&self, ray: Ray, limit: f32) -> Option<(f32, Vec3, f32)> {
        let mut nearest = None;
        for light in &self.lighting.lights {
            if let Some(hit) = light.intersect(ray, nearest.map_or(limit, |(distance, _, _)| distance)) {
                nearest = Some(hit);
            }
        }
        nearest
    }

    fn occluded(&self, ray: Ray, limit: f32) -> bool {
        self.hit(ray, limit).is_some() || self.hit_light(ray, limit).is_some()
    }

    fn direct(&self, surface: &bsdf::Surface, origin: Vec3, geometric: Vec3, random: &mut Random) -> Vec3 {
        let mut direct = Vec3::ZERO;
        for light in &self.lighting.lights {
            let Some(sample) = light.sample(origin, random) else { continue };
            if geometric.dot(sample.direction) <= 0.0 || sample.radiance.max_element() <= 0.0 {
                continue;
            }
            let (response, scattering_pdf) = surface.evaluate(sample.direction);
            if response.max_element() <= 0.0 {
                continue;
            }
            let ray = Ray { origin, direction: sample.direction };
            let limit = sample.distance * (1.0 - 4.0 * f32::EPSILON);
            if light.shadows && self.occluded(ray, limit) {
                continue;
            }
            let weight = if sample.pdf == 0.0 {
                1.0
            } else if light.shadows {
                power_heuristic(sample.pdf, scattering_pdf) / sample.pdf
            } else {
                sample.pdf.recip()
            };
            direct += response * sample.radiance * weight;
        }
        let direction = self.lighting.sample_environment(random);
        if direction.dot(geometric) > 0.0 {
            let (response, scattering_pdf) = surface.evaluate(direction);
            if response.max_element() > 0.0 && !self.occluded(Ray { origin, direction }, f32::INFINITY) {
                let pdf = self.lighting.environment_pdf(direction);
                direct +=
                    response * self.lighting.environment(direction) * (power_heuristic(pdf, scattering_pdf) / pdf);
            }
        }
        direct
    }
}

/// Power heuristic for the two independent sampling strategies per light.
fn power_heuristic(sampled: f32, other: f32) -> f32 {
    1.0 / (1.0 + (other / sampled).powi(2))
}

fn linear_from_srgb(color: Vec3) -> Vec3 {
    color.clamp(Vec3::ZERO, Vec3::ONE).map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) })
}

/// Mesh UVs have their origin at the lower left. Filter around texel
/// centers with repeat wrapping, converting sRGB before interpolation.
fn sample_texture(texture: &RenderTexture, uv: Vec2, srgb: bool) -> Vec3 {
    if !uv.is_finite() {
        return Vec3::ONE;
    }
    let [width, height] = texture.size;
    let u = uv.x.rem_euclid(1.0) * width as f32 - 0.5;
    let v = (1.0 - uv.y).rem_euclid(1.0) * height as f32 - 0.5;
    let (x, y) = (u.floor() as i32, v.floor() as i32);
    let at = |x: i32, y: i32| {
        let offset = (y.rem_euclid(height as i32) as usize * width as usize + x.rem_euclid(width as i32) as usize) * 3;
        let rgb = Vec3::new(
            f32::from(texture.rgb[offset]),
            f32::from(texture.rgb[offset + 1]),
            f32::from(texture.rgb[offset + 2]),
        ) / 255.0;
        if srgb { linear_from_srgb(rgb) } else { rgb }
    };
    let top = at(x, y).lerp(at(x + 1, y), u - x as f32);
    let bottom = at(x, y + 1).lerp(at(x + 1, y + 1), u - x as f32);
    top.lerp(bottom, v - y as f32)
}

fn entry(bounds: Aabb, ray: Ray, inverse: Vec3) -> f32 {
    // Handle exactly parallel rays on a slab boundary without multiplying
    // zero by infinity.
    if inverse.is_finite() {
        return bounds.ray_entry(ray.origin, inverse).unwrap_or(f32::INFINITY);
    }
    let mut near: f32 = 0.0;
    let mut far = f32::INFINITY;
    for axis in 0..3 {
        if inverse[axis].is_finite() {
            let low = (bounds.min[axis] - ray.origin[axis]) * inverse[axis];
            let high = (bounds.max[axis] - ray.origin[axis]) * inverse[axis];
            near = near.max(low.min(high));
            far = far.min(low.max(high));
        } else if ray.origin[axis] < bounds.min[axis] || ray.origin[axis] > bounds.max[axis] {
            return f32::INFINITY;
        }
    }
    if near <= far { near } else { f32::INFINITY }
}

fn build_node(
    primitives: &mut [Primitive],
    first: usize,
    nodes: &mut Vec<Node>,
    canceled: &AtomicBool,
) -> Option<usize> {
    if canceled.load(Ordering::Relaxed) {
        return None;
    }
    let bounds = primitives.iter().fold(Aabb::EMPTY, |acc, p| acc.union(&p.bounds));
    let index = nodes.len();
    nodes.push(Node { bounds, kind: NodeKind::Leaf { first, count: primitives.len() } });
    if primitives.len() > 8 {
        let extent = bounds.extent();
        let axis = extent.max_position();
        let middle = primitives.len() / 2;
        let (left, _, _) = primitives
            .select_nth_unstable_by(middle, |a, b| a.bounds.center()[axis].total_cmp(&b.bounds.center()[axis]));
        let left = build_node(left, first, nodes, canceled)?;
        let right = build_node(&mut primitives[middle..], first + middle, nodes, canceled)?;
        nodes[index].kind = NodeKind::Branch { left, right };
    }
    Some(index)
}

struct Random(u32);

impl Random {
    fn for_pixel(index: u32, sample: u32) -> Self {
        let mut seed = index.wrapping_add(sample.wrapping_mul(0x9e37_79b9));
        seed = (seed ^ (seed >> 16)).wrapping_mul(0x7feb_352d);
        seed = (seed ^ (seed >> 15)).wrapping_mul(0x846c_a68b);
        Self((seed ^ (seed >> 16)).max(1))
    }

    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    fn disk(&mut self) -> (f32, f32) {
        (self.next().sqrt(), std::f32::consts::TAU * self.next())
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct TraceCamera {
    pub camera: Camera,
    pub aspect: f32,
    /// Aperture radius in scene units. Zero for a pinhole.
    pub aperture: f32,
    pub focus_depth: f32,
}

struct RayCamera {
    origin: Vec3,
    forward: Vec3,
    right: Vec3,
    up: Vec3,
    half_height: f32,
    aspect: f32,
    orthographic: bool,
    aperture: f32,
    focus_depth: f32,
}

impl From<TraceCamera> for RayCamera {
    fn from(trace: TraceCamera) -> Self {
        let camera = trace.camera;
        let forward = camera.forward();
        let up = camera.up();
        let half_height = (camera.fov_y * 0.5).tan();
        let (origin, half_height) = if camera.orthographic {
            (camera.eye() - forward * (camera.distance * 100.0), half_height * camera.distance)
        } else {
            (camera.eye(), half_height)
        };
        Self {
            origin,
            forward,
            up,
            right: forward.cross(up).normalize_or(Vec3::X),
            half_height,
            aspect: trace.aspect,
            orthographic: camera.orthographic,
            aperture: trace.aperture,
            focus_depth: trace.focus_depth,
        }
    }
}

impl RayCamera {
    fn ray(&self, uv: Vec2, random: &mut Random) -> Ray {
        let lens = if self.aperture > 0.0 && !self.orthographic { random.disk() } else { (0.0, 0.0) };
        self.ray_at_lens(uv, lens)
    }

    fn ray_at_lens(&self, uv: Vec2, (radius, angle): (f32, f32)) -> Ray {
        let screen = self.right * ((uv.x * 2.0 - 1.0) * self.aspect) + self.up * (1.0 - uv.y * 2.0);
        if self.orthographic {
            return Ray { origin: self.origin + screen * self.half_height, direction: self.forward };
        }
        let direction = self.forward + screen * self.half_height;
        if self.aperture <= 0.0 {
            return Ray { origin: self.origin, direction: direction.normalize() };
        }
        // The unnormalized direction has unit forward depth, so its focus
        // plane intersection is just direction times the saved focus depth.
        let offset = (self.right * angle.cos() + self.up * angle.sin()) * (radius * self.aperture);
        Ray { origin: self.origin + offset, direction: (direction * self.focus_depth - offset).normalize() }
    }
}

fn pixel_sample(scene: &TraceScene, camera: &RayCamera, [width, height]: [u32; 2], x: u32, y: u32, index: u32) -> Vec3 {
    let mut random = Random::for_pixel(y * width + x, index);
    let uv = Vec2::new((x as f32 + random.next()) / width as f32, (y as f32 + random.next()) / height as f32);
    let ray = camera.ray(uv, &mut random);
    scene.trace(ray, &mut random)
}

/// Add one jittered sample per pixel. A canceled pass is never displayed.
pub fn sample(
    scene: &TraceScene,
    camera: TraceCamera,
    [width, height]: [u32; 2],
    index: u32,
    film: &mut [Vec3],
    canceled: &AtomicBool,
) {
    let camera = RayCamera::from(camera);
    film.par_chunks_mut(width as usize).enumerate().for_each(|(row, pixels)| {
        if canceled.load(Ordering::Relaxed) {
            return;
        }
        for (x, pixel) in pixels.iter_mut().enumerate() {
            *pixel += pixel_sample(scene, &camera, [width, height], x as u32, row as u32, index);
        }
    });
}

pub fn image_size_supported([width, height]: [u32; 2]) -> bool {
    width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS
}

/// Render the requested frame in scanline batches. Each pixel accumulates
/// locally, so memory scales with the RGB output instead of a floating-point
/// film. Report completed rows, and discard incomplete output on cancellation.
pub fn render_image(
    scene: &TraceScene,
    camera: TraceCamera,
    size: [u32; 2],
    samples: u32,
    exposure: f32,
    canceled: &AtomicBool,
    progress: impl FnMut(u32),
) -> Option<Vec<u8>> {
    render_pixels(scene, RenderFrame { camera, size, samples, exposure }, canceled, progress, |linear| {
        encode_pixel(linear, 1.0)
    })
    .map(Vec::into_flattened)
}

#[derive(Clone, Copy)]
pub struct RenderFrame {
    pub camera: TraceCamera,
    pub size: [u32; 2],
    pub samples: u32,
    pub exposure: f32,
}

/// Render a full frame as either packed RGB or another representation of the
/// exposed linear samples. Each pixel is accumulated locally before mapping.
pub fn render_pixels<T: Copy + Default + Send>(
    scene: &TraceScene,
    frame: RenderFrame,
    canceled: &AtomicBool,
    mut progress: impl FnMut(u32),
    encode: impl Fn(Vec3) -> T + Sync,
) -> Option<Vec<T>> {
    const ROWS_PER_BATCH: usize = 8;
    let RenderFrame { camera, size, samples, exposure } = frame;
    if !image_size_supported(size) || samples == 0 || canceled.load(Ordering::Relaxed) {
        return None;
    }
    let camera = RayCamera::from(camera);
    let [width, height] = size;
    let stride = width as usize;
    let mut rgb = vec![T::default(); stride * height as usize];
    let gain = exposure.exp2() / samples as f32;
    for (batch, rows) in rgb.chunks_mut(stride * ROWS_PER_BATCH).enumerate() {
        rows.par_chunks_exact_mut(stride).enumerate().for_each(|(row, pixels)| {
            let y = (batch * ROWS_PER_BATCH + row) as u32;
            for (x, pixel) in pixels.iter_mut().enumerate() {
                if canceled.load(Ordering::Relaxed) {
                    return;
                }
                let mut sum = Vec3::ZERO;
                for index in 0..samples {
                    sum += pixel_sample(scene, &camera, size, x as u32, y, index);
                }
                *pixel = encode(sum * gain);
            }
        });
        if canceled.load(Ordering::Relaxed) {
            return None;
        }
        progress((((batch + 1) * ROWS_PER_BATCH) as u32).min(height));
    }
    Some(rgb)
}

fn encode_pixel(sum: Vec3, gain: f32) -> [u8; 3] {
    let linear = (sum * gain).max(Vec3::ZERO);
    let mapped = linear / (Vec3::ONE + linear);
    mapped.to_array().map(|v| {
        let encoded = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (encoded * 255.0).round() as u8
    })
}

pub fn resolve(film: &[Vec3], samples: u32, exposure: f32) -> Vec<u8> {
    let gain = exposure.exp2() / samples.max(1) as f32;
    let mut rgb = Vec::with_capacity(film.len() * 3);
    for &sum in film {
        rgb.extend(encode_pixel(sum, gain));
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_preview_shader_is_valid_wgsl() {
        let module = naga::front::wgsl::parse_str(gpu::SHADER)
            .unwrap_or_else(|err| panic!("{}", err.emit_to_string(gpu::SHADER)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap();
    }

    #[test]
    #[ignore = "requires a wgpu device"]
    fn gpu_preview_matches_the_cpu_light_and_camera_snapshot() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let gpu = GpuPreview::new(&device, &queue);
        let camera = TraceCamera { camera: Camera::default(), aspect: 25.0 / 19.0, aperture: 0.02, focus_depth: 4.0 };
        let size = [25, 19]; // Partial workgroups and a partial tile at the bottom.
        let cancel = AtomicBool::new(false);
        for (surface, area) in [
            (RenderMaterial { base_color: [220, 134, 65], ..Default::default() }, true),
            (RenderMaterial { metallic: 1.0, roughness: 0.24, ..Default::default() }, false),
        ] {
            let scene = lit_test_scene(surface, Vec3::new(0.9, 0.75, 0.65), area, false);
            let mut cpu = vec![Vec3::ZERO; 25 * 19];
            for index in 0..8 {
                sample(&scene, camera, size, index, &mut cpu, &cancel);
            }
            let mut output = None;
            gpu.render(&scene, camera, size, 8, &cancel, |sums, samples| output = Some((sums, samples))).unwrap();
            let (accumulated, count) = output.unwrap();
            assert_eq!(count, 8);
            assert_eq!(accumulated.len(), cpu.len());
            assert!(accumulated.iter().all(|value| value.is_finite()));
            let total: f32 = cpu.iter().map(|p| p.length()).sum();
            let error: f32 = cpu.iter().zip(accumulated).map(|(a, b)| (*a - b).length()).sum();
            assert!(total > 0.0 && error / total < 0.025, "relative GPU error {}", error / total);
        }
    }

    fn default_scene(vertices: Vec<Vertex>, triangles: Vec<[u32; 3]>, canceled: &AtomicBool) -> TraceScene {
        let triangles = triangles.into_iter().map(|vertices| Triangle { vertices, material: 0, uv: None }).collect();
        TraceScene::build(
            vertices,
            triangles,
            vec![RenderMaterial::default().into()],
            TraceLighting::default(),
            canceled,
        )
        .unwrap()
    }

    #[test]
    fn saved_camera_rays_match_the_preview_gate_and_converge_at_focus() {
        let camera = Camera { yaw: 0.6, pitch: 0.42, roll: 0.5, ..Camera::default() };
        let uv = Vec2::new(0.2, 0.72);
        for ortho in [false, true] {
            for size in [Vec2::new(320.0, 480.0), Vec2::new(480.0, 320.0), Vec2::splat(320.0)] {
                let camera = Camera { orthographic: ortho, ..camera };
                let trace = TraceCamera { camera, aspect: size.x / size.y, aperture: 0.0, focus_depth: 3.0 };
                let pinhole = RayCamera::from(trace).ray_at_lens(uv, (0.0, 0.0));
                let (origin, direction) = camera.ray(uv * size, size);
                assert!(pinhole.direction.abs_diff_eq(direction, 0.0001));
                assert!((origin - pinhole.origin).cross(direction).length() < 0.0001);
                let lens = RayCamera::from(TraceCamera { aperture: 0.25, ..trace }).ray_at_lens(uv, (0.9, 0.7));
                let point_at_focus = |ray: Ray| {
                    let forward = camera.forward();
                    let depth = (ray.origin - camera.eye()).dot(forward);
                    ray.origin + ray.direction * ((trace.focus_depth - depth) / ray.direction.dot(forward))
                };
                assert!(point_at_focus(pinhole).abs_diff_eq(point_at_focus(lens), 0.0001));
                assert_eq!(lens.origin == pinhole.origin, ortho);
            }
        }
    }

    #[test]
    fn bvh_hits_the_closest_triangle_even_with_parallel_rays() {
        let mut vertices = Vec::new();
        let mut triangles = Vec::new();
        for level in (0..20).rev() {
            let first = vertices.len() as u32;
            let depth = -(level as f32);
            for position in [Vec3::new(0.0, 0.0, depth), Vec3::new(1.0, 0.0, depth), Vec3::new(0.0, 1.0, depth)] {
                vertices.push(Vertex { position, normal: Vec3::Z, paint: Vec3::ONE });
            }
            triangles.push([first, first + 1, first + 2]);
        }
        let canceled = AtomicBool::new(false);
        let scene = default_scene(vertices, triangles, &canceled);
        let hit = scene.hit(Ray { origin: Vec3::new(0.0, 0.4, 1.0), direction: -Vec3::Z }, f32::INFINITY).unwrap();
        assert_eq!(hit.distance, 1.0);
        assert!(hit.weights.abs_diff_eq(Vec3::new(0.6, 0.0, 0.4), 1e-6));
        assert!(scene.hit(Ray { origin: Vec3::new(-0.01, 0.4, 1.0), direction: -Vec3::Z }, f32::INFINITY).is_none());
    }

    #[test]
    fn full_image_matches_preview_samples_and_discards_partial_rows() {
        let vertices = [Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::Y].map(|position| Vertex {
            position,
            normal: Vec3::Z,
            paint: Vec3::new(0.4, 0.8, 1.0),
        });
        let canceled = AtomicBool::new(false);
        let scene = default_scene(vertices.to_vec(), vec![[0, 1, 2]], &canceled);
        // A portrait frame with a partial batch at the bottom.
        let size = [7, 19];
        let camera = TraceCamera { camera: Camera::default(), aspect: 7.0 / 19.0, aperture: 0.1, focus_depth: 4.0 };
        let mut film = vec![Vec3::ZERO; 7 * 19];
        for index in 0..5 {
            sample(&scene, camera, size, index, &mut film, &canceled);
        }
        let mut rows = Vec::new();
        let rgb = render_image(&scene, camera, size, 5, 1.0, &canceled, |row| rows.push(row)).unwrap();
        assert_eq!(rgb, resolve(&film, 5, 1.0));
        assert_eq!(rows, [8, 16, 19]);
        assert!(
            render_image(&scene, camera, size, 5, 1.0, &canceled, |_| {
                canceled.store(true, Ordering::Relaxed);
            })
            .is_none()
        );
        assert!(image_size_supported([4096, 4096]));
        assert!(!image_size_supported([8192, 8192]));
        assert!(!image_size_supported([u32::MAX, u32::MAX]));
    }

    #[test]
    fn diffuse_bounce_uses_paint_and_exposure_scales_the_accumulated_film() {
        let vertices = [Vec3::new(-2.0, -2.0, 0.0), Vec3::new(2.0, -2.0, 0.0), Vec3::new(0.0, 2.0, 0.0)]
            .map(|position| Vertex { position, normal: Vec3::Z, paint: Vec3::new(1.0, 0.25, 0.0) });
        let canceled = AtomicBool::new(false);
        let scene = default_scene(vertices.to_vec(), vec![[0, 1, 2]], &canceled);
        let color = scene.trace(Ray { origin: Vec3::Z, direction: -Vec3::Z }, &mut Random::for_pixel(1, 0));
        assert!(color.x > color.y && color.y > color.z);
        assert!(((color.y - color.z) / (color.x - color.z) - 0.050_876).abs() < 1e-6);
        assert_eq!(resolve(&[color], 1, 1.0), resolve(&[2.0 * color], 1, 0.0));
        assert_eq!(resolve(&[color], 1, 0.0), resolve(&[2.0 * color], 2, 0.0));
    }

    fn lit_test_scene(material: RenderMaterial, paint: Vec3, area: bool, blocker: bool) -> TraceScene {
        use crate::lighting::{Light, LightKind, Lighting};
        let mut rig = Lighting { enabled: true, ambient: 0.0, shadows: true, ..Lighting::default() };
        rig.lights = [Light::default(); crate::lighting::MAX_LIGHTS];
        rig.lights[0] = Light {
            kind: if area { LightKind::Area } else { LightKind::Sun },
            on: true,
            azimuth: 0.0,
            elevation: 0.0,
            position: [1.0, 0.0, 1.0],
            aim: [0.0; 3],
            size: 0.12,
            shadows: true,
            ..Light::default()
        };
        let bounds = Aabb::from_points([Vec3::splat(-1.0), Vec3::ONE]);
        let lighting = TraceLighting::from_viewport(&rig, bounds, &Camera::default());
        let mut vertices = [Vec3::new(-2.0, -2.0, 0.0), Vec3::new(2.0, -2.0, 0.0), Vec3::new(0.0, 2.0, 0.0)]
            .map(|position| Vertex { position, normal: Vec3::Z, paint })
            .to_vec();
        let mut triangles = vec![Triangle { vertices: [0, 1, 2], material: 0, uv: None }];
        if blocker {
            vertices.extend(
                [Vec3::new(0.2, -1.0, 1.0), Vec3::new(1.8, -1.0, 1.0), Vec3::new(1.0, 1.0, 1.0)]
                    .map(|position| Vertex { position, normal: Vec3::Z, paint: Vec3::ONE }),
            );
            triangles.push(Triangle { vertices: [3, 4, 5], material: 0, uv: None });
        }
        TraceScene::build(vertices, triangles, vec![material.into()], lighting, &AtomicBool::new(false)).unwrap()
    }

    #[test]
    fn clay_metal_and_paint_respond_to_the_same_light() {
        let material = RenderMaterial { base_color: [210, 134, 70], roughness: 0.65, ..Default::default() };
        let ray = Ray { origin: Vec3::Z * 0.3, direction: Vec3::NEG_Z };
        let render =
            |surface, paint| lit_test_scene(surface, paint, false, false).trace(ray, &mut Random::for_pixel(2, 0));
        let clay = render(material, Vec3::ONE);
        let metal = render(RenderMaterial { metallic: 1.0, ..material }, Vec3::ONE);
        let polished = render(RenderMaterial { metallic: 1.0, roughness: 0.2, ..material }, Vec3::ONE);
        let painted = render(material, Vec3::new(1.0, 0.3, 1.0));
        assert!(clay.x > clay.y && clay.y > clay.z);
        assert_ne!(metal, clay);
        assert!(polished.x > metal.x * 10.0);
        assert_eq!(painted.x, clay.x);
        assert!(painted.y < clay.y * 0.5);
        let emitted = render(RenderMaterial { emission: 2.0, ..material }, Vec3::ONE);
        assert!(emitted.x > clay.x + 1.0);
    }

    #[test]
    fn finite_area_lights_cast_shadows() {
        let ray = Ray { origin: Vec3::Z * 0.3, direction: Vec3::NEG_Z };
        let render = |blocker| {
            let scene = lit_test_scene(RenderMaterial::default(), Vec3::ONE, true, blocker);
            (0..128).map(|seed| scene.trace(ray, &mut Random::for_pixel(seed, 0))).sum::<Vec3>() / 128.0
        };
        let lit = render(false);
        let shadow = render(true);
        assert!(lit.min_element() > 0.02);
        assert!(shadow.max_element() < lit.min_element() * 0.05);
    }

    #[test]
    fn texture_sampling_uses_mesh_uv_origin_repeat_and_linear_color() {
        let texture = RenderTexture { size: [2, 2], rgb: [255, 0, 0, 128, 128, 128, 0, 0, 255, 0, 255, 0].into() };
        assert_eq!(sample_texture(&texture, Vec2::new(0.25, 0.75), true), Vec3::X);
        assert_eq!(sample_texture(&texture, Vec2::new(1.25, 0.25), true), Vec3::Z);
        let gray = Vec2::new(0.75, 0.75);
        assert!((sample_texture(&texture, gray, false).x - 128.0 / 255.0).abs() < 1e-6);
        assert!((sample_texture(&texture, gray, true).x - 0.215_86).abs() < 1e-5);
    }

    #[test]
    fn closed_glass_transmits_and_tints_by_distance_travelled() {
        use crate::lighting::{Light, Lighting};
        let ray = Ray { origin: Vec3::Z * 2.5, direction: Vec3::NEG_Z };
        let render = |thickness: f32| {
            let mut vertices = Vec::new();
            let mut triangles = Vec::new();
            let display = Material {
                glass: Some(GlassMaterial {
                    tint: [230, 130, 255],
                    roughness: 0.0,
                    absorption: 1.2,
                    exit_refraction: true,
                    ..GlassMaterial::CLEAR
                }),
                ..RenderMaterial::default().into()
            };
            let lamp = RenderMaterial { base_color: [255; 3], emission: 4.0, ..Default::default() };
            for (depth, back, material) in [(thickness, false, 0), (0.0, true, 0), (-1.0, false, 1)] {
                let first = vertices.len() as u32;
                let positions = [Vec3::new(-2.0, -2.0, depth), Vec3::new(2.0, -2.0, depth), Vec3::new(0.0, 2.0, depth)];
                let normal = if back { Vec3::NEG_Z } else { Vec3::Z };
                vertices.extend(positions.map(|position| Vertex { position, normal, paint: Vec3::ONE }));
                let mut face = [first, first + 1, first + 2];
                if back {
                    face.swap(1, 2);
                }
                triangles.push(Triangle { vertices: face, material, uv: None });
            }
            let bounds = Aabb::from_points([Vec3::splat(-2.0), Vec3::splat(2.0)]);
            let rig = Lighting {
                enabled: true,
                ambient: 0.0,
                lights: [Light::default(); crate::lighting::MAX_LIGHTS],
                ..Default::default()
            };
            let lighting = TraceLighting::from_viewport(&rig, bounds, &Camera::default());
            let scene =
                TraceScene::build(vertices, triangles, vec![display, lamp.into()], lighting, &AtomicBool::new(false))
                    .unwrap();
            (0..512).map(|seed| scene.trace(ray, &mut Random::for_pixel(seed, 0))).sum::<Vec3>() / 512.0
        };
        let thin = render(0.3);
        let thick = render(1.3);
        assert!(thin.z > 3.0 && thick.z > 3.0);
        // Thickness changes the colored channels while unabsorbed blue
        // stays stable within the Monte Carlo sampling tolerance.
        assert!((thin.z - thick.z).abs() < 0.06, "near {thin:?}, far {thick:?}");
        assert!(thick.y < thin.y * 0.5);
        assert!(thick.x > thick.y);
    }
}
