//! Transform gizmo: move, rotate and scale a whole piece or, with a mask,
//! only its unmasked part.
//!
//! Every vertex moves by `weight = 1 − mask`, so a blurred mask edge gives
//! a soft falloff: mask the body, leave an arm unmasked, and the arm bends
//! at the shoulder instead of tearing away. The pivot sits on the mask
//! edge when there is one (that is where a joint is), otherwise at the
//! centre of what moves.

use glam::{Mat3, Quat, Vec2, Vec3};
use oxy_mesh::{Aabb, Mesh};
use rayon::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GizmoMode {
    /// Move, rotate and scale handles together: arrows move, rings turn,
    /// cubes scale (T).
    Combined,
    Move,
    Rotate,
    Scale,
}

impl GizmoMode {
    pub const ALL: [GizmoMode; 4] = [GizmoMode::Combined, GizmoMode::Move, GizmoMode::Rotate, GizmoMode::Scale];

    pub fn label(self) -> &'static str {
        match self {
            GizmoMode::Combined => "All",
            GizmoMode::Move => "Move",
            GizmoMode::Rotate => "Rotate",
            GizmoMode::Scale => "Scale",
        }
    }
}

/// A handle of the gizmo: one of its axes, the square for the plane at
/// right angles to an axis (Move and Scale), or the centre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    Axis(usize),
    /// The plane spanned by the two axes other than this one.
    Plane(usize),
    Center,
    /// The combined gizmo's own handles: a ring turns around its axis, the
    /// outer ring around the view, a cube scales along its axis and the
    /// circle round the centre scales evenly. Single-mode gizmos use Axis
    /// and Center for those (see [`operation`]).
    Ring(usize),
    ViewRing,
    ScaleAxis(usize),
    ScaleAll,
}

/// What dragging `handle` does in `mode`, as a single mode's handle: the
/// combined gizmo's rings rotate, its cubes and centre circle scale, and
/// the rest moves.
pub fn operation(mode: GizmoMode, handle: Handle) -> (GizmoMode, Handle) {
    match handle {
        Handle::Ring(a) => (GizmoMode::Rotate, Handle::Axis(a)),
        Handle::ViewRing => (GizmoMode::Rotate, Handle::Center),
        Handle::ScaleAxis(a) => (GizmoMode::Scale, Handle::Axis(a)),
        Handle::ScaleAll => (GizmoMode::Scale, Handle::Center),
        h if mode == GizmoMode::Combined => (GizmoMode::Move, h),
        h => (mode, h),
    }
}

/// The two axes spanning the plane of `Handle::Plane(a)`.
pub fn plane_axes(a: usize) -> (usize, usize) {
    ((a + 1) % 3, (a + 2) % 3)
}

/// Where a plane handle sits, as a fraction of the axis handle length
/// along each of its two axes.
pub const PLANE_AT: f32 = 0.38;

#[cfg_attr(not(test), allow(dead_code))]
pub const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
/// Axis handle length on screen, in logical points.
pub const HANDLE_PT: f32 = 80.0;
/// How close (logical points) the pointer must be to grab a handle.
pub const PICK_PT: f32 = 14.0;
/// The combined gizmo: where the scale cubes sit along each axis and the
/// rings' radius (fractions of the axis length), and the radius of the
/// even-scale circle round the centre (logical points).
pub const CUBE_AT: f32 = 0.62;
pub const COMBINED_RING_AT: f32 = 0.82;
pub const SCALE_RING_PT: f32 = 21.0;

/// Where the gizmo is drawn: canvas-local physical pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub pivot: Vec3,
    pub center: Vec2,
    /// End of each axis handle (None when it points straight at the viewer
    /// and would be too short to use).
    pub axes: [Option<Vec2>; 3],
    /// Centre of each plane handle (None in Rotate mode, or when the plane
    /// is seen edge-on).
    pub planes: [Option<Vec2>; 3],
    /// World direction vector for each of the 3 axes.
    pub axis_dirs: [Vec3; 3],
    /// World length of an axis handle.
    pub length: f32,
    /// Rotate mode: the three axis rings and the outer view ring.
    pub rings: Option<Rings>,
    /// The combined gizmo: each axis's scale cube, and the radius of the
    /// even-scale circle round the centre (physical px). None otherwise.
    pub cubes: [Option<Vec2>; 3],
    pub scale_ring: Option<f32>,
}

/// Samples around each axis ring, from angle 0 in steps of `2π / RING_SAMPLES`.
pub const RING_SAMPLES: usize = 72;

/// The rotate gizmo's rings, on screen (canvas-local physical px).
#[derive(Debug, Clone, PartialEq)]
pub struct Rings {
    /// For each axis: the ring's points, and whether each faces the viewer.
    pub points: [Vec<(Vec2, bool)>; 3],
    /// For each axis and sample: how far the ring moves on screen per
    /// radian of turn there (px per radian), in the direction of turning.
    pub tangents: [Vec<Vec2>; 3],
    /// Radius of the outer ring (turn around the view direction).
    pub view_radius: f32,
}

