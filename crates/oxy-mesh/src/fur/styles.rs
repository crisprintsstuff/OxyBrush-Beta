//! Non-destructive winding profiles for fur locks. The viewport and print
//! bake use the same samples and per-strand transforms.

use super::{Coat, Frame, Lock, MAX_LOCKS, Strand};
use crate::Mesh;
use glam::{Mat3, Mat4, Vec2, Vec3};
use std::{f32::consts::TAU, sync::Arc};

pub const TWIST_TURNS: std::ops::RangeInclusive<f32> = 0.25..=3.0;
pub const BRAID_SPACING: std::ops::RangeInclusive<f32> = 0.10..=0.45;
const MAX_BRAID_SPAN: f32 = 2.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LockStyle {
    Twist { anchor: u32, turns: f32 },
    Braid { anchors: [u32; 3], spacing: f32, tightness: f32 },
}

impl LockStyle {
    pub fn anchors(&self) -> &[u32] {
        match self {
            Self::Twist { anchor, .. } => std::slice::from_ref(anchor),
            Self::Braid { anchors, .. } => anchors,
        }
    }
}

pub fn valid_styles(styles: &[LockStyle], locks: &[Lock]) -> bool {
    if styles.len() > MAX_LOCKS || locks.len() > MAX_LOCKS {
        return false;
    }
    let mut used = [false; MAX_LOCKS];
    styles.iter().all(|style| {
        let settings_valid = match *style {
            LockStyle::Twist { turns, .. } => TWIST_TURNS.contains(&turns.abs()),
            LockStyle::Braid { spacing, tightness, .. } => {
                BRAID_SPACING.contains(&spacing) && (0.0..=1.0).contains(&tightness)
            }
        };
        settings_valid
            && style.anchors().iter().all(|anchor| {
                locks
                    .iter()
                    .position(|lock| lock.anchor == *anchor)
                    .is_some_and(|index| !std::mem::replace(&mut used[index], true))
            })
    })
}

/// Points in the shared frame, in units of the coat's nominal length.
/// Every member keeps its own root and its own trim factor.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleProfile {
    pub points: Vec<Vec3>,
    pub width: f32,
    basis: Mat3,
    length: f32,
}

impl StyleProfile {
    pub fn at_root(&self, root: Vec3, trim: f32) -> Mat4 {
        let length = self.length * trim;
        Mat4::from_cols(
            (self.basis.x_axis * length).extend(0.0),
            (self.basis.y_axis * length).extend(0.0),
            (self.basis.z_axis * length).extend(0.0),
            root.extend(1.0),
        )
    }

    pub fn transform(&self, strand: &Strand<'_>) -> Mat4 {
        self.at_root(strand.transform.w_axis.truncate(), strand.trim)
    }
}

impl Coat {
    pub(super) fn styled_locks(&self) -> [bool; MAX_LOCKS] {
        let mut styled = [false; MAX_LOCKS];
        for style in &*self.styles {
            for anchor in style.anchors() {
                if let Some(index) = self.anchor_index(*anchor) {
                    styled[index] = true;
                }
            }
        }
        styled
    }

    pub fn style_at(&self, anchor: u32) -> Option<LockStyle> {
        self.styles.iter().copied().find(|style| style.anchors().contains(&anchor))
    }

    /// Replace the effect this anchor participates in, leaving other
    /// effects and the underlying editable guides in place.
    pub fn set_lock_style(&mut self, anchor: u32, style: LockStyle) -> bool {
        if !style.anchors().contains(&anchor) || self.style_at(anchor) == Some(style) {
            return false;
        }
        let mut styles = (*self.styles).clone();
        styles.retain(|style| !style.anchors().contains(&anchor));
        styles.push(style);
        if !valid_styles(&styles, &self.locks) {
            return false;
        }
        self.styles = Arc::new(styles);
        true
    }

    pub fn remove_lock_style(&mut self, anchor: u32) -> bool {
        if self.style_at(anchor).is_none() {
            return false;
        }
        Arc::make_mut(&mut self.styles).retain(|style| !style.anchors().contains(&anchor));
        true
    }

    pub fn can_braid(&self, mesh: &Mesh, anchors: [u32; 3]) -> bool {
        let [a, b, c] = anchors;
        a != b && a != c && b != c && self.braid_frames(mesh, anchors).is_some()
    }

    fn anchor_index(&self, anchor: u32) -> Option<usize> {
        self.locks.iter().position(|lock| lock.anchor == anchor)
    }

    fn braid_frames(&self, mesh: &Mesh, anchors: [u32; 3]) -> Option<([usize; 3], [Mat4; 3])> {
        let [a, b, c] = anchors.map(|anchor| self.anchor_index(anchor));
        let indices = [a?, b?, c?];
        let [a, b, c] = indices.map(|index| self.lock_frame(mesh, index));
        let frames = [a?, b?, c?];
        let [a, b, c] = frames.map(|frame| frame.w_axis.truncate());
        let reach = self.settings.length * MAX_BRAID_SPAN;
        (a.distance(b).max(a.distance(c)).max(b.distance(c)) <= reach).then_some((indices, frames))
    }

