//! Strand centerlines captured when a grooming stroke reaches fur off the sculpt.

use super::Editor;
use glam::{Vec2, Vec3};
use oxy_mesh::fur::{Coat, Influence};
use oxy_mesh::{Aabb, Mesh};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) enum Target {
    Guides,
    Lengths,
}

pub(super) struct StrandPaths {
    paths: Vec<Path>,
    points: Vec<Vec3>,
    target_count: usize,
    pub(super) layer: Option<Layer>,
}

struct Path {
    points: Range<usize>,
    bounds: Aabb,
    target: StrandTarget,
}

enum StrandTarget {
    Root(usize),
    Guides(Influence),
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

impl StrandPaths {
    pub(super) fn new(coat: &Coat, mesh: &Mesh, target: Target) -> Self {
        let mut paths = Vec::with_capacity(coat.roots.len());
        let mut points = Vec::with_capacity(coat.roots.len() * 4);
        let groom = coat.groom.as_ref();
        let target_count = match target {
            Target::Guides => groom.map_or(0, |groom| groom.guide_roots.len()),
            Target::Lengths => coat.roots.len(),
        };
        let styles = coat.style_profiles(mesh);
        for strand in coat.strands(mesh) {
            let target = match target {
                Target::Guides => {
                    let Some((groom, root)) = groom.zip(strand.groom_root) else { continue };
                    StrandTarget::Guides(groom.influences[root])
                }
                Target::Lengths => StrandTarget::Root(strand.root),
            };
            let style = strand.lock.and_then(|i| styles.get(i)?.as_ref());
            let (transform, profile) = strand.shape(style);
            let start = points.len();
            points.extend(profile.samples().map(|(_, p)| transform.transform_point3(p)));
            let bounds = Aabb::from_points(points[start..].iter().copied());
            paths.push(Path { points: start..points.len(), bounds, target });
        }
        Self { paths, points, layer: None, target_count }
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

    pub(super) fn weights(&self, from: Vec3, to: Vec3, radius: f32) -> Vec<f32> {
        let mut weights = vec![0.0_f32; self.target_count];
        if !radius.is_finite() || radius <= 0.0 {
            return weights;
        }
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
            let weight = (1.0 - u).powi(2) * (1.0 + 2.0 * u);
            match path.target {
                StrandTarget::Root(root) => weights[root] = weights[root].max(weight),
                StrandTarget::Guides(influence) => {
                    for (guide, influence) in influence.guides.into_iter().zip(influence.weights) {
                        let previous = &mut weights[guide as usize];
                        *previous = previous.max(weight * influence);
                    }
                }
            }
        }
        weights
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
    fn sweeps_cross_strands_between_samples_and_respect_depth() {
        let cross =
            |depth| segment_distance_sq(-Vec3::X, Vec3::X, -Vec3::Y + depth * Vec3::Z, Vec3::Y + depth * Vec3::Z);
        assert_eq!(cross(0.0), 0.0);
        assert_eq!(cross(0.5), 0.25);
        assert_eq!(segment_distance_sq(-Vec3::X, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y), 1.0);
    }
}