/// Distance from `p` to segment `a`–`b`.
pub(crate) fn segment_distance(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t).distance(p)
}

impl Rings {
    /// The screen tangent (px per radian) of ring `axis` at the sample nearest `p`.
    pub fn tangent_at(&self, axis: usize, p: Vec2) -> Option<Vec2> {
        let pts = &self.points[axis];
        let k = (0..pts.len()).min_by(|&i, &j| pts[i].0.distance(p).total_cmp(&pts[j].0.distance(p)))?;
        Some(self.tangents[axis][k])
    }
}

impl Layout {
    /// The combined gizmo's handle under `p`: the point handles (arrow
    /// tips, cubes, plane squares) first, then the centre dot and the even
    /// scale circle round it, then the rings.
    fn pick_combined(&self, p: Vec2, pick_px: f32, scale_radius: f32) -> Option<Handle> {
        let mut best: Option<(f32, Handle)> = None;
        let consider = |best: &mut Option<(f32, Handle)>, d: f32, h: Handle| {
            if d < pick_px && best.is_none_or(|(bd, _)| d < bd) {
                *best = Some((d, h));
            }
        };
        for a in 0..3 {
            if let Some(e) = self.axes[a] {
                consider(&mut best, e.distance(p), Handle::Axis(a));
            }
            if let Some(c) = self.cubes[a] {
                consider(&mut best, c.distance(p), Handle::ScaleAxis(a));
            }
            if let Some(q) = self.planes[a] {
                consider(&mut best, q.distance(p), Handle::Plane(a));
            }
        }
        if best.is_some() {
            return best.map(|(_, h)| h);
        }
        // The centre dot moves; the circle just outside it scales evenly.
        let dc = self.center.distance(p);
        let dot = (scale_radius * 0.55).min(pick_px);
        if dc < dot {
            return Some(Handle::Center);
        }
        if (dc - scale_radius).abs() < (scale_radius - dot).min(pick_px * 0.6) {
            return Some(Handle::ScaleAll);
        }
        let r = self.rings.as_ref()?;
        for (a, pts) in r.points.iter().enumerate() {
            for i in 0..pts.len() {
                let (p0, f0) = pts[i];
                let (p1, f1) = pts[(i + 1) % pts.len()];
                if f0 && f1 {
                    consider(&mut best, segment_distance(p, p0, p1), Handle::Ring(a));
                }
            }
        }
        consider(&mut best, (dc - r.view_radius).abs(), Handle::ViewRing);
        best.map(|(_, h)| h)
    }

    /// The handle under `p` (canvas-local physical px), if any.
    pub fn pick(&self, p: Vec2, pick_px: f32) -> Option<Handle> {
        if let Some(radius) = self.scale_ring {
            return self.pick_combined(p, pick_px, radius);
        }
        let mut best: Option<(f32, Handle)> = None;
        if let Some(r) = &self.rings {
            // Rotate: the near half of each axis ring, then the outer ring.
            for (a, pts) in r.points.iter().enumerate() {
                for i in 0..pts.len() {
                    let (p0, f0) = pts[i];
                    let (p1, f1) = pts[(i + 1) % pts.len()];
                    if !(f0 && f1) {
                        continue;
                    }
                    let d = segment_distance(p, p0, p1);
                    if d < pick_px && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, Handle::Axis(a)));
                    }
                }
            }
            let dv = (self.center.distance(p) - r.view_radius).abs();
            if dv < pick_px && best.is_none_or(|(bd, _)| dv < bd) {
                best = Some((dv, Handle::Center));
            }
            return best.map(|(_, h)| h);
        }
        for (i, end) in self.axes.iter().enumerate() {
            if let Some(e) = end {
                let d = e.distance(p);
                if d < pick_px && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, Handle::Axis(i)));
                }
            }
        }
        for (i, at) in self.planes.iter().enumerate() {
            if let Some(at) = at {
                let d = at.distance(p);
                if d < pick_px && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, Handle::Plane(i)));
                }
            }
        }
        let dc = self.center.distance(p);
        if dc < pick_px && best.is_none_or(|(bd, _)| dc < bd) {
            best = Some((dc, Handle::Center));
        }
        best.map(|(_, h)| h)
    }
}

/// Per-vertex weights (1 − mask, 0 for hidden vertices).
pub fn weights(mesh: &Mesh) -> Vec<f32> {
    (0..mesh.vertex_count())
        .map(|v| if mesh.is_vertex_hidden(v as u32) { 0.0 } else { (1.0 - mesh.mask[v]).clamp(0.0, 1.0) })
        .collect()
}

/// Pivot for `weights`: the mask edge (partly masked vertices) if there is
/// one, otherwise the weighted centre. None if nothing can move.
pub fn pivot(mesh: &Mesh, weights: &[f32]) -> Option<Vec3> {
    let (mut edge, mut edge_n) = (Vec3::ZERO, 0usize);
    let (mut sum, mut wsum) = (Vec3::ZERO, 0.0f32);
    let mut fully_free = true;
    for (v, &w) in weights.iter().enumerate() {
        if w <= 0.0 {
            if !mesh.is_vertex_hidden(v as u32) {
                fully_free = false;
            }
            continue;
        }
        let p = mesh.positions[v];
        sum += p * w;
        wsum += w;
        if w < 0.95 {
            edge += p;
            edge_n += 1;
        }
    }
    if wsum <= 0.0 {
        return None;
    }
    // With a mask, partly weighted vertices mark the joint. Without one
    // (everything moves), use the centre.
    if (edge_n >= 8 || !fully_free) && edge_n > 0 { Some(edge / edge_n as f32) } else { Some(sum / wsum) }
}

