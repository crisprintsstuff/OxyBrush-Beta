//! CPU reference path tracer for RFC 0066. Operates on an immutable snapshot.
//! The transport and thin-lens models follow *Physically Based Rendering*, 4e,
//! "A Simple Path Tracer" and "Projective Camera Models".

use crate::Camera;
use glam::{Vec2, Vec3};
use oxy_mesh::Aabb;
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
struct Primitive {
    triangle: [u32; 3],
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

pub struct TraceScene {
    vertices: Vec<Vertex>,
    primitives: Vec<Primitive>,
    nodes: Vec<Node>,
}

#[derive(Clone, Copy)]
struct Ray {
    origin: Vec3,
    direction: Vec3,
}

#[derive(Clone, Copy)]
struct Hit {
    triangle: [u32; 3],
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
    pub fn build(mut vertices: Vec<Vertex>, triangles: Vec<[u32; 3]>, canceled: &AtomicBool) -> Option<Self> {
        let mut primitives = Vec::with_capacity(triangles.len());
        for (i, triangle) in triangles.into_iter().enumerate() {
            if i % 4096 == 0 && canceled.load(Ordering::Relaxed) {
                return None;
            }
            let [a, b, c] = triangle.map(|index| vertices[index as usize].position);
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
            vertex.paint = vertex
                .paint
                .clamp(Vec3::ZERO, Vec3::ONE)
                .map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
        }
        Some(Self { vertices, primitives, nodes })
    }

    fn hit(&self, ray: Ray) -> Option<Hit> {
        let mut best = None;
        if !self.nodes.is_empty() {
            self.hit_node(0, ray, ray.direction.recip(), &mut best);
        }
        best
    }

    fn hit_node(&self, index: usize, ray: Ray, inverse: Vec3, best: &mut Option<Hit>) {
        let node = &self.nodes[index];
        let limit = best.map_or(f32::INFINITY, |hit| hit.distance);
        if entry(node.bounds, ray, inverse) >= limit {
            return;
        }
        match node.kind {
            NodeKind::Leaf { first, count } => {
                for primitive in &self.primitives[first..first + count] {
                    let positions = primitive.triangle.map(|i| self.vertices[i as usize].position);
                    if let Some((distance, weights)) = intersect(ray, positions)
                        && best.is_none_or(|hit| distance < hit.distance)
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
                self.hit_node(near, ray, inverse, best);
                self.hit_node(far, ray, inverse, best);
            }
        }
    }

    fn trace(&self, mut ray: Ray, random: &mut Random) -> Vec3 {
        let mut throughput = Vec3::ONE;
        for _ in 0..4 {
            let Some(hit) = self.hit(ray) else {
                return throughput * studio_environment(ray.direction);
            };
            let [a, b, c] = hit.triangle.map(|i| self.vertices[i as usize]);
            let mut geometric = (b.position - a.position).cross(c.position - a.position).normalize_or_zero();
            if geometric.dot(ray.direction) > 0.0 {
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
            let (radial, angle) = random.disk();
            let (tangent, bitangent) = normal.any_orthonormal_pair();
            let direction = tangent * (radial * angle.cos())
                + bitangent * (radial * angle.sin())
                + normal * (1.0 - radial * radial).sqrt();
            if direction.dot(geometric) <= 0.0 {
                return Vec3::ZERO;
            }
            let reflectance = (a.paint * x + b.paint * y + c.paint * z).clamp(Vec3::ZERO, Vec3::ONE);
            // The cosine-weighted PDF cancels the Lambertian BRDF's cosine and 1/pi.
            throughput *= 0.72 * reflectance;
            let point = ray.origin + ray.direction * hit.distance;
            let epsilon = (point.abs().max_element() * 4.0 * f32::EPSILON).max(1e-6);
            ray = Ray { origin: point + geometric * epsilon, direction };
        }
        Vec3::ZERO
    }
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

fn studio_environment(direction: Vec3) -> Vec3 {
    let key = direction.dot(Vec3::new(-0.48, 0.75, 0.45)).max(0.0).powi(8);
    let fill = direction.dot(Vec3::new(0.83, 0.44, -0.34)).max(0.0).powi(4);
    Vec3::splat(0.10 + 0.20 * direction.y.max(0.0)) + Vec3::splat(2.8 * key + 0.65 * fill)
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
    mut progress: impl FnMut(u32),
) -> Option<Vec<u8>> {
    const ROWS_PER_BATCH: usize = 8;
    if !image_size_supported(size) || samples == 0 || canceled.load(Ordering::Relaxed) {
        return None;
    }
    let camera = RayCamera::from(camera);
    let [width, height] = size;
    let stride = width as usize * 3;
    let mut rgb = vec![0; stride * height as usize];
    let gain = exposure.exp2() / samples as f32;
    for (batch, rows) in rgb.chunks_mut(stride * ROWS_PER_BATCH).enumerate() {
        rows.par_chunks_exact_mut(stride).enumerate().for_each(|(row, pixels)| {
            let y = (batch * ROWS_PER_BATCH + row) as u32;
            for (x, pixel) in pixels.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                if canceled.load(Ordering::Relaxed) {
                    return;
                }
                let mut sum = Vec3::ZERO;
                for index in 0..samples {
                    sum += pixel_sample(scene, &camera, size, x as u32, y, index);
                }
                *pixel = encode_pixel(sum, gain);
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
        let scene = TraceScene::build(vertices, triangles, &canceled).unwrap();
        let hit = scene.hit(Ray { origin: Vec3::new(0.0, 0.4, 1.0), direction: -Vec3::Z }).unwrap();
        assert_eq!(hit.distance, 1.0);
        assert!(hit.weights.abs_diff_eq(Vec3::new(0.6, 0.0, 0.4), 1e-6));
        assert!(scene.hit(Ray { origin: Vec3::new(-0.01, 0.4, 1.0), direction: -Vec3::Z }).is_none());
    }

    #[test]
    fn full_image_matches_preview_samples_and_discards_partial_rows() {
        let vertices = [Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::Y].map(|position| Vertex {
            position,
            normal: Vec3::Z,
            paint: Vec3::new(0.4, 0.8, 1.0),
        });
        let canceled = AtomicBool::new(false);
        let scene = TraceScene::build(vertices.to_vec(), vec![[0, 1, 2]], &canceled).unwrap();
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
        let scene = TraceScene::build(vertices.to_vec(), vec![[0, 1, 2]], &canceled).unwrap();
        let color = scene.trace(Ray { origin: Vec3::Z, direction: -Vec3::Z }, &mut Random::for_pixel(1, 0));
        assert!(color.x > 0.0 && color.z == 0.0);
        assert!((color.y / color.x - 0.050_876).abs() < 1e-6);
        assert_eq!(resolve(&[color], 1, 1.0), resolve(&[2.0 * color], 1, 0.0));
        assert_eq!(resolve(&[color], 1, 0.0), resolve(&[2.0 * color], 2, 0.0));
    }
}
