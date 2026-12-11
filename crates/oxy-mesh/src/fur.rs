//! Surface-bound short fur. Roots stay attached to compatible triangles
//! as their vertices move. The renderer can draw one small strand mesh
//! with these transforms without adding pieces to the scene.

use crate::instances::{self, ScatterOpts};
use crate::{Mesh, MeshData, raycast::RaycastIndex};
use glam::{IVec3, Mat4, Quat, Vec2, Vec3};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Arc;

mod locks;
mod styles;
pub use locks::{Lock, MAX_LOCK_POINTS, MAX_LOCKS, valid_lock_points, valid_locks};
pub use styles::{BRAID_SPACING, LockStyle, StyleProfile, TWIST_TURNS, valid_styles};

// Each root can become a guide, and groom influence indices are u16.
pub const MAX_ROOTS: usize = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Region {
    #[default]
    Whole,
    Masked,
    Group(u32),
}

/// Fur colors picked in sRGB. A missing tip uses the root color throughout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colors {
    pub root: [u8; 3],
    pub tip: Option<[u8; 3]>,
    /// Midpoint of the transition from root to tip, in percent of strand length.
    pub center: u8,
    /// Width of the transition, in percent of strand length.
    pub spread: u8,
}

impl Colors {
    pub const fn new(root: [u8; 3], tip: Option<[u8; 3]>) -> Self {
        Self { root, tip, center: 50, spread: 100 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub region: Region,
    pub spacing: f32,
    pub length: f32,
    pub width: f32,
    pub seed: u32,
}

impl Settings {
    pub fn for_span(span: f32) -> Self {
        let span = span.max(0.001);
        Self { region: Region::Whole, spacing: span * 0.025, length: span * 0.045, width: span * 0.0025, seed: 1 }
    }

    fn strand_length(self, root: &Root) -> f32 {
        self.length * (0.75 + 0.5 * instances::random(self.seed, root.key, 9))
    }

    pub fn valid(self) -> bool {
        [self.spacing, self.length, self.width].into_iter().all(|value| value.is_finite() && value > 0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Root {
    pub triangle: u32,
    pub weights: [f32; 3],
    pub key: u32,
}

pub struct CombSegment {
    pub from: Vec3,
    pub to: Vec3,
    pub normal: Vec3,
}

/// The brush path and the footprint used to select guide or strand indices.
pub struct GroomSweep {
    pub segment: CombSegment,
    /// Strand hits index the guide array for sculpting and the root array for length edits.
    pub strand_weights: Option<Vec<f32>>,
}

impl From<CombSegment> for GroomSweep {
    fn from(segment: CombSegment) -> Self {
        Self { segment, strand_weights: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Coat {
    pub settings: Settings,
    pub topology: u64,
    pub roots: Arc<[Root]>,
    pub groom: Option<Groom>,
    pub locks: Arc<Vec<Lock>>,
    pub styles: Arc<Vec<LockStyle>>,
    pub lengths: Option<Arc<[f32]>>,
    pub rebind_source: Option<Arc<[RebindSample]>>,
}

/// The centerline of the standard ribbon in height/bend coordinates.
pub const RIBBON_GUIDE: [Vec2; 4] =
    [Vec2::ZERO, Vec2::new(0.4, 0.32 * 0.4 * 0.4), Vec2::new(0.72, 0.32 * 0.72 * 0.72), Vec2::new(1.0, 0.32)];

pub fn guide_position(transform: Mat4, point: Vec2) -> Vec3 {
    transform.transform_point3(Vec3::new(0.0, point.x, point.y))
}

pub fn profile_taper(height: f32, widths: [f32; 4]) -> f32 {
    for (index, pair) in RIBBON_GUIDE.windows(2).enumerate() {
        if height <= pair[1].x {
            let t = (height - pair[0].x) / (pair[1].x - pair[0].x);
            return widths[index] + (widths[index + 1] - widths[index]) * t;
        }
    }
    widths[3]
}

pub struct Strand<'a> {
    pub root: usize,
    pub transform: Mat4,
    pub points: &'a [Vec2],
    /// The shared profile slot, when this is a strand on an edited lock.
    pub lock: Option<usize>,
    pub trim: f32,
    /// Root whose groom influences this strand. A manually laid lock has
    /// its own heading and is edited with its guide instead.
    pub groom_root: Option<usize>,
}

#[derive(Clone, Copy)]
pub enum StrandPath<'a> {
    Ribbon(&'a [Vec2]),
    Styled(&'a [Vec3]),
}

impl StrandPath<'_> {
    pub fn samples(self) -> impl Iterator<Item = (f32, Vec3)> {
        let count = match self {
            Self::Ribbon(points) => points.len(),
            Self::Styled(points) => points.len(),
        };
        (0..count).map(move |index| match self {
            Self::Ribbon(points) => (points[index].x, Vec3::new(0.0, points[index].x, points[index].y)),
            Self::Styled(points) => (index as f32 / (count - 1) as f32, points[index]),
        })
    }
}

impl<'a> Strand<'a> {
    pub fn shape<'b>(&self, style: Option<&'b StyleProfile>) -> (Mat4, StrandPath<'b>)
    where
        'a: 'b,
    {
        match style {
            Some(style) => (style.transform(self), StrandPath::Styled(&style.points)),
            None => (self.transform, StrandPath::Ribbon(self.points)),
        }
    }
}

/// Local strand length changes that leave the binding and groom intact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LengthTool {
    Scissors,
    Razor,
    Extend,
}

/// A saved root in the last compatible surface pose. Heading is in world
/// space for guide roots. A zero normal marks an unavailable root frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RebindSample {
    pub point: Vec3,
    pub normal: Vec3,
    pub heading: Vec3,
}

impl RebindSample {
    pub fn valid(self) -> bool {
        let length = self.normal.length_squared();
        self.point.is_finite()
            && self.normal.is_finite()
            && (length == 0.0 || (length - 1.0).abs() <= 0.001)
            && self.heading.is_finite()
            && self.heading.length_squared() <= 1.001
    }
}

/// Three weighted guides for a strand. The binding is fixed while the host
/// deforms and while individual guide directions change.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Influence {
    pub guides: [u16; 3],
    pub weights: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Groom {
    pub guide_roots: Arc<[u32]>,
    pub influences: Arc<[Influence]>,
    /// Tangent-space heading. Magnitude is the amount the fur lies down.
    pub directions: Vec<Vec2>,
}

impl Groom {
    pub fn is_combed(&self) -> bool {
        self.directions.iter().any(|d| *d != Vec2::ZERO)
    }
}

#[derive(Clone, Copy)]
struct Frame {
    point: Vec3,
    normal: Vec3,
    tangent: Vec3,
}

impl Frame {
    fn bitangent(self) -> Vec3 {
        self.normal.cross(self.tangent)
    }

    fn world(self, direction: Vec2) -> Vec3 {
        self.tangent * direction.x + self.bitangent() * direction.y
    }

    fn local(self, heading: Vec3) -> Vec2 {
        Vec2::new(heading.dot(self.tangent), heading.dot(self.bitangent()))
    }
}

fn guide_offset(point: Vec3, segment: &CombSegment, swept: bool) -> Vec3 {
    let motion = segment.to - segment.from;
    let amount = if swept && motion.length_squared() > 1e-12 {
        ((point - segment.from).dot(motion) / motion.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    segment.from + motion * amount - point
}

impl GroomSweep {
    fn weight(&self, index: usize, point: Vec3, normal: Vec3, radius: f32, swept: bool) -> f32 {
        if let Some(weights) = &self.strand_weights {
            return weights.get(index).copied().unwrap_or(0.0);
        }
        if normal.dot(self.segment.normal) <= 0.25 {
            return 0.0;
        }
        let u = (guide_offset(point, &self.segment, swept).length() / radius).min(1.0);
        (1.0 - u).powi(2) * (1.0 + 2.0 * u)
    }
}

fn groom_dab_amount(sweep: &CombSegment, radius: f32) -> f32 {
    (sweep.from.distance(sweep.to) / radius * 3.0).clamp(0.16, 0.55)
}

fn blend_comb_direction(direction: &mut Vec2, target: Vec2, weight: f32) -> bool {
    let next = direction.lerp(target, weight);
    let changed = next.distance_squared(*direction) > 1e-8;
    if changed {
        *direction = next;
    }
    changed
}

fn guide_mask(root: &Root, mesh: &Mesh) -> f32 {
    let [a, b, c] = mesh.triangles[root.triangle as usize].map(|v| mesh.mask[v as usize]);
    Vec3::new(a, b, c).dot(Vec3::from_array(root.weights)).clamp(0.0, 1.0)
}

fn frame(root: &Root, positions: &[Vec3], normals: &[Vec3], triangles: &[[u32; 3]]) -> Option<Frame> {
    let tri = *triangles.get(root.triangle as usize)?;
    let point = interpolate(tri, root.weights, positions);
    let normal = interpolate(tri, root.weights, normals).try_normalize()?;
    let edge = positions[tri[1] as usize] - positions[tri[0] as usize];
    let tangent = (edge - normal * normal.dot(edge)).try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector());
    Some(Frame { point, normal, tangent })
}

fn interpolate([a, b, c]: [u32; 3], [u, v, w]: [f32; 3], vertices: &[Vec3]) -> Vec3 {
    vertices[a as usize] * u + vertices[b as usize] * v + vertices[c as usize] * w
}

/// A saved signature of ordered triangles and point count. Geometry, masks,
/// and face visibility can change without invalidating the root coordinates.
pub fn topology_signature(points: usize, triangles: &[[u32; 3]]) -> u64 {
    let mut signature = 0xcbf2_9ce4_8422_2325u64;
    for value in [points as u32, triangles.len() as u32].into_iter().chain(triangles.iter().flatten().copied()) {
        signature = (signature ^ u64::from(value)).wrapping_mul(0x100_0000_01b3);
    }
    signature
}

impl Coat {
    pub fn generate(mesh: &MeshData, settings: Settings) -> Self {
        let mask = (settings.region == Region::Masked).then_some((mesh.mask.as_slice(), 0.5));
        let group = match settings.region {
            Region::Group(group) => Some((mesh.groups.as_slice(), group)),
            _ => None,
        };
        let roots = if settings.valid() {
            instances::scatter_surface(
                &mesh.positions,
                &mesh.triangles,
                &mesh.hidden,
                ScatterOpts { spacing: settings.spacing, seed: settings.seed, mask, group, ..Default::default() },
                MAX_ROOTS,
                |triangle, anchor| Root {
                    triangle,
                    weights: [anchor.weights[0], anchor.weights[1], anchor.weights[2]],
                    key: anchor.key,
                },
            )
        } else {
            Vec::new()
        };
        Self {
            settings,
            topology: topology_signature(mesh.positions.len(), &mesh.triangles),
            roots: roots.into(),
            groom: None,
            locks: Arc::default(),
            styles: Arc::default(),
            lengths: None,
            rebind_source: None,
        }
    }

    pub fn fits(&self, mesh: &Mesh) -> bool {
        self.topology == topology_signature(mesh.vertex_count(), &mesh.triangles)
    }

    /// Save samples before replacing a compatible mesh, so a paused
    /// coat can be rebound without keeping a copy of that mesh.
    pub fn remember_surface(&mut self, mesh: &Mesh) {
        let poses: Vec<_> =
            self.roots.iter().map(|root| frame(root, &mesh.positions, &mesh.normals, &mesh.triangles)).collect();
        let mut samples: Vec<_> = poses
            .iter()
            .map(|pose| {
                pose.map_or_else(RebindSample::default, |pose| RebindSample {
                    point: pose.point,
                    normal: pose.normal,
                    heading: Vec3::ZERO,
                })
            })
            .collect();
        if let Some(groom) = &self.groom {
            for (&root, &heading) in groom.guide_roots.iter().zip(&groom.directions) {
                if let Some(pose) = poses[root as usize] {
                    samples[root as usize].heading = pose.world(heading);
                }
            }
        }
        self.remember_locks(&poses);
        self.rebind_source = Some(samples.into());
    }

    /// Project the saved roots along their original normals. Keep root order
    /// and random keys. Carry the guide headings to the new tangent frames.
    pub fn rebind(&self, mesh: &Mesh) -> Option<Self> {
        let samples = self.rebind_source.as_deref()?;
        let reach = (3.0 * self.settings.spacing).min(0.05 * mesh.bounds().extent().max_element());
        if samples.len() != self.roots.len() || mesh.triangles.is_empty() || reach <= 0.0 || !reach.is_finite() {
            return None;
        }
        let index = RaycastIndex::new(mesh);
        let accepts_face = |face: u32| {
            let face = face as usize;
            match self.settings.region {
                Region::Whole => true,
                Region::Group(group) => mesh.groups()[face] == group,
                Region::Masked => mesh.triangles[face].iter().map(|&v| mesh.mask[v as usize]).sum::<f32>() >= 1.5,
            }
        };
        let hits: Vec<_> = self
            .roots
            .par_iter()
            .zip(samples)
            .map(|(root, sample)| {
                if !sample.valid() || sample.normal == Vec3::ZERO {
                    return None;
                }
                let (triangle, weights) =
                    index.project_normal(mesh, sample.point, sample.normal, reach, accepts_face)?;
                let root = Root { triangle, weights, key: root.key };
                let pose = frame(&root, &mesh.positions, &mesh.normals, &mesh.triangles)?;
                (pose.normal.dot(sample.normal) >= 0.5).then_some((root, pose))
            })
            .collect();
        let mut roots = Vec::new();
        let mapped: Vec<_> = hits
            .iter()
            .map(|hit| {
                let (root, pose) = (*hit)?;
                let id = roots.len() as u32;
                roots.push(root);
                Some((id, pose))
            })
            .collect();
        if roots.is_empty() {
            return None;
        }
        let groom = self.groom.as_ref().and_then(|groom| rebind_groom(groom, &mapped, samples));
        let lengths = self
            .lengths
            .as_ref()
            .map(|lengths| lengths.iter().zip(&mapped).filter_map(|(&length, hit)| hit.map(|_| length)).collect());
        Some(Self {
            settings: self.settings,
            topology: topology_signature(mesh.vertex_count(), &mesh.triangles),
            roots: roots.into(),
            groom,
            locks: self.rebind_locks(&mapped),
            styles: self.rebind_styles(&mapped),
            lengths,
            rebind_source: None,
        })
    }

    /// Carry root faces from the chunked mesh into the topology used by
    /// the project file. The face order changes, while its corners stay in
    /// the same order so the root's barycentric coordinates still apply.
    pub fn renumber_for_save(&mut self, faces: &[u32], saved: &MeshData) -> bool {
        if self
            .roots
            .iter()
            .any(|root| faces.get(root.triangle as usize).is_none_or(|&index| index as usize >= saved.triangles.len()))
        {
            return false;
        }
        for root in Arc::make_mut(&mut self.roots) {
            root.triangle = faces[root.triangle as usize];
        }
        self.topology = topology_signature(saved.positions.len(), &saved.triangles);
        true
    }

    /// Rebind saved face indices after Mesh::from_data packs triangles
    /// into chunks. It keeps the corner order within each triangle.
    pub fn renumber_after_load(&mut self, mesh: &Mesh) -> bool {
        let mut faces: HashMap<_, _> = self.roots.iter().map(|root| (root.triangle, None)).collect();
        for (index, old) in mesh.source_triangles().iter().enumerate() {
            if let Some(current) = faces.get_mut(old) {
                *current = Some(index as u32);
            }
        }
        if faces.values().any(Option::is_none) {
            return false;
        }
        for root in Arc::make_mut(&mut self.roots) {
            root.triangle = faces[&root.triangle].expect("validated root face");
        }
        self.topology = topology_signature(mesh.vertex_count(), &mesh.triangles);
        true
    }

    /// Bind local guides in the pose in which the groom was first started.
    /// Choose one guide per cell and surface side in deterministic root order.
    /// Each strand blends up to three same-side guides in nearby cells.
    pub fn bind_groom(&self, positions: &[Vec3], normals: &[Vec3], triangles: &[[u32; 3]]) -> Option<Groom> {
        let poses: Vec<_> = self.roots.iter().map(|root| frame(root, positions, normals, triangles)).collect();
        let origin = poses.iter().flatten().next()?.point;
        let cell_size = self.settings.spacing * 3.0;
        let cell =
            |point: Vec3| ((point - origin) / cell_size).clamp(Vec3::splat(-1e8), Vec3::splat(1e8)).floor().as_ivec3();
        let mut cells: HashMap<IVec3, Vec<u16>> = HashMap::new();
        let mut guide_roots: Vec<u32> = Vec::new();
        for (index, pose) in poses.iter().enumerate() {
            let Some(pose) = pose else { continue };
            let guides = cells.entry(cell(pose.point)).or_default();
            if guides.iter().any(|&g| {
                poses[guide_roots[g as usize] as usize].is_some_and(|other| other.normal.dot(pose.normal) > 0.5)
            }) {
                continue;
            }
            guides.push(guide_roots.len() as u16);
            guide_roots.push(index as u32);
        }
        let mut influences = vec![Influence::default(); poses.len()];
        let minimum = (self.settings.spacing * 0.1).powi(2).max(f32::MIN_POSITIVE);
        for (index, pose) in poses.iter().enumerate() {
            let Some(pose) = pose else { continue };
            let center = cell(pose.point);
            let mut best = [(f32::INFINITY, 0u16); 3];
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        for &guide in cells.get(&(center + IVec3::new(x, y, z))).into_iter().flatten() {
                            let other = poses[guide_roots[guide as usize] as usize].expect("guide has a pose");
                            if other.normal.dot(pose.normal) <= 0.5 {
                                continue;
                            }
                            let dist = other.point.distance_squared(pose.point);
                            let at = best.partition_point(|&(d, id)| (d, id) < (dist, guide));
                            if at < best.len() {
                                best[at..].rotate_right(1);
                                best[at] = (dist, guide);
                            }
                        }
                    }
                }
            }
            let weights = best.map(|(dist, _)| minimum / dist.max(minimum));
            let total: f32 = weights.iter().sum();
            if total > 0.0 {
                influences[index] =
                    Influence { guides: best.map(|(_, guide)| guide), weights: weights.map(|w| w / total) };
            }
        }
        let directions = vec![Vec2::ZERO; guide_roots.len()];
        Some(Groom { guide_roots: guide_roots.into(), influences: influences.into(), directions })
    }

    /// Comb the visible side of the surface along a swept brush segment.
    pub fn comb(&mut self, mesh: &Mesh, from: Vec3, to: Vec3, normal: Vec3, radius: f32, strength: f32) -> bool {
        self.comb_segments(mesh, &[CombSegment { from, to, normal }], radius, strength)
    }

    /// Comb a segment and its symmetry copies. Each guide uses its strongest copy once.
    pub fn comb_segments(&mut self, mesh: &Mesh, segments: &[CombSegment], radius: f32, strength: f32) -> bool {
        let Some(groom) = &mut self.groom else { return false };
        if !radius.is_finite() || radius <= 0.0 || strength <= 0.0 {
            return false;
        }
        let sweeps: Vec<_> = segments
            .iter()
            .filter_map(|segment| {
                let motion = segment.to - segment.from;
                let distance = motion.length();
                (distance >= 1e-6).then(|| {
                    let amount = (distance / radius * 4.0).min(1.0) * strength.clamp(0.0, 1.0);
                    (segment, motion / distance, distance, amount)
                })
            })
            .collect();
        if sweeps.is_empty() {
            return false;
        }
        let mut changed = false;
        for (&root_index, direction) in groom.guide_roots.iter().zip(&mut groom.directions) {
            let root = &self.roots[root_index as usize];
            if mesh.hidden()[root.triangle as usize] {
                continue;
            }
            let Some(pose) = frame(root, &mesh.positions, &mesh.normals, &mesh.triangles) else { continue };
            let mut best = None;
            for &(segment, heading, distance, amount) in &sweeps {
                if pose.normal.dot(segment.normal) <= 0.25 {
                    continue;
                }
                let closest = segment.from + heading * (pose.point - segment.from).dot(heading).clamp(0.0, distance);
                let u = pose.point.distance(closest) / radius;
                if u >= 1.0 {
                    continue;
                }
                let weight = (1.0 - u).powi(2) * (1.0 + 2.0 * u) * amount;
                if best.is_none_or(|(previous, _)| weight > previous) {
                    let projected = Vec2::new(heading.dot(pose.tangent), heading.dot(pose.bitangent()));
                    if let Some(target) = projected.try_normalize() {
                        best = Some((weight, target));
                    }
                }
            }
            let Some((weight, target)) = best else { continue };
            changed |= blend_comb_direction(direction, target, weight);
        }
        changed
    }

    /// Comb the guides reached through the rendered strands. Each vector
    /// encodes the sweep heading and its normalized influence.
    pub fn comb_strand_guides(&mut self, mesh: &Mesh, headings: &[Vec3]) -> bool {
        let Some(groom) = &mut self.groom else { return false };
        let mut changed = false;
        for ((&id, direction), &heading) in groom.guide_roots.iter().zip(&mut groom.directions).zip(headings) {
            let weight = heading.length();
            let root = &self.roots[id as usize];
            if weight <= 1e-6 || mesh.hidden()[root.triangle as usize] {
                continue;
            }
            let Some(pose) = frame(root, &mesh.positions, &mesh.normals, &mesh.triangles) else { continue };
            if let Some(target) = pose.local(heading).try_normalize() {
                changed |= blend_comb_direction(direction, target, weight.min(1.0));
            }
        }
        changed
    }

    /// Drag the guide tips from their original headings over a footprint
    /// fixed at press time. Sweeps supply the drag and its symmetry copies.
    pub fn grab_guides(
        &mut self,
        mesh: &Mesh,
        sweeps: &[GroomSweep],
        initial: &Groom,
        radius: f32,
        strength: f32,
    ) -> bool {
        let Some(groom) = &mut self.groom else { return false };
        if !radius.is_finite() || radius <= 0.0 || strength <= 0.0 {
            return false;
        }
        let length = (self.settings.length * 0.64).max(1e-6);
        let mut changed = false;
        let guides = groom.guide_roots.iter().zip(&mut groom.directions).zip(&initial.directions);
        for (index, ((&id, direction), &start)) in guides.enumerate() {
            let root = &self.roots[id as usize];
            if mesh.hidden()[root.triangle as usize] {
                continue;
            }
            let Some(pose) = frame(root, &mesh.positions, &mesh.normals, &mesh.triangles) else { continue };
            let Some((sweep, weight)) = sweeps
                .iter()
                .map(|s| (s, s.weight(index, pose.point, pose.normal, radius, false)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .filter(|(_, w)| *w > 0.0)
            else {
                continue;
            };
            let influence = weight * strength.clamp(0.0, 1.0) * (1.0 - guide_mask(root, mesh));
            let delta = pose.local(sweep.segment.to - sweep.segment.from) * (influence / length);
            let heading = (start + delta).clamp_length_max(1.0);
            if heading.distance_squared(*direction) > 1e-8 {
                *direction = heading;
                changed = true;
            }
        }
        changed
    }

    /// Average each swept footprint in world space before updating any guide.
    /// Masked guides help define that average, while their own headings stay fixed.
    pub fn smooth_guides(&mut self, mesh: &Mesh, sweeps: &[GroomSweep], radius: f32, strength: f32) -> bool {
        let Some(groom) = &mut self.groom else { return false };
        if !radius.is_finite() || radius <= 0.0 || strength <= 0.0 {
            return false;
        }
        let poses: Vec<_> = groom
            .guide_roots
            .iter()
            .map(|&id| {
                let root = &self.roots[id as usize];
                if mesh.hidden()[root.triangle as usize] {
                    return None;
                }
                frame(root, &mesh.positions, &mesh.normals, &mesh.triangles)
            })
            .collect();
        let averages: Vec<_> = sweeps
            .iter()
            .filter_map(|sweep| {
                let (sum, weight) = poses
                    .iter()
                    .zip(&groom.directions)
                    .enumerate()
                    .filter_map(|(index, (pose, direction))| {
                        let pose = (*pose)?;
                        let w = sweep.weight(index, pose.point, pose.normal, radius, true);
                        (w > 0.0).then(|| (pose.world(*direction) * w, w))
                    })
                    .fold((Vec3::ZERO, 0.0), |(sum, weight), (value, w)| (sum + value, weight + w));
                (weight > 0.0).then(|| {
                    let amount = groom_dab_amount(&sweep.segment, radius);
                    (sweep, sum / weight, amount)
                })
            })
            .collect();

        let mut changed = false;
        let guides = groom.guide_roots.iter().zip(&mut groom.directions).zip(poses);
        for (index, ((&id, direction), pose)) in guides.enumerate() {
            let Some(pose) = pose else { continue };
            let Some((target, weight)) = averages
                .iter()
                .map(|(sweep, average, amount)| {
                    (*average, *amount * sweep.weight(index, pose.point, pose.normal, radius, true))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .filter(|(_, w)| *w > 0.0)
            else {
                continue;
            };
            let influence = weight * strength.clamp(0.0, 1.0) * (1.0 - guide_mask(&self.roots[id as usize], mesh));
            let heading = direction.lerp(pose.local(target).clamp_length_max(1.0), influence);
            if heading.distance_squared(*direction) > 1e-8 {
                *direction = heading;
                changed = true;
            }
        }
        changed
    }

    /// Lean guide tips toward the nearest point along the brush path. Each
    /// guide responds to the strongest symmetry copy in a dab.
    pub fn pinch_guides(&mut self, mesh: &Mesh, sweeps: &[GroomSweep], radius: f32, strength: f32) -> bool {
        let Some(groom) = &mut self.groom else { return false };
        if !radius.is_finite() || radius <= 0.0 || strength <= 0.0 {
            return false;
        }
        let length = (self.settings.length * 0.64).max(1e-6);
        let sweeps: Vec<_> = sweeps.iter().map(|sweep| (sweep, groom_dab_amount(&sweep.segment, radius))).collect();
        let mut changed = false;
        for (index, (&id, direction)) in groom.guide_roots.iter().zip(&mut groom.directions).enumerate() {
            let root = &self.roots[id as usize];
            if mesh.hidden()[root.triangle as usize] {
                continue;
            }
            let Some(pose) = frame(root, &mesh.positions, &mesh.normals, &mesh.triangles) else { continue };
            let Some((sweep, weight)) = sweeps
                .iter()
                .map(|&(sweep, amount)| (sweep, sweep.weight(index, pose.point, pose.normal, radius, true) * amount))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .filter(|(_, weight)| *weight > 0.0)
            else {
                continue;
            };
            let target = (pose.local(guide_offset(pose.point, &sweep.segment, true)) / length).clamp_length_max(1.0);
            let influence = weight * strength.clamp(0.0, 1.0) * (1.0 - guide_mask(root, mesh));
            let heading = direction.lerp(target, influence);
            if heading.distance_squared(*direction) > 1e-8 {
                *direction = heading;
                changed = true;
            }
        }
        changed
    }

    /// Edit lengths at the roots selected by a surface or strand sweep.
    pub fn edit_lengths(
        &mut self,
        mesh: &Mesh,
        sweeps: &[GroomSweep],
        radius: f32,
        strength: f32,
        tool: LengthTool,
        target: f32,
    ) -> bool {
        if !radius.is_finite()
            || radius <= 0.0
            || !strength.is_finite()
            || strength <= 0.0
            || !target.is_finite()
            || target < 0.0
        {
            return false;
        }
        let strength = strength.min(1.0);
        let updates: Vec<_> = self
            .roots
            .par_iter()
            .enumerate()
            .filter_map(|(index, root)| {
                if mesh.hidden()[root.triangle as usize] {
                    return None;
                }
                let protection = guide_mask(root, mesh);
                if protection >= 1.0 - f32::EPSILON {
                    return None;
                }
                let tri = mesh.triangles[root.triangle as usize];
                let point = interpolate(tri, root.weights, &mesh.positions);
                let normal = interpolate(tri, root.weights, &mesh.normals).try_normalize()?;
                let weight =
                    sweeps.iter().map(|sweep| sweep.weight(index, point, normal, radius, true)).fold(0.0, f32::max);
                let influence = weight * strength * (1.0 - protection);
                if influence <= 0.0 {
                    return None;
                }
                let nominal = self.settings.strand_length(root);
                let current = self.lengths.as_ref().map_or(nominal, |lengths| lengths[index]);
                let blend = |desired| {
                    if influence >= 1.0 { desired } else { current + (desired - current) * influence }
                };
                let next = match tool {
                    LengthTool::Scissors => blend(target.min(current)),
                    LengthTool::Razor => (current - nominal * influence).max(0.0),
                    LengthTool::Extend => blend(target.max(current)),
                };
                (next != current).then_some((index, next))
            })
            .collect();
        if updates.is_empty() {
            return false;
        }
        let lengths = self
            .lengths
            .get_or_insert_with(|| self.roots.iter().map(|root| self.settings.strand_length(root)).collect());
        let lengths = Arc::make_mut(lengths);
        for (index, length) in updates {
            lengths[index] = length;
        }
        true
    }

    fn guide_heading(&self, mesh: &Mesh, groom: &Groom, index: usize) -> Vec3 {
        let direction = groom.directions[index];
        if direction == Vec2::ZERO {
            return Vec3::ZERO;
        }
        let root = &self.roots[groom.guide_roots[index] as usize];
        frame(root, &mesh.positions, &mesh.normals, &mesh.triangles).map_or(Vec3::ZERO, |pose| pose.world(direction))
    }

    fn groom_flow(&self, mesh: &Mesh, index: usize) -> Vec3 {
        let Some(groom) = &self.groom else { return Vec3::ZERO };
        let influence = groom.influences[index];
        influence
            .guides
            .into_iter()
            .zip(influence.weights)
            .map(|(guide, weight)| self.guide_heading(mesh, groom, guide as usize) * weight)
            .sum()
    }

    fn strand_matrix(
        &self,
        mesh: &Mesh,
        root: &Root,
        length: f32,
        mut flow: Vec3,
        aligned: Option<Vec3>,
    ) -> Option<Mat4> {
        let tri = mesh.triangles[root.triangle as usize];
        let mut up = interpolate(tri, root.weights, &mesh.normals).try_normalize()?;
        let tangent = up.any_orthonormal_vector();
        let bitangent = up.cross(tangent);
        let random = || seeded_heading(up, self.settings.seed, root.key);
        let mut forward =
            aligned.and_then(|heading| (heading - up * heading.dot(up)).try_normalize()).unwrap_or_else(random);
        flow -= up * flow.dot(up);
        if let Some(heading) = flow.try_normalize() {
            let lean = flow.length().min(1.0);
            forward = forward.lerp(heading, lean).normalize_or(heading);
            up = up.lerp(heading, 0.64 * lean).normalize();
            forward = (forward - up * forward.dot(up)).normalize_or(bitangent);
        }
        let right = up.cross(forward);
        Some(Mat4::from_cols(
            (right * self.settings.width).extend(0.0),
            (up * length).extend(0.0),
            (forward * length).extend(0.0),
            interpolate(tri, root.weights, &mesh.positions).extend(1.0),
        ))
    }

    /// Called after checking the topology signature. Hidden and shaved roots
    /// are kept in the coat but have no strand to draw or bake.
    pub fn strands<'a>(&'a self, mesh: &'a Mesh) -> impl Iterator<Item = Strand<'a>> {
        let settings = self.settings;
        let groom = self.groom.as_ref().filter(|g| g.is_combed());
        let guide_world: Vec<Vec3> = groom.map_or_else(Vec::new, |groom| {
            (0..groom.guide_roots.len()).map(|g| self.guide_heading(mesh, groom, g)).collect()
        });
        let styled = self.styled_locks();
        let indices = self.lock_indices(&styled);
        let lock_frames: Vec<_> = if indices.is_empty() {
            Vec::new()
        } else {
            self.locks
                .iter()
                .map(|lock| {
                    let root = &self.roots[lock.anchor as usize];
                    let pose = frame(root, &mesh.positions, &mesh.normals, &mesh.triangles)?;
                    let flow = if lock.direction == Vec2::ZERO {
                        self.groom_flow(mesh, lock.anchor as usize)
                    } else {
                        pose.world(lock.direction)
                    };
                    let aligned =
                        (!lock.points.is_empty()).then(|| seeded_heading(pose.normal, settings.seed, root.key));
                    Some((flow, aligned))
                })
                .collect()
        };
        self.roots.iter().enumerate().filter_map(move |(index, root)| {
            let length = self.lengths.as_ref().map_or_else(|| settings.strand_length(root), |lengths| lengths[index]);
            if length <= 0.0 || mesh.hidden().get(root.triangle as usize).copied()? {
                return None;
            }
            let lock = indices.get(index).copied().flatten();
            let locked = lock.and_then(|index| lock_frames[index]);
            let (flow, aligned) = locked.unwrap_or_else(|| {
                let flow = groom.map_or(Vec3::ZERO, |groom| {
                    let influence = groom.influences[index];
                    influence
                        .guides
                        .into_iter()
                        .zip(influence.weights)
                        .map(|(guide, weight)| guide_world[guide as usize] * weight)
                        .sum()
                });
                (flow, None)
            });
            let groom_root = match lock {
                None => Some(index),
                Some(lock) => (self.locks[lock].direction == Vec2::ZERO).then_some(self.locks[lock].anchor as usize),
            };
            let lock = lock.filter(|&index| styled[index] || !self.locks[index].points.is_empty());
            let points = lock.and_then(|index| self.lock_profile(index)).unwrap_or(&RIBBON_GUIDE);
            let trim = if self.lengths.is_some() && lock.is_some_and(|index| styled[index]) {
                length / settings.strand_length(root)
            } else {
                1.0
            };
            Some(Strand {
                root: index,
                transform: self.strand_matrix(mesh, root, length, flow, aligned)?,
                points,
                lock,
                trim,
                groom_root,
            })
        })
    }

    pub fn transforms(&self, mesh: &Mesh) -> Vec<Mat4> {
        self.strands(mesh).map(|strand| strand.transform).collect()
    }
}

fn seeded_heading(up: Vec3, seed: u32, key: u32) -> Vec3 {
    let spin = std::f32::consts::TAU * instances::random(seed, key, 8);
    let (sin, cos) = spin.sin_cos();
    let tangent = up.any_orthonormal_vector();
    tangent * cos + up.cross(tangent) * sin
}

fn rebind_groom(groom: &Groom, mapped: &[Option<(u32, Frame)>], samples: &[RebindSample]) -> Option<Groom> {
    let mut roots = Vec::new();
    let mut directions = Vec::new();
    let guides: Vec<_> = groom
        .guide_roots
        .iter()
        .map(|&old| {
            let (root, pose) = mapped[old as usize]?;
            let sample = samples[old as usize];
            let world = Quat::from_rotation_arc(sample.normal, pose.normal) * sample.heading;
            let direction = Vec2::new(world.dot(pose.tangent), world.dot(pose.bitangent()));
            let guide = roots.len() as u16;
            roots.push(root);
            directions.push(direction / direction.length().max(1.0));
            Some(guide)
        })
        .collect();
    if roots.is_empty() {
        return None;
    }
    let influences = groom
        .influences
        .iter()
        .zip(mapped)
        .filter_map(|(influence, root)| {
            root.as_ref()?;
            let found = influence.guides.map(|guide| guides[guide as usize]);
            let mut weights = std::array::from_fn(|i| found[i].map_or(0.0, |_| influence.weights[i]));
            let sum = weights.iter().sum::<f32>();
            if sum > 0.0 && weights != influence.weights {
                weights = weights.map(|w| w / sum);
            }
            Some(Influence { guides: found.map(|g| g.unwrap_or(0)), weights })
        })
        .collect::<Vec<_>>();
    Some(Groom { guide_roots: roots.into(), influences: influences.into(), directions })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_fur_spacing_adds_roots_past_the_instance_limit() {
        let plane = crate::primitives::plane(1, 1.0);
        let mesh = plane.to_data();
        let settings = Settings { spacing: 0.005, ..Settings::for_span(1.0) };
        let close = Coat::generate(&mesh, settings);
        let denser = Coat::generate(&mesh, Settings { spacing: 0.001, ..settings });
        assert!(close.roots.len() > instances::MAX_SCATTER_ROOTS);
        assert!(close.roots.len() < denser.roots.len());
        assert_eq!(denser.roots.len(), MAX_ROOTS);
        assert_eq!(
            instances::scatter_anchors(
                &mesh.positions,
                &mesh.triangles,
                &mesh.hidden,
                ScatterOpts { spacing: denser.settings.spacing, ..Default::default() },
            )
            .len(),
            instances::MAX_SCATTER_ROOTS,
        );
    }

    #[test]
    fn groom_brushes_keep_masked_guide_headings() {
        let mut mesh = crate::primitives::plane(16, 2.0);
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        coat.groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles);
        let start = coat.groom.as_ref().unwrap().clone();
        let sweeps = [CombSegment { from: Vec3::ZERO, to: Vec3::X * 0.15, normal: Vec3::Y }.into()];
        assert!(coat.grab_guides(&mesh, &sweeps, &start, 0.65, 1.0));
        let grabbed = coat.groom.as_ref().unwrap().clone();
        mesh.mask.fill(1.0);
        assert!(!coat.grab_guides(&mesh, &sweeps, &grabbed, 0.65, 1.0));
        assert!(!coat.smooth_guides(&mesh, &sweeps, 0.65, 1.0));
        assert!(!coat.pinch_guides(&mesh, &sweeps, 0.65, 1.0));
        assert_eq!(coat.groom.as_ref(), Some(&grabbed));
    }

    #[test]
    fn pinch_draws_guides_toward_the_sweep_on_both_sides() {
        let mesh = crate::primitives::plane(16, 2.0);
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        coat.groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles);
        let start = coat.groom.clone().unwrap();
        let sweep = CombSegment { from: -Vec3::Z * 0.45, to: Vec3::Z * 0.45, normal: Vec3::Y }.into();
        let then = std::time::Instant::now();
        assert!(coat.pinch_guides(&mesh, std::slice::from_ref(&sweep), 0.42, 1.0));
        eprintln!("Fur Pinch on {} guides: {:?}", start.guide_roots.len(), then.elapsed());
        let groom = coat.groom.as_ref().unwrap();
        assert_eq!(groom.influences, start.influences);
        assert_eq!(groom.guide_roots, start.guide_roots);
        let mut sides = [false; 2];
        for (&index, &heading) in groom.guide_roots.iter().zip(&groom.directions) {
            let root = &coat.roots[index as usize];
            let pose = frame(root, &mesh.positions, &mesh.normals, &mesh.triangles).unwrap();
            let offset = guide_offset(pose.point, &sweep.segment, true);
            if offset.length() >= 0.42 {
                assert_eq!(heading, Vec2::ZERO);
            } else if heading != Vec2::ZERO {
                assert!(pose.world(heading).dot(offset) > 0.0);
                sides[usize::from(pose.point.x > 0.0)] = true;
            }
        }
        assert_eq!(sides, [true; 2]);
    }

    #[test]
    fn length_tools_trim_shave_and_regrow_the_same_root() {
        let mut mesh = crate::primitives::plane(16, 2.0);
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        let roots = coat.roots.clone();
        let root = &roots[0];
        let point = interpolate(mesh.triangles[root.triangle as usize], root.weights, &mesh.positions);
        let sweep = [CombSegment { from: point, to: point, normal: Vec3::Y }.into()];
        let original_length = coat.settings.strand_length(root);
        let short = original_length * 0.5;
        let time = std::time::Instant::now();
        assert!(coat.edit_lengths(&mesh, &sweep, 0.15, 1.0, LengthTool::Scissors, short));
        eprintln!("Fur Scissors on {} roots: {:?}", roots.len(), time.elapsed());
        assert_eq!(coat.lengths.as_ref().unwrap()[0], short);
        coat.edit_lengths(&mesh, &sweep, 0.15, 1.0, LengthTool::Scissors, original_length);
        assert_eq!(coat.lengths.as_ref().unwrap()[0], short);
        assert!(coat.edit_lengths(&mesh, &sweep, 0.15, 1.0, LengthTool::Razor, 0.0));
        assert_eq!(coat.lengths.as_ref().unwrap()[0], 0.0);
        assert!(coat.transforms(&mesh).iter().all(|strand| strand.w_axis.truncate() != point));
        assert!(coat.edit_lengths(&mesh, &sweep, 0.15, 1.0, LengthTool::Extend, original_length * 2.0));
        assert_eq!(coat.lengths.as_ref().unwrap()[0], original_length * 2.0);
        assert_eq!(coat.roots, roots);

        let edited = coat.lengths.clone();
        mesh.mask.fill(1.0);
        assert!(!coat.edit_lengths(&mesh, &sweep, 0.15, 1.0, LengthTool::Razor, 0.0));
        mesh.mask.fill(0.0);
        mesh.set_hidden(vec![true; mesh.triangle_count()]);
        assert!(!coat.edit_lengths(&mesh, &sweep, 0.15, 1.0, LengthTool::Razor, 0.0));
        assert_eq!(coat.lengths, edited);
    }

    #[test]
    fn rebind_projects_roots_and_preserves_the_groom_across_new_triangle_frames() {
        let original = crate::primitives::plane(8, 2.0);
        let mut coat = Coat::generate(&original.to_data(), Settings::for_span(2.0));
        coat.groom = coat.bind_groom(&original.positions, &original.normals, &original.triangles);
        assert!(coat.comb(&original, -Vec3::X * 0.35, Vec3::X * 0.35, Vec3::Y, 0.35, 1.0));
        let sweep = [CombSegment { from: -Vec3::X * 0.35, to: Vec3::X * 0.35, normal: Vec3::Y }.into()];
        assert!(coat.edit_lengths(&original, &sweep, 0.35, 0.7, LengthTool::Scissors, 0.02));
        coat.remember_surface(&original);
        let before = coat.transforms(&original);

        let mut target = crate::primitives::plane(13, 2.0);
        let shift = Vec3::Y * 0.02;
        target.replace_positions(target.positions.iter().map(|&p| p + shift).collect());
        let rebound = coat.rebind(&target).unwrap();
        assert!(rebound.fits(&target));
        assert!(rebound.rebind_source.is_none());
        assert_eq!(rebound.roots.len(), coat.roots.len());
        assert_eq!(rebound.lengths, coat.lengths);
        assert!(rebound.roots.iter().zip(&*coat.roots).all(|(new, old)| new.key == old.key));
        for (old, new) in before.iter().zip(rebound.transforms(&target)) {
            assert!((old.w_axis.truncate() + shift).distance(new.w_axis.truncate()) < 1e-5);
            assert!((old.y_axis - new.y_axis).length() < 1e-5);
        }
        target.replace_positions(target.positions.iter().map(|&p| p + Vec3::Y).collect());
        assert!(coat.rebind(&target).is_none());
    }

    #[test]
    fn rebind_respects_visibility_and_the_coat_region_after_a_partial_match() {
        let mut original = crate::primitives::plane(8, 2.0);
        original.set_groups(vec![4; original.triangle_count()]);
        let settings = Settings { region: Region::Group(4), ..Settings::for_span(2.0) };
        let mut coat = Coat::generate(&original.to_data(), settings);
        coat.groom = coat.bind_groom(&original.positions, &original.normals, &original.triangles);
        coat.remember_surface(&original);

        let mut target = crate::primitives::plane(13, 2.0);
        let (groups, hidden): (Vec<_>, Vec<_>) = target
            .triangles
            .iter()
            .map(|triangle| {
                let p = triangle.iter().map(|&v| target.positions[v as usize]).sum::<Vec3>();
                (if p.x > 0.0 { 4 } else { 5 }, p.z < 0.0)
            })
            .unzip();
        target.set_groups(groups);
        target.set_hidden(hidden);
        let rebound = coat.rebind(&target).unwrap();
        assert!(rebound.roots.len() < coat.roots.len());
        assert!(rebound.roots.iter().all(|root| {
            let face = root.triangle as usize;
            !target.hidden()[face] && target.groups()[face] == 4
        }));
        assert_eq!(rebound.groom.as_ref().unwrap().influences.len(), rebound.roots.len());
        let mut inside_out = target.to_data();
        for triangle in &mut inside_out.triangles {
            triangle.swap(1, 2);
        }
        assert!(coat.rebind(&Mesh::from_data(inside_out)).is_none());
    }

    #[test]
    fn a_comb_stroke_changes_local_guides_and_keeps_root_positions() {
        let mesh = crate::primitives::plane(8, 2.0);
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        let bare = coat.transforms(&mesh);
        let groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles).unwrap();
        assert!(groom.guide_roots.len() < coat.roots.len());
        assert_eq!(groom, coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles).unwrap());
        coat.groom = Some(groom);
        assert_eq!(coat.transforms(&mesh), bare);
        assert!(coat.comb(&mesh, -Vec3::X * 0.35, Vec3::X * 0.35, Vec3::Y, 0.35, 1.0));
        let groomed = coat.transforms(&mesh);
        assert!(groomed.iter().any(|m| m.y_axis.x > 0.02));
        for (old, new) in bare.into_iter().zip(groomed) {
            assert_eq!(old.w_axis, new.w_axis);
            if old.w_axis.z.abs() > 0.95 {
                assert_eq!(old, new);
            }
        }
        let before = coat.groom.clone();
        assert!(!coat.comb(&mesh, -Vec3::X * 0.35, Vec3::X * 0.35, -Vec3::Y, 0.35, 1.0));
        assert_eq!(coat.groom, before);
    }

    #[test]
    fn seeded_roots_follow_geometry_and_respect_regions_and_visibility() {
        let mut mesh = crate::primitives::plane(8, 2.0);
        let mut data = mesh.to_data();
        data.groups.iter_mut().zip(&data.triangles).for_each(|(group, tri)| {
            *group = u32::from(tri.iter().all(|&i| data.positions[i as usize].x >= 0.0));
        });
        data.mask.iter_mut().zip(&data.positions).for_each(|(mask, p)| *mask = f32::from(u8::from(p.x >= 0.0)));
        let settings = Settings { region: Region::Group(1), ..Settings::for_span(2.0) };
        let coat = Coat::generate(&data, settings);
        assert_eq!(coat, Coat::generate(&data, settings));
        assert!(!coat.roots.is_empty());
        assert!(coat.roots.iter().all(|root| data.groups[root.triangle as usize] == 1));
        let masked = Coat::generate(&data, Settings { region: Region::Masked, ..settings });
        assert!(masked.roots.iter().all(|root| {
            data.triangles[root.triangle as usize].iter().filter(|&&i| data.mask[i as usize] == 1.0).count() >= 2
        }));
        assert!(coat.fits(&mesh));
        let original = coat.transforms(&mesh);
        let delta = Vec3::new(0.3, 0.7, -0.1);
        mesh.replace_positions(mesh.positions.iter().map(|p| *p + delta).collect());
        assert!(coat.fits(&mesh));
        for (before, after) in original.iter().zip(coat.transforms(&mesh)) {
            assert!((after.w_axis.truncate() - before.w_axis.truncate() - delta).length() < 1e-5);
        }
        mesh.set_hidden(vec![true; mesh.triangle_count()]);
        assert!(coat.transforms(&mesh).is_empty());
        assert!(!coat.fits(&crate::primitives::plane(6, 2.0)));
    }
}