/// The transform for a drag of `delta` (physical px) on `handle`.
/// `screen_axis` is the handle's on-screen direction scaled to its length
/// in px; `right`/`up`/`forward` are the camera's world vectors;
/// `world_per_px` converts pixels to world units at the pivot.
#[derive(Debug)]
pub struct DragInput {
    pub mode: GizmoMode,
    pub handle: Handle,
    pub delta: Vec2,
    pub screen_axis: Option<Vec2>,
    /// For a plane handle: the on-screen vectors of its two axes (px per
    /// handle length).
    pub screen_plane: Option<(Vec2, Vec2)>,
    pub axis_dirs: [Vec3; 3],
    pub length: f32,
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub world_per_px: f32,
    /// Round the result to steps (Shift held, or Snap on).
    pub snap: Option<Snap>,
}

/// Snapping steps for a gizmo drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snap {
    /// Move step, in world units, along each gizmo axis.
    pub step: f32,
    /// Rotation step, in radians.
    pub angle: f32,
    /// Scale step, as a fraction (0.1 = 10 %).
    pub scale: f32,
}

impl Snap {
    pub const DEFAULT: Snap = Snap { step: 0.1, angle: std::f32::consts::PI / 12.0, scale: 0.1 };
}

fn round_to(x: f32, step: f32) -> f32 {
    if step > 0.0 { (x / step).round() * step } else { x }
}

/// The scale of axis `u` by `f` (1 leaves it alone).
fn axis_scale(u: Vec3, f: f32) -> Mat3 {
    Mat3::from_cols(u * u.x, u * u.y, u * u.z) * (f - 1.0)
}

/// An affine transform about the pivot: `p' = pivot + linear·(p − pivot) + translate`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub linear: Mat3,
    pub translate: Vec3,
}

impl Transform {
    pub const IDENTITY: Transform = Transform { linear: Mat3::IDENTITY, translate: Vec3::ZERO };

    pub fn apply(&self, pivot: Vec3, p: Vec3) -> Vec3 {
        pivot + self.linear * (p - pivot) + self.translate
    }
}

/// The mirror planes the gizmo follows (Mirror X/Y/Z): a move, turn or
/// scale of the part on the pivot's side is mirrored on the other side, as
/// brushes are. Two spheres inserted with Mirror X move apart and together,
/// not both the same way.
///
/// INVARIANT: continuous across each plane. Points within `band` of a plane
/// blend the two transforms (smoothstep), so a part that spans the plane
/// (a nose, a tail) stretches symmetrically instead of tearing; on the
/// plane itself the blend is half and half, which keeps those points on it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GizmoMirror {
    pub axes: [bool; 3],
    pub center: Vec3,
    pub band: f32,
}

impl GizmoMirror {
    pub const NONE: GizmoMirror = GizmoMirror { axes: [false; 3], center: Vec3::ZERO, band: 0.0 };

    /// The axes that mirror for a gizmo at `pivot`: enabled, and with the
    /// pivot clearly on one side (a pivot on a plane moves both sides as one,
    /// which is already symmetric for a symmetric part).
    pub(crate) fn active(&self, pivot: Vec3) -> [Option<f32>; 3] {
        std::array::from_fn(|a| {
            let d = pivot[a] - self.center[a];
            (self.axes[a] && d.abs() > self.band.max(1e-6)).then_some(d.signum())
        })
    }

    /// The diagonal reflection for mirror combination `flips` (bit a set:
    /// axis a reflected).
    fn flip_diag(flips: u8) -> Vec3 {
        Vec3::new(
            if flips & 1 != 0 { -1.0 } else { 1.0 },
            if flips & 2 != 0 { -1.0 } else { 1.0 },
            if flips & 4 != 0 { -1.0 } else { 1.0 },
        )
    }

    /// For each mirror combination, the matrix that turns normals: the
    /// inverse transpose of `t`'s linear part reflected (worked out once
    /// per frame, not per point).
    pub fn normal_maps(t: &Transform) -> [Mat3; 8] {
        std::array::from_fn(|f| {
            let d = Mat3::from_diagonal(Self::flip_diag(f as u8));
            (d * t.linear * d).inverse().transpose()
        })
    }

