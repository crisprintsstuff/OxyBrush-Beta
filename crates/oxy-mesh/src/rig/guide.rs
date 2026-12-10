//! Fit an editable humanoid guide to an upright A-pose or T-pose.

use crate::{
    Aabb, Mesh,
    armature::{Armature, MIN_RADIUS},
    raycast::RaycastIndex,
};
use glam::{Vec2, Vec3};
use rayon::prelude::*;

const CELLS: usize = 112;
const NO_LIMBS: &str = "Couldn't find two separate arms and legs. Use a standing A-pose or T-pose.";
const NO_SURFACE: &str =
    "Couldn't place the guide inside this surface. Check that the body is closed and its limbs are visible.";

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

impl Span {
    fn middle(self) -> usize {
        usize::midpoint(self.start, self.end)
    }

    fn width(self) -> usize {
        self.end - self.start
    }

    fn contains(self, index: usize) -> bool {
        (self.start..self.end).contains(&index)
    }
}

struct Silhouette<'a> {
    mesh: &'a Mesh,
    rays: RaycastIndex,
    bounds: Aabb,
    size: Vec3,
    pad: f32,
    covered: Vec<bool>,
}

impl<'a> Silhouette<'a> {
    fn new(mesh: &'a Mesh) -> Result<Self, &'static str> {
        let rays = RaycastIndex::new(mesh);
        let bounds = rays.bounds();
        if bounds.is_empty() {
            return Err("Show the mesh’s faces before suggesting a guide.");
        }
        let size = bounds.extent();
        if !size.is_finite()
            || size.y <= MIN_RADIUS
            || !(0.37..=1.4).contains(&(size.x / size.y))
            || !(0.035..=0.65).contains(&(size.z / size.y))
        {
            return Err("Use an upright humanoid mesh facing along Z in an A-pose or T-pose.");
        }
        let pad = size.y * 0.02;
        let mut view = Self { mesh, rays, bounds, size, pad, covered: Vec::new() };
        view.covered = (0..CELLS * CELLS)
            .into_par_iter()
            .map(|index| {
                let point = view.xy(index % CELLS, index / CELLS);
                view.hit(point, true).is_some()
            })
            .collect();
        Ok(view)
    }

    fn xy(&self, x: usize, y: usize) -> Vec2 {
        let uv = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) / CELLS as f32;
        self.bounds.min.truncate() + uv * self.size.truncate()
    }

    fn hit(&self, point: Vec2, front: bool) -> Option<crate::RayHit> {
        let (z, direction) =
            if front { (self.bounds.max.z + self.pad, Vec3::NEG_Z) } else { (self.bounds.min.z - self.pad, Vec3::Z) };
        self.rays.first_view_hit(self.mesh, point.extend(z), direction, self.size.z + 2.0 * self.pad)
    }

    fn joint(&self, x: usize, y: usize) -> Option<(Vec3, f32)> {
        let point = self.xy(x, y);
        let mut hit = self.hit(point, true)?;
        let back = self.hit(point, false)?.point.z;
        let orientation = hit.normal.z.signum();
        let epsilon = self.size.y * 0.00005;
        let mut layers: u32 = 0;
        let mut entry = hit.point.z;
        let mut widest = (0.0, entry);
        // Projected fingers can cover one another. Fit within the widest
        // closed interval along the ray, rather than averaging across gaps.
        for _ in 0..16 {
            if hit.normal.z * orientation > 0.0 {
                if layers == 0 {
                    entry = hit.point.z;
                }
                layers += 1;
            } else if hit.normal.z * orientation < 0.0 && layers > 0 {
                layers -= 1;
                let width = entry - hit.point.z;
                if layers == 0 && width > widest.0 {
                    widest = (width, f32::midpoint(entry, hit.point.z));
                }
            }
            let origin = hit.point - Vec3::Z * epsilon;
            let Some(next) = self.rays.first_view_hit(self.mesh, origin, Vec3::NEG_Z, origin.z - back + epsilon) else {
                break;
            };
            hit = next;
        }
        if widest.0 <= self.size.y * 0.003 {
            return None;
        }
        let radius = (widest.0 * 0.2).min(self.size.y * 0.022).max(MIN_RADIUS);
        Some((point.extend(widest.1), radius))
    }