    pub fn style_profiles(&self, mesh: &Mesh) -> Vec<Option<StyleProfile>> {
        if self.styles.is_empty() {
            return Vec::new();
        }
        let mut profiles = vec![None; self.locks.len()];
        for &style in &*self.styles {
            match style {
                LockStyle::Twist { anchor, turns } => {
                    let Some(index) = self.anchor_index(anchor) else { continue };
                    let Some(frame) = self.lock_frame(mesh, index) else { continue };
                    let guide = self.lock_profile(index).expect("anchor resolved above");
                    let segments = (turns.abs() * 16.0).ceil().max(16.0) as u32;
                    let points = sample(segments, |t| {
                        let (center, normal) = guide_axes(guide, t);
                        let (sin, cos) = (t * TAU * turns).sin_cos();
                        let radius = 0.12 * smooth_entry(t, 0.20);
                        center + radius * (Vec3::X * sin + normal * cos)
                    });
                    profiles[index] = self.style_profile(frame, points);
                }
                LockStyle::Braid { anchors, spacing, tightness } => {
                    let Some((indices, frames)) = self.braid_frames(mesh, anchors) else { continue };
                    let guide = self.lock_profile(indices[0]).expect("lead lock resolved above");
                    let [a, b, c] = frames.map(|frame| frame.w_axis.truncate());
                    let centroid = (a + b + c) / 3.0;
                    let world_to_guide = axes(frames[0]).transpose() / self.settings.length;
                    let segments = (6.0 / spacing).ceil().clamp(24.0, 48.0) as u32;
                    let radius = 0.16 - 0.085 * tightness;
                    for (strand, (index, base)) in indices.into_iter().zip([a, b, c]).enumerate() {
                        let offset = world_to_guide * (base - centroid);
                        let points = sample(segments, |t| {
                            let (center, normal) = guide_axes(guide, t);
                            let phase = TAU * ((t - 0.20) / (6.0 * spacing) + strand as f32 / 3.0);
                            // A figure eight alternates the depth at successive
                            // crossings of the projected lateral paths.
                            let crossing = radius * (Vec3::X * phase.sin() + normal * (0.60 * (2.0 * phase).sin()));
                            center + offset.lerp(crossing, smooth_entry(t, 0.20)) - offset
                        });
                        profiles[index] = self.style_profile(frames[0], points);
                    }
                }
            }
        }
        profiles
    }

    fn style_profile(&self, frame: Mat4, points: Vec<Vec3>) -> Option<StyleProfile> {
        let length = self.settings.length;
        let width = self.settings.width / length;
        let basis = axes(frame);
        (width.is_finite() && basis.is_finite() && points.iter().all(|p| p.is_finite())).then_some(StyleProfile {
            points,
            width,
            basis,
            length,
        })
    }

    pub(super) fn rebind_styles(&self, mapped: &[Option<(u32, Frame)>]) -> Arc<Vec<LockStyle>> {
        if self.styles.is_empty() {
            return Arc::clone(&self.styles);
        }
        let anchor = |anchor| {
            let lock = &self.locks[self.anchor_index(anchor)?];
            super::locks::mapped_anchor(lock, mapped).map(|(anchor, _)| anchor)
        };
        self.styles
            .iter()
            .filter_map(|style| {
                Some(match *style {
                    LockStyle::Twist { anchor: prior, turns } => LockStyle::Twist { anchor: anchor(prior)?, turns },
                    LockStyle::Braid { anchors: [a, b, c], spacing, tightness } => {
                        LockStyle::Braid { anchors: [anchor(a)?, anchor(b)?, anchor(c)?], spacing, tightness }
                    }
                })
            })
            .collect::<Vec<_>>()
            .into()
    }
}

fn axes(frame: Mat4) -> Mat3 {
    Mat3::from_cols(
        frame.x_axis.truncate().normalize_or_zero(),
        frame.y_axis.truncate().normalize_or_zero(),
        frame.z_axis.truncate().normalize_or_zero(),
    )
}

fn guide_axes(guide: &[Vec2], t: f32) -> (Vec3, Vec3) {
    let before = (t - 0.025).max(0.0);
    let after = (t + 0.025).min(1.0);
    let dz = guide_bend(guide, after) - guide_bend(guide, before);
    (Vec3::new(0.0, t, guide_bend(guide, t)), Vec3::new(0.0, -dz, after - before).normalize())
}

fn guide_bend(guide: &[Vec2], t: f32) -> f32 {
    let segment = guide.partition_point(|p| p.x < t).clamp(1, guide.len() - 1);
    let [a, b] = [guide[segment - 1], guide[segment]];
    let delta = b - a;
    a.y + delta.y * ((t - a.x) / delta.x)
}