    /// Where `t` about `pivot` puts point `p`, and which mirror combination
    /// mostly moves it (for its normal, see [`Self::normal_maps`]): `t`
    /// itself on the pivot's side, `t` reflected in the plane on the other,
    /// blended near the plane.
    pub fn place(&self, pivot: Vec3, t: &Transform, p: Vec3, active: &[Option<f32>; 3]) -> (Vec3, u8) {
        if active.iter().all(Option::is_none) {
            return (t.apply(pivot, p), 0);
        }
        // How much each axis keeps the pivot's side (1) or the mirror (0).
        let keep: [f32; 3] = std::array::from_fn(|a| match active[a] {
            None => 1.0,
            Some(side) => {
                let x = side * (p[a] - self.center[a]);
                let b = self.band.max(1e-6);
                let u = ((x + b) / (2.0 * b)).clamp(0.0, 1.0);
                u * u * (3.0 - 2.0 * u)
            }
        });
        let mut out = Vec3::ZERO;
        let mut best = (0.0, 0u8);
        for flips in 0u8..8 {
            let mut w = 1.0;
            for a in 0..3 {
                let flip = flips & (1 << a) != 0;
                if flip && active[a].is_none() {
                    w = 0.0;
                    break;
                }
                w *= if flip { 1.0 - keep[a] } else { keep[a] };
            }
            if w <= 0.0 {
                continue;
            }
            // Reflect, transform, reflect back: S t S.
            let d = Self::flip_diag(flips);
            let reflect = |q: Vec3| self.center + d * (q - self.center);
            out += reflect(t.apply(pivot, reflect(p))) * w;
            if w > best.0 {
                best = (w, flips);
            }
        }
        (out, best.1)
    }

    /// Bounds of `aabb` under every mirrored copy of `t` (conservative).
    pub fn transform_aabb(&self, aabb: &Aabb, pivot: Vec3, t: &Transform) -> Aabb {
        let active = self.active(pivot);
        let mut out = transform_aabb(aabb, pivot, t);
        for flips in 1u8..8 {
            if (0..3).any(|a| flips & (1 << a) != 0 && active[a].is_none()) {
                continue;
            }
            let d = Self::flip_diag(flips);
            let reflect = |q: Vec3| self.center + d * (q - self.center);
            for x in [aabb.min.x, aabb.max.x] {
                for y in [aabb.min.y, aabb.max.y] {
                    for z in [aabb.min.z, aabb.max.z] {
                        out.grow(reflect(t.apply(pivot, reflect(Vec3::new(x, y, z)))));
                    }
                }
            }
        }
        out
    }
}

/// Rotation per pixel of drag.
const RADIANS_PER_PX: f32 = 0.01;

pub fn drag_transform(i: &DragInput) -> Transform {
    // Progress along the handle's screen direction, in handle lengths.
    let along = |axis_px: Vec2| -> f32 {
        let len = axis_px.length();
        if len < 1e-3 { 0.0 } else { i.delta.dot(axis_px / len) / len }
    };
    let snap = i.snap;
    // Move: snap the offset along each gizmo axis.
    let snap_move = |t: Vec3| -> Vec3 {
        match snap {
            Some(s) => i.axis_dirs.iter().map(|&a| a * round_to(t.dot(a), s.step)).sum(),
            None => t,
        }
    };
    let snap_angle = |a: f32| snap.map_or(a, |s| round_to(a, s.angle));
    let snap_factor = |f: f32| snap.map_or(f, |s| 1.0 + round_to(f - 1.0, s.scale)).max(0.05);
    match operation(i.mode, i.handle) {
        (GizmoMode::Move, Handle::Axis(a)) => {
            let t = i.screen_axis.map_or(0.0, along) * i.length;
            Transform { translate: snap_move(i.axis_dirs[a] * t), ..Transform::IDENTITY }
        }
        (GizmoMode::Move, Handle::Plane(a)) => {
            // Split the drag into the two axes' screen directions.
            let (b, c) = plane_axes(a);
            let t = match i.screen_plane {
                Some((u, v)) => {
                    let det = u.x * v.y - u.y * v.x;
                    // Seen nearly edge-on, the plane can't be dragged usefully.
                    if det.abs() < 0.05 * u.length() * v.length() {
                        Vec3::ZERO
                    } else {
                        let d = i.delta;
                        let s1 = (d.x * v.y - d.y * v.x) / det;
                        let s2 = (u.x * d.y - u.y * d.x) / det;
                        (i.axis_dirs[b] * s1 + i.axis_dirs[c] * s2) * i.length
                    }
                }
                None => Vec3::ZERO,
            };
            Transform { translate: snap_move(t), ..Transform::IDENTITY }
        }
        (GizmoMode::Move, Handle::Center) => {
            // Screen y grows downward.
            let t = (i.right * i.delta.x - i.up * i.delta.y) * i.world_per_px;
            Transform { translate: snap_move(t), ..Transform::IDENTITY }
        }
        (GizmoMode::Rotate, Handle::Axis(a)) => {
            // Drag along the ring: `screen_axis` is the ring's tangent where
            // it was grabbed, in px per radian, so the grabbed point follows
            // the pointer.
            let angle = match i.screen_axis {
                Some(t) if t.length_squared() > 1e-6 => i.delta.dot(t) / t.length_squared(),
                _ => i.delta.x * RADIANS_PER_PX,
            };
            let q = Quat::from_axis_angle(i.axis_dirs[a], snap_angle(angle));
            Transform { linear: Mat3::from_quat(q), ..Transform::IDENTITY }
        }
        (GizmoMode::Rotate, Handle::Center | Handle::Plane(_)) => {
            // The outer ring: turn by the angle swept around the pivot on
            // screen (`screen_axis` is where it was grabbed, from the pivot).
            // Screen y grows downward, so a positive sweep is clockwise on
            // screen: a turn around the view direction (away from the viewer).
            let angle = match i.screen_axis {
                Some(from) if from.length_squared() > 1.0 => {
                    let to = from + i.delta;
                    from.perp_dot(to).atan2(from.dot(to))
                }
                _ => i.delta.x * RADIANS_PER_PX,
            };
            let q = Quat::from_axis_angle(i.forward, snap_angle(angle));
            Transform { linear: Mat3::from_quat(q), ..Transform::IDENTITY }
        }
        (GizmoMode::Scale, Handle::Axis(a)) => {
            let f = snap_factor(1.0 + i.screen_axis.map_or(0.0, along));
            Transform { linear: Mat3::IDENTITY + axis_scale(i.axis_dirs[a], f), ..Transform::IDENTITY }
        }
        (GizmoMode::Scale, Handle::Plane(a)) => {
            // Outward along the square's diagonal grows both axes.
            let (b, c) = plane_axes(a);
            let f = snap_factor(1.0 + i.screen_plane.map_or(0.0, |(u, v)| along((u + v) * 0.5)));
            let linear = Mat3::IDENTITY + axis_scale(i.axis_dirs[b], f) + axis_scale(i.axis_dirs[c], f);
            Transform { linear, ..Transform::IDENTITY }
        }
        (GizmoMode::Scale, Handle::Center) => {
            let f = snap_factor(1.0 + (i.delta.x - i.delta.y) / 200.0);
            Transform { linear: Mat3::from_diagonal(Vec3::splat(f)), ..Transform::IDENTITY }
        }
        // `operation` never gives these back.
        (GizmoMode::Combined, _)
        | (_, Handle::Ring(_) | Handle::ViewRing | Handle::ScaleAxis(_) | Handle::ScaleAll) => Transform::IDENTITY,
    }
}