    fn row(&self, y: usize) -> Vec<Span> {
        spans(|x| self.covered[y * CELLS + x])
    }

    fn column(&self, x: usize) -> Vec<Span> {
        spans(|y| self.covered[y * CELLS + x])
    }

    fn torso(&self, y: usize, center: usize) -> Option<Span> {
        self.row(y).into_iter().find(|span| span.contains(center))
    }

    fn legs(&self, y: usize, center: usize) -> Option<[Span; 2]> {
        let row = self.row(y);
        if row.iter().any(|span| span.contains(center)) {
            return None;
        }
        let left = row.iter().rev().find(|s| s.end <= center && s.width() >= 3)?;
        let right = row.iter().find(|s| center < s.start && s.width() >= 3)?;
        let max_offset = (self.size.y * 0.22 / self.size.x) * CELLS as f32;
        [*left, *right]
            .iter()
            .all(|span| (span.middle().abs_diff(center) as f32) < max_offset)
            .then_some([*left, *right])
    }

    fn arm(&self, torso: Span, right: bool) -> Option<[(usize, usize); 4]> {
        let outer = if right { torso.end } else { torso.start };
        let step = (self.size.y * 0.024 / self.size.x * CELLS as f32).ceil() as usize;
        let after_shoulder = if right { outer.checked_add(step)? } else { outer.checked_sub(step)? };
        if after_shoulder >= CELLS {
            return None;
        }
        let shoulder_band = self
            .column(after_shoulder)
            .into_iter()
            .rev()
            .find(|span| (row(0.63)..row(0.88)).contains(&span.middle()) && span.width() >= 3)?;
        let shoulder_x = if right { outer.checked_add(step / 2)? } else { outer.checked_sub(step / 2)? };
        let shoulder_y = (shoulder_band.middle() + 1).min(row(0.86));

        let end = (0..CELLS).find_map(|i| {
            let x = if right { CELLS - 1 - i } else { i };
            let outward = if right { x.checked_sub(after_shoulder)? } else { after_shoulder.checked_sub(x)? };
            if outward as f32 * self.size.x / (CELLS as f32) < self.size.y * 0.075 {
                return None;
            }
            self.column(x)
                .into_iter()
                .find(|span| (row(0.29)..=row(0.87)).contains(&span.middle()) && span.width() >= 3)
                .map(|span| (x, span.middle()))
        })?;
        let seek = |fraction| {
            let x = lerp_cell(shoulder_x, end.0, fraction);
            let y = lerp_cell(shoulder_y, end.1, fraction);
            let span = self.column(x).into_iter().min_by_key(|span| span.middle().abs_diff(y))?;
            (span.middle().abs_diff(y) <= row(0.10)).then_some((x, span.middle()))
        };
        Some([(shoulder_x, shoulder_y), seek(0.44)?, seek(0.78)?, seek(0.90)?])
    }
}

fn spans(occupied: impl Fn(usize) -> bool) -> Vec<Span> {
    let mut ranges = Vec::new();
    let mut start = None;
    for index in 0..CELLS {
        if occupied(index) {
            start.get_or_insert(index);
        } else if let Some(start) = start.take() {
            ranges.push(Span { start, end: index });
        }
    }
    if let Some(start) = start {
        ranges.push(Span { start, end: CELLS });
    }
    ranges
}

fn row(height: f32) -> usize {
    (height * CELLS as f32) as usize
}

fn lerp_cell(a: usize, b: usize, weight: f32) -> usize {
    (a as f32 + (b as f32 - a as f32) * weight).round() as usize
}