fn sample(segments: u32, shape: impl Fn(f32) -> Vec3) -> Vec<Vec3> {
    std::iter::once(Vec3::ZERO).chain((1..=segments).map(|step| shape(step as f32 / segments as f32))).collect()
}

fn smooth_entry(t: f32, entry: f32) -> f32 {
    let x = (t / entry).min(1.0);
    x * x * (3.0 - 2.0 * x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RayHit, fur::Settings, primitives};

    fn three_locks() -> (Mesh, Coat, [u32; 3]) {
        let host = primitives::plane(12, 2.0);
        let settings = Settings { length: 0.45, ..Settings::for_span(2.0) };
        let mut coat = Coat::generate(&host.to_data(), settings);
        let anchors = [-0.22, 0.0, 0.22].map(|x| {
            let hit = RayHit { t: 1.0, point: Vec3::X * x, triangle: 0, normal: Vec3::Y };
            let index = coat.add_lock(&host, hit, 0.10).unwrap();
            coat.locks[index].anchor
        });
        (host, coat, anchors)
    }

    #[test]
    fn twist_directions_mirror_the_winding_with_the_same_roots_and_guides() {
        let (host, mut coat, [anchor, _, _]) = three_locks();
        let before = coat.locks.clone();
        assert!(coat.set_lock_style(anchor, LockStyle::Twist { anchor, turns: 2.0 }));
        let right = coat.style_profiles(&host).remove(0).unwrap();
        assert_eq!(right.points[0], Vec3::ZERO);
        assert!(right.points.iter().any(|p| p.x > 0.08));
        assert!(right.points.iter().any(|p| p.x < -0.08));
        assert!(coat.set_lock_style(anchor, LockStyle::Twist { anchor, turns: -2.0 }));
        let left = coat.style_profiles(&host).remove(0).unwrap();
        assert!(left.points.iter().zip(&right.points).all(|(a, b)| a.distance(*b * Vec3::new(-1.0, 1.0, 1.0)) < 1e-6));
        let member = coat.strands(&host).find(|strand| strand.lock == Some(0)).unwrap();
        let (transform, path) = member.shape(Some(&left));
        assert_eq!(transform.transform_point3(path.samples().next().unwrap().1), member.transform.w_axis.truncate());
        assert_eq!(coat.locks, before);
        assert!(coat.remove_lock_style(anchor));
        assert!(coat.style_profiles(&host).is_empty());
    }

    #[test]
    fn braid_alternates_depth_and_rebinds_all_three_locks() {
        let (host, mut coat, anchors) = three_locks();
        assert!(coat.can_braid(&host, anchors));
        let style = LockStyle::Braid { anchors, spacing: 0.13, tightness: 0.5 };
        assert!(coat.set_lock_style(anchors[0], style));
        assert!(
            !coat.set_lock_style(
                anchors[2],
                LockStyle::Braid { anchors: [anchors[2]; 3], spacing: 0.13, tightness: 0.5 }
            )
        );
        let profiles = coat.style_profiles(&host);
        let a = profiles[0].as_ref().unwrap();
        let basis = a.basis.transpose();
        let roots = [0, 1, 2].map(|index| coat.lock_frame(&host, index).unwrap().w_axis.truncate());
        let mut crossings = Vec::new();
        for index in [1, 2] {
            let other = profiles[index].as_ref().unwrap();
            let offset = basis * (roots[0] - roots[index]) / coat.settings.length;
            let relative: Vec<_> = a.points.iter().zip(&other.points).map(|(a, b)| offset + *a - *b).collect();
            for (step, pair) in relative.windows(2).enumerate().skip(relative.len() / 4) {
                if pair[0].x.signum() != pair[1].x.signum() {
                    let t = pair[0].x / (pair[0].x - pair[1].x);
                    crossings.push((step as f32 + t, pair[0].lerp(pair[1], t).z));
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(crossings.len() >= 3, "{crossings:?}");
        assert!(crossings.iter().all(|(_, depth)| depth.abs() > 0.02), "{crossings:?}");
        assert!(crossings.windows(2).all(|pair| pair[0].1.signum() != pair[1].1.signum()), "{crossings:?}");
        assert!(profiles.into_iter().flatten().all(|profile| profile.points[0] == Vec3::ZERO));
        coat.remember_surface(&host);
        let target = primitives::plane(16, 2.0);
        let restored = coat.rebind(&target).unwrap();
        assert!(valid_styles(&restored.styles, &restored.locks));
        assert_eq!(restored.style_profiles(&target).into_iter().flatten().count(), 3);
        assert_eq!(restored.styles.len(), 1);
        assert!(coat.remove_lock_style(anchors[1]));
        assert!(coat.styles.is_empty());
    }
}