/// A transform typed in as numbers, in the gizmo's frame `basis` (its axes
/// as columns): scale each axis, then turn by `degrees` around X, Y and Z
/// (in that order), then move by `offset` along the axes.
pub fn numeric_transform(basis: Mat3, offset: Vec3, degrees: Vec3, scale: Vec3) -> Transform {
    let r = degrees * (std::f32::consts::PI / 180.0);
    let rot = Mat3::from_quat(Quat::from_euler(glam::EulerRot::ZYX, r.z, r.y, r.x));
    let linear = basis * rot * Mat3::from_diagonal(scale) * basis.transpose();
    Transform { linear, translate: basis * offset }
}

/// Move `mesh` from `original` by `t`, weighted per vertex. Returns the
/// vertices that moved (for `Mesh::update_after_move`).
#[allow(dead_code)]
pub fn apply(
    mesh: &mut Mesh,
    original: &[Vec3],
    weights: &[f32],
    pivot: Vec3,
    t: &Transform,
    mirror: &GizmoMirror,
) -> Vec<u32> {
    let active = mirror.active(pivot);
    let mut moved = Vec::new();
    for (v, &w) in weights.iter().enumerate() {
        if w > 0.0 {
            let o = original[v];
            mesh.positions[v] = o + (mirror.place(pivot, t, o, &active).0 - o) * w;
            moved.push(v as u32);
        }
    }
    moved
}

/// Transform an AABB under `t` around `pivot`.
pub fn transform_aabb(aabb: &Aabb, pivot: Vec3, t: &Transform) -> Aabb {
    if aabb.is_empty() {
        return *aabb;
    }
    let mut out = Aabb::EMPTY;
    for x in [aabb.min.x, aabb.max.x] {
        for y in [aabb.min.y, aabb.max.y] {
            for z in [aabb.min.z, aabb.max.z] {
                out.grow(t.apply(pivot, Vec3::new(x, y, z)));
            }
        }
    }
    out
}