/// Propose a coarse body rig from a closed, visible humanoid in scene axes.
/// The returned armature is editable and can be bound by the existing OxyPose workflow.
pub fn suggest_humanoid_guide(mesh: &Mesh) -> Result<Armature, &'static str> {
    let view = Silhouette::new(mesh)?;
    let torso = view.torso(row(0.69), CELLS / 2).ok_or(NO_LIMBS)?;
    let center = torso.middle();
    let crotch = (row(0.30)..=row(0.56)).rev().find(|&y| view.legs(y, center).is_some()).ok_or(NO_LIMBS)?;
    let hip_y = crotch + row(0.055);
    let chest_y = row(0.74);
    let neck_y = (row(0.80)..=row(0.91))
        .filter_map(|y| view.torso(y, center).map(|span| (y, span.width())))
        .min_by_key(|&(_, width)| width)
        .ok_or(NO_SURFACE)?
        .0;
    let leg_y = [crotch.saturating_sub(row(0.035)), usize::midpoint(hip_y, row(0.09)), row(0.095), row(0.035)];
    let legs = leg_y.map(|y| view.legs(y, center).ok_or(NO_LIMBS));
    let [hips, knees, ankles, feet] = legs;
    let [hips, knees, ankles, feet] = [hips?, knees?, ankles?, feet?];
    let [left_arm, right_arm] = [view.arm(torso, false).ok_or(NO_LIMBS)?, view.arm(torso, true).ok_or(NO_LIMBS)?];
    let (root, radius) = view.joint(center, hip_y).ok_or(NO_SURFACE)?;
    let mut guide = Armature::new(root, radius, None);
    let add = |armature: &mut Armature, parent, (x, y)| {
        let (point, radius) = view.joint(x, y).ok_or(NO_SURFACE)?;
        Ok::<_, &'static str>(armature.add_child(parent, point, radius))
    };
    let spine = add(&mut guide, 0, (center, usize::midpoint(hip_y, chest_y)))?;
    let chest = add(&mut guide, spine, (center, chest_y))?;
    let neck = add(&mut guide, chest, (center, neck_y))?;
    add(&mut guide, neck, (center, row(0.946)))?;

    for arm in [left_arm, right_arm] {
        let mut parent = chest;
        for point in arm {
            parent = add(&mut guide, parent, point)?;
        }
    }
    for side in 0..2 {
        let mut parent = 0;
        for (span, y) in [hips, knees, ankles, feet].iter().zip([hip_y - row(0.02), leg_y[1], leg_y[2], leg_y[3]]) {
            parent = add(&mut guide, parent, (span[side].middle(), y))?;
        }
    }
    Ok(guide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives;

    #[test]
    fn humanoid_guide_traces_a_t_pose_in_scene_coordinates() {
        let mut data = crate::MeshData::default();
        let mut part = |center: Vec3, size: Vec3| {
            let cube = primitives::cube(1, 1.0).to_data();
            let start = data.positions.len() as u32;
            data.positions.extend(cube.positions.into_iter().map(|p| p * size + center));
            data.triangles.extend(cube.triangles.into_iter().map(|tri| tri.map(|index| start + index)));
        };
        part(Vec3::new(0.0, 1.29, 0.12), Vec3::new(0.58, 0.76, 0.25));
        part(Vec3::new(0.0, 1.74, 0.12), Vec3::new(0.17, 0.27, 0.25));
        part(Vec3::new(0.0, 1.88, 0.12), Vec3::new(0.24, 0.24, 0.25));
        part(Vec3::new(0.0, 1.54, 0.12), Vec3::new(2.0, 0.14, 0.25));
        for x in [-0.22, 0.22] {
            part(Vec3::new(x, 0.56, 0.12), Vec3::new(0.22, 1.03, 0.25));
            part(Vec3::new(x, 0.08, 0.12), Vec3::new(0.24, 0.16, 0.25));
        }
        for point in &mut data.positions {
            *point += Vec3::new(3.0, -1.0, 4.0);
        }
        let guide = suggest_humanoid_guide(&Mesh::from_data(data)).unwrap();
        assert!(guide.is_valid());
        assert_eq!(guide.len(), 21);
        assert!(guide.spheres.iter().all(|joint| (joint.center.z - 4.12).abs() < 0.005));
        let wrists = [&guide.spheres[7], &guide.spheres[11]];
        assert!(wrists[0].center.x < 2.5 && wrists[1].center.x > 3.5);
        assert!(wrists.iter().all(|wrist| (wrist.center.y - 0.54).abs() < 0.08));
    }

    #[test]
    fn humanoid_guide_refuses_a_sphere() {
        let sphere = primitives::icosphere(3, 1.0);
        assert!(suggest_humanoid_guide(&sphere).is_err());
    }
}
