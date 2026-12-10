//! Centerlines of the groomable ribbons, captured when a comb drag reaches fur.

use super::Editor;
use glam::{Vec2, Vec3};
use oxy_mesh::fur::{Coat, Influence};
use oxy_mesh::{Aabb, Mesh};
use std::ops::Range;

pub(super) struct AirComb {
    paths: Vec<Path>,
    points: Vec<Vec3>,
    pub(super) layer: Option<Layer>,
    pub(super) headings: Vec<Vec3>,
}

struct Path {
    points: Range<usize>,
    bounds: Aabb,
    influence: Influence,
}

#[derive(Clone, Copy)]
pub(super) struct Layer {
    pub(super) anchor: Vec3,
    pub(super) last: Vec3,
}

impl Layer {
    pub(super) fn point_at(&self, ed: &Editor, pixel: Vec2) -> Option<Vec3> {
        let (origin, direction) = ed.camera.ray(ed.canvas_local(pixel), ed.canvas_size());
        let forward = ed.camera.forward();
        let distance = (self.anchor - origin).dot(forward) / direction.dot(forward);
        (distance.is_finite() && distance >= 0.0).then(|| origin + direction * distance)
    }
}

impl AirComb {
    pub(super) fn new(coat: &Coat, mesh: &Mesh) -> Self {
        let mut paths = Vec::with_capacity(coat.roots.len());
        let mut points = Vec::with_capacity(coat.roots.len() * 4);
        let groom = coat.groom.as_ref().expect("Comb requires bound guides");
        let styles = coat.style_profiles(mesh);
        for strand in coat.strands(mesh) {
            let Some(root) = strand.groom_root else { continue };
            let style = strand.lock.and_then(|i| styles.get(i)?.as_ref());
            let (transform, profile) = strand.shape(style);
            let start = points.len();
            points.extend(profile.samples().map(|(_, p)| transform.transform_point3(p)));
            let bounds = Aabb::from_points(points[start..].iter().copied());
            paths.push(Path { points: start..points.len(), bounds, influence: groom.influences[root] });
        }
        Self { paths, points, layer: None, headings: vec![Vec3::ZERO; groom.guide_roots.len()] }
    }

    pub(super) fn pick(&self, ed: &Editor, pixel: Vec2) -> Option<Layer> {
        let local = ed.canvas_local(pixel);
        let size = ed.canvas_size();
        let vp = ed.camera.view_projection(size.x / size.y);
        let forward = ed.camera.forward();
        let eye = ed.camera.eye();
        let ppp = ed.pixels_per_point;
        let project = |point: Vec3| {
            let clip = vp * point.extend(1.0);
            (clip.w > 0.0 && clip.z >= 0.0 && clip.z <= clip.w).then(|| {
                let ndc = clip.truncate() / clip.w;
                (Vec2::new(ndc.x + 1.0, 1.0 - ndc.y) * size * 0.5, clip.w)
            })
        };
        let mut best: Option<(f32, f32, Vec3)> = None;
        for path in &self.paths {
            let points = &self.points[path.points.clone()];
            let mut from = project(points[0]);
            for pair in points.windows(2) {
                let to = project(pair[1]);
                let previous = std::mem::replace(&mut from, to);
                let (Some((a, wa)), Some((b, wb))) = (previous, to) else { continue };
                let axis = b - a;
                let t = ((local - a).dot(axis) / axis.length_squared().max(1e-8)).clamp(0.0, 1.0);
                let distance = local.distance_squared(a + axis * t);
                if best.is_some_and(|(d, _, _)| distance > d) {
                    continue;
                }
                // Interpolate in world space at the depth of the projected hit.
                let anchor = pair[0].lerp(pair[1], t * wa / (wb * (1.0 - t) + wa * t));
                let depth = (anchor - eye).dot(forward);
                let reach = if ed.radius_on_model {
                    ed.brush_radius_world / ed.camera.world_per_pixel(anchor, size.y)
                } else {
                    ed.brush_radius_pt * ppp
                };
                if depth > 0.0
                    && distance < reach.max(2.0 * ppp).powi(2)
                    && best.is_none_or(|(d, z, _)| (distance, depth) < (d, z))
                {
                    best = Some((distance, depth, anchor));
                }
            }
        }
        let (_, _, anchor) = best?;
        let mut layer = Layer { anchor, last: anchor };
        layer.last = layer.point_at(ed, pixel)?;
        Some(layer)
    }

    pub(super) fn sweep(&mut self, from: Vec3, to: Vec3, radius: f32, strength: f32) {
        let motion = to - from;
        let length = motion.length();
        if length < 1e-6 || !radius.is_finite() || radius <= 0.0 || strength <= 0.0 {
            return;
        }
        let heading = motion / length;
        let amount = (length / radius * 4.0).min(1.0) * strength.clamp(0.0, 1.0);
        let min = from.min(to) - Vec3::splat(radius);
        let max = from.max(to) + Vec3::splat(radius);
        let limit = radius * radius;
        for path in &self.paths {
            if path.bounds.min.cmpgt(max).any() || path.bounds.max.cmplt(min).any() {
                continue;
            }
            let distance_sq = self.points[path.points.clone()]
                .windows(2)
                .map(|p| segment_distance_sq(from, to, p[0], p[1]))
                .fold(limit, f32::min);
            if distance_sq >= limit {
                continue;
            }
            let u = distance_sq.sqrt() / radius;
            let weight = (1.0 - u).powi(2) * (1.0 + 2.0 * u) * amount;
            for (guide, influence) in path.influence.guides.into_iter().zip(path.influence.weights) {
                let weight = weight * influence;
                let old = &mut self.headings[guide as usize];
                if weight * weight > old.length_squared() {
                    *old = heading * weight;
                }
            }
        }
    }
}

fn segment_distance_sq(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> f32 {
    let (u, v, delta) = (b - a, d - c, a - c);
    let (uu, uv, vv) = (u.length_squared(), u.dot(v), v.length_squared());
    let denom = uu * vv - uv * uv;
    if denom > uu * vv * 1e-6 {
        let (uw, vw) = (u.dot(delta), v.dot(delta));
        let s = (uv * vw - vv * uw) / denom;
        let t = (uu * vw - uv * uw) / denom;
        if (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t) {
            return (delta + s * u - t * v).length_squared();
        }
    }
    // Parallel segments or a closest point outside one of their interiors.
    let point_to_segment = |point: Vec3, start: Vec3, axis: Vec3, len_sq: f32| {
        let offset = point - start;
        let along = (offset.dot(axis) / len_sq.max(f32::MIN_POSITIVE)).clamp(0.0, 1.0);
        (offset - axis * along).length_squared()
    };
    point_to_segment(a, c, v, vv)
        .min(point_to_segment(b, c, v, vv))
        .min(point_to_segment(c, a, u, uu))
        .min(point_to_segment(d, a, u, uu))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comb_sweeps_cross_strands_between_samples_and_respect_depth() {
        let cross =
            |depth| segment_distance_sq(-Vec3::X, Vec3::X, -Vec3::Y + depth * Vec3::Z, Vec3::Y + depth * Vec3::Z);
        assert_eq!(cross(0.0), 0.0);
        assert_eq!(cross(0.5), 0.25);
        assert_eq!(segment_distance_sq(-Vec3::X, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y), 1.0);
    }
}