/// Transform positions and normals directly in parallel during interactive gizmo drag.
/// Does not rebuild CSR adjacency or recompute triangle cross products, maintaining
/// full frame rate even on 10M+ triangle meshes.
pub fn apply_interactive(
    mesh: &mut Mesh,
    original_pos: &[Vec3],
    original_norm: &[Vec3],
    weights: &[f32],
    pivot: Vec3,
    t: &Transform,
    mirror: &GizmoMirror,
) {
    let active = mirror.active(pivot);
    let plain = active.iter().all(Option::is_none);
    let inv_trans = t.linear.inverse().transpose();
    let normal_maps = if plain { [inv_trans; 8] } else { GizmoMirror::normal_maps(t) };
    let one = |p: &mut Vec3, n: &mut Vec3, orig_p: Vec3, orig_n: Vec3, w: f32| {
        if w <= 0.0 {
            *p = orig_p;
            *n = orig_n;
            return;
        }
        let (target_p, target_n) = if plain {
            (t.apply(pivot, orig_p), (inv_trans * orig_n).normalize_or(orig_n))
        } else {
            let (tp, flips) = mirror.place(pivot, t, orig_p, &active);
            (tp, (normal_maps[flips as usize] * orig_n).normalize_or(orig_n))
        };
        if (w - 1.0).abs() < 1e-5 {
            *p = target_p;
            *n = target_n;
        } else {
            *p = orig_p + (target_p - orig_p) * w;
            *n = (orig_n + (target_n - orig_n) * w).normalize_or(orig_n);
        }
    };
    const PAR_ABOVE: usize = 2048;
    if mesh.positions.len() > PAR_ABOVE {
        mesh.positions
            .par_iter_mut()
            .zip(&mut mesh.normals)
            .zip(original_pos)
            .zip(original_norm)
            .zip(weights)
            .for_each(|((((p, n), &orig_p), &orig_n), &w)| one(p, n, orig_p, orig_n, w));
    } else {
        for ((((p, n), &orig_p), &orig_n), &w) in
            mesh.positions.iter_mut().zip(&mut mesh.normals).zip(original_pos).zip(original_norm).zip(weights)
        {
            one(p, n, orig_p, orig_n, w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    fn input(mode: GizmoMode, handle: Handle, delta: Vec2) -> DragInput {
        DragInput {
            mode,
            handle,
            delta,
            screen_axis: Some(Vec2::new(100.0, 0.0)),
            screen_plane: Some((Vec2::new(100.0, 0.0), Vec2::new(0.0, -100.0))),
            axis_dirs: AXES,
            length: 1.0,
            right: Vec3::X,
            up: Vec3::Y,
            forward: -Vec3::Z,
            world_per_px: 0.01,
            snap: None,
        }
    }

    #[test]
    fn plane_handles_move_and_scale_two_axes() {
        // Plane(2) is the XY plane: screen right is +X, screen up is +Y.
        let t = drag_transform(&input(GizmoMode::Move, Handle::Plane(2), Vec2::new(50.0, -25.0)));
        assert!((t.translate - Vec3::new(0.5, 0.25, 0.0)).length() < 1e-5, "{}", t.translate);
        let t = drag_transform(&input(GizmoMode::Scale, Handle::Plane(2), Vec2::new(50.0, -50.0)));
        let s = t.linear * Vec3::ONE;
        assert!((s - Vec3::new(s.x, s.x, 1.0)).length() < 1e-5 && s.x > 1.5, "{s}");
        // Edge-on: no movement rather than a jump.
        let mut i = input(GizmoMode::Move, Handle::Plane(2), Vec2::new(50.0, 0.0));
        i.screen_plane = Some((Vec2::new(100.0, 0.0), Vec2::new(100.0, 0.5)));
        assert_eq!(drag_transform(&i).translate, Vec3::ZERO);
    }

    #[test]
    fn snapping_rounds_to_steps() {
        let mut i = input(GizmoMode::Move, Handle::Axis(0), Vec2::new(37.0, 0.0));
        i.snap = Some(Snap { step: 0.25, ..Snap::DEFAULT });
        assert!((drag_transform(&i).translate.x - 0.25).abs() < 1e-6);
        let mut i = input(GizmoMode::Rotate, Handle::Axis(2), Vec2::new(0.0, 50.0));
        // The ring moves 100 px per radian, downward, where it was grabbed.
        i.screen_axis = Some(Vec2::new(0.0, 100.0));
        i.snap = Some(Snap::DEFAULT);
        // 0.5 rad rounds to 30°.
        let v = drag_transform(&i).linear * Vec3::X;
        let angle = v.y.atan2(v.x).abs();
        assert!((angle - 30f32.to_radians()).abs() < 1e-4, "{}", angle.to_degrees());
        let mut i = input(GizmoMode::Scale, Handle::Center, Vec2::new(27.0, 0.0));
        i.snap = Some(Snap::DEFAULT);
        assert!(((drag_transform(&i).linear * Vec3::X).x - 1.1).abs() < 1e-5);
    }

    #[test]
    fn numeric_transform_in_the_gizmo_frame() {
        let t = numeric_transform(Mat3::IDENTITY, Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 90.0, 0.0), Vec3::ONE);
        assert!((t.linear * Vec3::X - -Vec3::Z).length() < 1e-5);
        assert_eq!(t.translate, Vec3::X);
        // In a frame turned a quarter around Y, "X" is world -Z.
        let basis = Mat3::from_quat(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        let t = numeric_transform(basis, Vec3::X, Vec3::ZERO, Vec3::new(2.0, 1.0, 1.0));
        assert!((t.translate - -Vec3::Z).length() < 1e-5);
        assert!((t.linear * Vec3::Z - Vec3::Z * 2.0).length() < 1e-5, "{}", t.linear * Vec3::Z);
        assert!((t.linear * Vec3::X - Vec3::X).length() < 1e-5);
    }

    #[test]
    fn transforms_follow_the_drag() {
        let t = drag_transform(&input(GizmoMode::Move, Handle::Axis(0), Vec2::new(50.0, 30.0)));
        assert!((t.translate - Vec3::new(0.5, 0.0, 0.0)).length() < 1e-5, "half a handle length along X");
        let t = drag_transform(&input(GizmoMode::Move, Handle::Center, Vec2::new(10.0, -20.0)));
        assert!((t.translate - Vec3::new(0.1, 0.2, 0.0)).length() < 1e-5);
        let t = drag_transform(&input(GizmoMode::Scale, Handle::Axis(1), Vec2::new(100.0, 0.0)));
        assert!((t.linear * Vec3::ONE - Vec3::new(1.0, 2.0, 1.0)).length() < 1e-5);
        // Along a ring that moves 100 px per radian: 157 px is a quarter turn around Z.
        let mut i = input(GizmoMode::Rotate, Handle::Axis(2), Vec2::new(0.0, 157.08));
        i.screen_axis = Some(Vec2::new(0.0, 100.0));
        let t = drag_transform(&i);
        assert!((t.linear * Vec3::X - Vec3::Y).length() < 1e-3);
        // Dragging the other way turns the other way.
        i.delta = -i.delta;
        assert!((drag_transform(&i).linear * Vec3::X + Vec3::Y).length() < 1e-3);
        // The outer ring: a quarter sweep clockwise on screen, from the
        // right to below the pivot. Looking along -Z (screen right is +X,
        // screen down is -Y), +X turns to -Y.
        let mut i = input(GizmoMode::Rotate, Handle::Center, Vec2::new(-100.0, 100.0));
        i.screen_axis = Some(Vec2::new(100.0, 0.0));
        let t = drag_transform(&i);
        assert!((t.linear * Vec3::X + Vec3::Y).length() < 1e-3, "{}", t.linear * Vec3::X);
        assert_eq!(drag_transform(&input(GizmoMode::Rotate, Handle::Axis(0), Vec2::ZERO)), Transform::IDENTITY);
    }

    #[test]
    fn mask_holds_vertices_and_softens_the_edge() {
        let mut m = primitives::icosphere(3, 1.0);
        // Mask the lower half; a soft band around the equator.
        for v in 0..m.vertex_count() {
            let y = m.positions[v].y;
            m.mask[v] = ((0.2 - y) / 0.4).clamp(0.0, 1.0);
        }
        let w = weights(&m);
        let p = pivot(&m, &w).unwrap();
        assert!(p.y.abs() < 0.15, "pivot on the mask edge: {p}");
        let orig = m.positions.clone();
        let t = Transform { translate: Vec3::Y, ..Transform::IDENTITY };
        let moved = apply(&mut m, &orig, &w, p, &t, &GizmoMirror::NONE);
        assert!(!moved.is_empty() && moved.len() < m.vertex_count());
        for v in 0..m.vertex_count() {
            let dy = m.positions[v].y - orig[v].y;
            assert!((dy - w[v]).abs() < 1e-5);
            if orig[v].y < -0.25 {
                assert_eq!(dy, 0.0, "fully masked vertices stay put");
            }
        }
        // Nothing to move when everything is masked.
        m.mask.iter_mut().for_each(|x| *x = 1.0);
        assert!(pivot(&m, &weights(&m)).is_none());
    }

    #[test]
    fn unmasked_piece_pivots_at_its_centre() {
        let m = primitives::cube(4, 1.0);
        let p = pivot(&m, &weights(&m)).unwrap();
        assert!(p.length() < 1e-3, "{p}");
    }

    #[test]
    fn picking_prefers_the_nearest_handle() {
        let l = Layout {
            pivot: Vec3::ZERO,
            center: Vec2::new(100.0, 100.0),
            axes: [Some(Vec2::new(180.0, 100.0)), Some(Vec2::new(100.0, 20.0)), None],
            planes: [None, None, Some(Vec2::new(130.0, 70.0))],
            axis_dirs: AXES,
            length: 1.0,
            rings: None,
            cubes: [None; 3],
            scale_ring: None,
        };
        assert_eq!(l.pick(Vec2::new(178.0, 102.0), 14.0), Some(Handle::Axis(0)));
        assert_eq!(l.pick(Vec2::new(103.0, 98.0), 14.0), Some(Handle::Center));
        assert_eq!(l.pick(Vec2::new(132.0, 72.0), 14.0), Some(Handle::Plane(2)));
        assert_eq!(l.pick(Vec2::new(140.0, 140.0), 14.0), None);
    }

    #[test]
    fn the_combined_gizmo_picks_move_rotate_and_scale_handles() {
        let c = Vec2::new(200.0, 200.0);
        // A ring round the Z axis (in the screen plane), radius 82, all facing us.
        let ring: Vec<(Vec2, bool)> = (0..RING_SAMPLES)
            .map(|k| {
                let t = k as f32 * std::f32::consts::TAU / RING_SAMPLES as f32;
                (c + Vec2::new(t.cos(), t.sin()) * 82.0, true)
            })
            .collect();
        let empty = || vec![(c, false); RING_SAMPLES];
        let l = Layout {
            pivot: Vec3::ZERO,
            center: c,
            axes: [Some(c + Vec2::new(100.0, 0.0)), Some(c + Vec2::new(0.0, -100.0)), None],
            planes: [None, None, Some(c + Vec2::new(38.0, -38.0))],
            axis_dirs: AXES,
            length: 1.0,
            rings: Some(Rings {
                points: [empty(), empty(), ring],
                tangents: [vec![Vec2::ZERO; RING_SAMPLES], vec![Vec2::ZERO; RING_SAMPLES], vec![Vec2::X; RING_SAMPLES]],
                view_radius: 125.0,
            }),
            cubes: [Some(c + Vec2::new(62.0, 0.0)), Some(c + Vec2::new(0.0, -62.0)), None],
            scale_ring: Some(21.0),
        };
        let pick = |x: f32, y: f32| l.pick(c + Vec2::new(x, y), 14.0);
        assert_eq!(pick(99.0, 1.0), Some(Handle::Axis(0)), "arrow tip: move");
        assert_eq!(pick(62.0, 2.0), Some(Handle::ScaleAxis(0)), "cube: scale");
        assert_eq!(pick(37.0, -37.0), Some(Handle::Plane(2)), "square: move in a plane");
        assert_eq!(pick(3.0, 2.0), Some(Handle::Center), "dot: move in the view");
        assert_eq!(pick(0.0, 21.0), Some(Handle::ScaleAll), "circle round the dot: scale evenly");
        assert_eq!(pick(-58.0, 58.0), Some(Handle::Ring(2)), "ring: turn");
        assert_eq!(pick(-125.0, 0.0), Some(Handle::ViewRing), "outer ring: turn around the view");
        assert_eq!(pick(-40.0, 30.0), None);
        // Each handle does its own job.
        let m = GizmoMode::Combined;
        assert_eq!(operation(m, Handle::Axis(1)), (GizmoMode::Move, Handle::Axis(1)));
        assert_eq!(operation(m, Handle::Ring(2)), (GizmoMode::Rotate, Handle::Axis(2)));
        assert_eq!(operation(m, Handle::ViewRing), (GizmoMode::Rotate, Handle::Center));
        assert_eq!(operation(m, Handle::ScaleAxis(0)), (GizmoMode::Scale, Handle::Axis(0)));
        assert_eq!(operation(m, Handle::ScaleAll), (GizmoMode::Scale, Handle::Center));
        assert_eq!(operation(GizmoMode::Rotate, Handle::Axis(0)), (GizmoMode::Rotate, Handle::Axis(0)));
        // A drag on a cube scales; on the dot, moves.
        let mut i = input(m, Handle::ScaleAxis(0), Vec2::new(100.0, 0.0));
        i.screen_axis = Some(Vec2::new(100.0, 0.0));
        let t = drag_transform(&i);
        assert!((t.linear.x_axis.x - 2.0).abs() < 1e-4 && t.translate == Vec3::ZERO, "{t:?}");
        let t = drag_transform(&input(m, Handle::Center, Vec2::new(10.0, 0.0)));
        assert!(t.translate.length() > 0.0 && t.linear == Mat3::IDENTITY);
    }

    #[test]
    fn gizmo_mirror_reflects_the_far_side_and_blends_at_the_plane() {
        let m = GizmoMirror { axes: [true, false, false], center: Vec3::ZERO, band: 0.1 };
        let pivot = Vec3::new(1.0, 0.0, 0.0);
        let active = m.active(pivot);
        // A move right and up, and a quarter turn about the pivot's Y.
        let t = Transform { linear: Mat3::from_rotation_y(0.5), translate: Vec3::new(0.3, 0.2, 0.0) };
        let near = Vec3::new(1.2, 0.0, 0.1);
        let far = Vec3::new(-1.2, 0.0, 0.1);
        let (a, _) = m.place(pivot, &t, near, &active);
        let (b, _) = m.place(pivot, &t, far, &active);
        assert!((a - t.apply(pivot, near)).length() < 1e-6, "the pivot's side moves as dragged");
        assert!((b - a * Vec3::new(-1.0, 1.0, 1.0)).length() < 1e-5, "the far side is its mirror image: {a} {b}");
        // On the plane, a sideways move keeps points on it (no tear).
        let on = Vec3::new(0.0, 0.5, 0.0);
        let (c, _) = m.place(pivot, &Transform { linear: Mat3::IDENTITY, translate: Vec3::X * 0.4 }, on, &active);
        assert!(c.x.abs() < 1e-6, "{c}");
        // Continuous across the band.
        let step = |x: f32| m.place(pivot, &t, Vec3::new(x, 0.3, 0.0), &active).0;
        for k in -30..30 {
            let x = k as f32 * 0.01;
            assert!((step(x + 0.001) - step(x)).length() < 0.02, "jump at {x}");
        }
        // A pivot on the plane, or the axis off: no mirroring.
        assert!(m.active(Vec3::new(0.0, 1.0, 0.0)).iter().all(Option::is_none));
        assert!(GizmoMirror::NONE.active(pivot).iter().all(Option::is_none));
    }
}
