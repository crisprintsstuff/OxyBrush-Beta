//! Position-based cloth with stretching along edges and signed dihedral bending.
//! Compliance and accumulated multipliers follow Macklin, Müller and Chentanez,
//! XPBD (2016): https://mmacklin.com/xpbd.pdf.

use crate::{
    Aabb, Mesh, Vec3,
    raycast::{RaycastIndex, TriangleSurface},
};
use std::{collections::BTreeMap, sync::OnceLock};

mod size;
use size::SizeConstraints;

const DT: f32 = 1.0 / 60.0;
const ITERATIONS: usize = 4;
const EPSILON: f32 = 1e-8;
// Linearized bend and size constraints are reliable near the current pose.
// Bound one projection to a fraction of the local rest span after contact.
const PROJECTION_STEP_FRACTION: f32 = 0.20;

/// Whole-piece cloth drive. Amounts range from -1 to 1. Points are in scene space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClothForce {
    Gravity,
    Inflate(f32),
    Expand(f32),
    Scale { amount: f32, pivot: Vec3 },
    Pinch { amount: f32, point: Vec3 },
}

impl ClothForce {
    fn normalized(self, center: Vec3, span: f32) -> Option<Self> {
        let amount = match self {
            Self::Gravity => return Some(Self::Gravity),
            Self::Inflate(amount) | Self::Expand(amount) | Self::Scale { amount, .. } | Self::Pinch { amount, .. } => {
                amount
            }
        };
        if !amount.is_finite() {
            return None;
        }
        let amount = amount.clamp(-1.0, 1.0);
        Some(match self {
            Self::Inflate(_) => Self::Inflate(amount),
            Self::Expand(_) => Self::Expand(amount),
            Self::Scale { pivot, .. } if pivot.is_finite() => Self::Scale { amount, pivot: (pivot - center) / span },
            Self::Pinch { point, .. } if point.is_finite() => Self::Pinch { amount, point: (point - center) / span },
            _ => return None,
        })
    }

    fn fold_seed(self) -> f32 {
        match self {
            Self::Expand(amount) | Self::Pinch { amount, .. } => amount.max(0.0),
            Self::Scale { amount, .. } => (-amount).max(0.0),
            _ => 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClothSettings {
    pub force: ClothForce,
    pub gravity: f32,
    pub stretch: f32,
    pub bend: f32,
    pub steps: u32,
    pub preserve_size: bool,
}

impl Default for ClothSettings {
    fn default() -> Self {
        Self { force: ClothForce::Gravity, gravity: 1.0, stretch: 0.85, bend: 0.4, steps: 32, preserve_size: false }
    }
}

struct Stretch {
    edge: [usize; 2],
    rest: f32,
}

struct Bend {
    points: [usize; 4],
    rest: f32,
    max_motion: f32,
}

#[derive(Default)]
struct Edge {
    opposite: [usize; 2],
    faces: usize,
    winding: i32,
}

/// Immutable collider geometry. The worker builds the ray hierarchy once
/// for all previews using this surface, without copying sculpt attributes.
pub struct Collider {
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    hidden: Vec<bool>,
    index: OnceLock<RaycastIndex>,
}

impl Collider {
    pub fn new(mesh: &Mesh) -> Self {
        Self {
            positions: mesh.positions.clone(),
            triangles: mesh.triangles.clone(),
            hidden: mesh.hidden().to_vec(),
            index: OnceLock::new(),
        }
    }

    /// Use a subdivided mesh's base geometry as a cloth collider.
    pub fn from_base_level(mesh: &Mesh, levels: &crate::multires::Multires) -> Option<Self> {
        let data = levels.base_collision_data(mesh)?;
        Some(Self { positions: data.positions, triangles: data.triangles, hidden: data.hidden, index: OnceLock::new() })
    }

    fn surface(&self) -> ContactSurface<'_> {
        let surface = TriangleSurface { positions: &self.positions, triangles: &self.triangles, hidden: &self.hidden };
        (surface, self.index.get_or_init(|| RaycastIndex::from_surface(surface)))
    }
}

type ContactSurface<'a> = (TriangleSurface<'a>, &'a RaycastIndex);

/// Cloth constraints on a snapshot, normalized to the longest side of its bounds.
pub struct Cloth {
    original: Vec<Vec3>,
    rest: Vec<Vec3>,
    mobility: Vec<f32>,
    inverse_mass: Vec<f32>,
    neighbors: Vec<Vec<usize>>,
    stretch: Vec<Stretch>,
    bend: Vec<Bend>,
    triangles: Vec<[usize; 3]>,
    open: Vec<bool>,
    size_constraints: OnceLock<SizeConstraints>,
    scale: f32,
    center: Vec3,
}

impl Cloth {
    pub fn new(mesh: &Mesh) -> Option<Self> {
        let bounds = mesh.bounds();
        let scale = bounds.extent().max_element();
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let center = bounds.center();
        let rest: Vec<_> = mesh.positions.iter().map(|p| (*p - center) / scale).collect();
        let mut edges = BTreeMap::<[usize; 2], Edge>::new();
        let mut triangles = Vec::with_capacity(mesh.triangle_count());
        let mut mass = vec![0.0; rest.len()];
        let mut hidden = vec![false; rest.len()];
        for (i, tri) in mesh.triangles.iter().enumerate() {
            let [a, b, c] = tri.map(|v| v as usize);
            if mesh.hidden().get(i).copied().unwrap_or(false) {
                for v in [a, b, c] {
                    hidden[v] = true;
                }
                continue;
            }
            let area = (rest[b] - rest[a]).cross(rest[c] - rest[a]).length() * 0.5;
            if area <= EPSILON || !area.is_finite() {
                continue;
            }
            triangles.push([a, b, c]);
            for (edge, opposite) in [([a, b], c), ([b, c], a), ([c, a], b)] {
                let item = edges.entry([edge[0].min(edge[1]), edge[0].max(edge[1])]).or_default();
                if item.faces < 2 {
                    item.opposite[item.faces] = opposite;
                }
                item.faces += 1;
                item.winding += if edge[0] < edge[1] { 1 } else { -1 };
                mass[opposite] += area / 3.0;
            }
        }
        if edges.is_empty() {
            return None;
        }
        let average_mass = mass.iter().sum::<f32>() / mass.iter().filter(|&&m| m > 0.0).count() as f32;
        let mobility: Vec<_> = mesh
            .mask
            .iter()
            .zip(&mass)
            .zip(hidden)
            .map(
                |((&mask, &mass), hidden)| {
                    if hidden || mass == 0.0 || !mask.is_finite() { 0.0 } else { (1.0 - mask).clamp(0.0, 1.0) }
                },
            )
            .collect();
        let inverse_mass = mass
            .into_iter()
            .zip(&mobility)
            .map(|(mass, &mobility)| mobility * average_mass / mass.max(average_mass * 0.1))
            .collect();
        let mut stretch = Vec::with_capacity(edges.len());
        let mut neighbors = vec![Vec::new(); rest.len()];
        let mut bend = Vec::new();
        let mut open = vec![false; rest.len()];
        for (edge, item) in edges {
            let [a, b] = edge;
            if item.faces != 2 || item.winding != 0 {
                open[a] = true;
                open[b] = true;
            }
            neighbors[a].push(b);
            neighbors[b].push(a);
            let edge_length = rest[a].distance(rest[b]);
            stretch.push(Stretch { edge, rest: edge_length });
            if item.faces == 2 && item.opposite[0] != item.opposite[1] {
                let [c, d] = item.opposite;
                let points = [a, b, c, d];
                if let Some((angle, _)) = dihedral(points.map(|p| rest[p])) {
                    bend.push(Bend { points, rest: angle, max_motion: edge_length * PROJECTION_STEP_FRACTION });
                }
            }
        }
        Some(Self {
            original: mesh.positions.clone(),
            rest,
            mobility,
            inverse_mass,
            neighbors,
            stretch,
            bend,
            triangles,
            open,
            size_constraints: OnceLock::new(),
            scale,
            center,
        })
    }

    pub fn has_pins(&self) -> bool {
        self.mobility.iter().any(|&m| m < 1.0)
    }

    pub fn can_move(&self) -> bool {
        self.mobility.iter().any(|&m| m > 0.0)
    }

    /// Start every drape from rest. Check cancellation once per fixed time step.
    pub fn drape(&self, settings: ClothSettings, cancelled: impl Fn() -> bool) -> Option<Vec<Vec3>> {
        self.solve(settings, None, None, cancelled)
    }

    /// Drape against a single static mesh.
    pub fn drape_against(
        &self,
        settings: ClothSettings,
        collider: &Mesh,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        self.drape_with_collisions(settings, &[collider], None, cancelled)
    }

    /// Drape against visible triangles and an optional scene-space Y plane.
    pub fn drape_with_collisions(
        &self,
        settings: ClothSettings,
        colliders: &[&Mesh],
        ground: Option<f32>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        let mut indexes = Vec::with_capacity(colliders.len());
        for &mesh in colliders {
            if cancelled() {
                return None;
            }
            indexes.push(RaycastIndex::new(mesh));
        }
        let surfaces: Vec<_> = colliders.iter().zip(&indexes).map(|(&mesh, index)| (mesh.into(), index)).collect();
        self.solve_with_contacts(settings, &surfaces, ground, cancelled)
    }

    /// Drape against snapshots that can be reused across slider changes.
    pub fn drape_with_colliders(
        &self,
        settings: ClothSettings,
        colliders: &[&Collider],
        ground: Option<f32>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        let mut surfaces = Vec::with_capacity(colliders.len());
        for &collider in colliders {
            if cancelled() {
                return None;
            }
            surfaces.push(collider.surface());
        }
        self.solve_with_contacts(settings, &surfaces, ground, cancelled)
    }

    fn solve_with_contacts(
        &self,
        settings: ClothSettings,
        surfaces: &[ContactSurface<'_>],
        ground: Option<f32>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        let ground = ground.filter(|y| y.is_finite());
        let mesh_bounds = surfaces.iter().fold(Aabb::EMPTY, |bounds, (_, index)| bounds.union(&index.bounds()));
        if mesh_bounds.is_empty() && ground.is_none() {
            return self.drape(settings, cancelled);
        }
        self.solve(settings, None, Some(ClothContacts { surfaces, ground, mesh_bounds }), cancelled)
    }

    /// Pull a patch while its rim and any masked vertices stay pinned.
    /// The radius, center and displacement are in world units.
    pub fn pull(
        &self,
        seed: [u32; 3],
        center: Vec3,
        radius: f32,
        displacement: Vec3,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        if !radius.is_finite()
            || radius <= 0.0
            || !center.is_finite()
            || !displacement.is_finite()
            || seed.iter().any(|&v| v as usize >= self.original.len())
        {
            return None;
        }
        if displacement == Vec3::ZERO {
            return Some(self.original.clone());
        }
        let settings = ClothSettings { gravity: 0.0, steps: 16, ..ClothSettings::default() };
        self.solve(settings, Some(Pull { seed, center, radius, displacement }), None, cancelled)
    }

    fn solve(
        &self,
        settings: ClothSettings,
        pull: Option<Pull>,
        contact: Option<ClothContacts<'_, '_>>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        let mut positions = self.rest.clone();
        let mut previous = self.rest.clone();
        let mut contact_scratch = ContactScratch::default();
        let mut stretch_lambdas = vec![0.0; self.stretch.len()];
        let mut bend_lambdas = vec![0.0; self.bend.len()];
        let mut weights = self.inverse_mass.clone();
        let targets = pull.map(|pull| {
            let mut targets = Vec::new();
            let mut visited = vec![false; weights.len()];
            let mut queue: Vec<_> = pull.seed.into_iter().map(|v| v as usize).collect();
            while let Some(v) = queue.pop() {
                if std::mem::replace(&mut visited[v], true) {
                    continue;
                }
                let t = 1.0 - self.original[v].distance(pull.center) / pull.radius;
                if t <= 0.0 {
                    continue;
                }
                let fade = t * t * (3.0 - 2.0 * t);
                let displacement = pull.displacement / self.scale * fade * self.mobility[v];
                targets.push((v, displacement, fade * 0.7));
                queue.extend(self.neighbors[v].iter().copied().filter(|&n| !visited[n]));
            }
            weights.fill(0.0);
            for &(v, _, fade) in &targets {
                weights[v] = self.inverse_mass[v] * (fade * 8.0).min(1.0);
            }
            targets.retain(|&(v, _, _)| weights[v] > 0.0);
            targets
        });
        let force = settings.force.normalized(self.center, self.scale)?;
        // Shorter steps enforce size and collision constraints closer to the
        // contact pose. Keep Steps in units of the same 1/60 s duration.
        // Macklin et al., Small Steps in Physics Simulation (2019).
        let (substeps, iterations) = if settings.preserve_size && force == ClothForce::Gravity && contact.is_some() {
            (3, 3)
        } else {
            (1, ITERATIONS)
        };
        let dt = DT / substeps as f32;
        let damping = 0.98_f32.powf(1.0 / substeps as f32);
        let gravity = if force == ClothForce::Gravity { settings.gravity.clamp(-4.0, 4.0) } else { 0.0 };
        let gravity = Vec3::NEG_Y * (gravity * 9.81 * dt * dt);
        let pressure = if let ClothForce::Inflate(amount) = force { amount * 4.0 * 9.81 * dt * dt } else { 0.0 };
        let seed = force.fold_seed();
        let seed_height = if seed > 0.0 {
            // Give a perfectly flat, compressed sheet a direction in which to buckle.
            let average_edge = self.stretch.iter().map(|edge| edge.rest).sum::<f32>() / self.stretch.len() as f32;
            seed * average_edge * 0.10
        } else {
            0.0
        };
        let mut normals =
            if pressure != 0.0 || seed_height > 0.0 { vec![Vec3::ZERO; positions.len()] } else { Vec::new() };
        // Area alone allows a triangle to become long and narrow. Keep the
        // distance constraints stiff as well, with stretch resistance still
        // determining their compliance.
        let stretch_range = if settings.preserve_size { 0.0001 } else { 0.025 };
        let stretch_compliance = compliance(settings.stretch, stretch_range, dt);
        let bend_compliance = compliance(settings.bend, 8.0, dt);
        let size = settings.preserve_size.then(|| {
            self.size_constraints
                .get_or_init(|| SizeConstraints::new(&self.rest, &self.triangles, &self.neighbors, &self.open))
        });
        let mut gradients = size.map_or_else(Vec::new, |size| size.gradient_buffer(positions.len()));
        let steps = settings.steps.clamp(1, 80) * substeps;
        for step in 0..steps {
            if cancelled() {
                return None;
            }
            let progress = (step + 1) as f32 / steps as f32;
            let rest_scale = match force {
                ClothForce::Expand(amount) => 1.0 + 0.5 * amount * progress,
                _ => 1.0,
            };
            let guide = match force {
                ClothForce::Scale { amount, pivot } if amount != 0.0 => Some((pivot, 1.0 + 0.5 * amount * progress)),
                ClothForce::Pinch { amount, point } if amount != 0.0 => Some((point, 1.0 - 0.5 * amount * progress)),
                _ => None,
            };
            let seed_height = if step == 0 { seed_height } else { 0.0 };
            if pressure != 0.0 || seed_height > 0.0 {
                face_normals(&positions, &self.triangles, &mut normals);
            }
            for (v, ((p, old), &weight)) in positions.iter_mut().zip(&mut previous).zip(&weights).enumerate() {
                if weight > 0.0 {
                    let velocity = (*p - *old) * damping;
                    *old = *p;
                    let mut acceleration = gravity;
                    if pressure != 0.0 || seed_height > 0.0 {
                        let wave =
                            if seed_height > 0.0 { self.rest[v].dot(Vec3::new(23.0, 41.0, 31.0)).sin() } else { 0.0 };
                        acceleration += normals[v].normalize_or_zero() * (pressure + seed_height * wave);
                    }
                    *p += velocity + acceleration * self.mobility[v];
                }
            }
            stretch_lambdas.fill(0.0);
            bend_lambdas.fill(0.0);
            for _ in 0..iterations {
                if let Some(targets) = &targets {
                    for &(v, displacement, influence) in targets {
                        positions[v] = positions[v].lerp(self.rest[v] + displacement * progress, influence);
                    }
                }
                if let Some((center, factor)) = guide {
                    for (v, p) in positions.iter_mut().enumerate() {
                        let target = self.rest[v] + (self.rest[v] - center) * (factor - 1.0);
                        *p = p.lerp(target, self.mobility[v] * 0.15);
                    }
                }
                for (constraint, lambda) in self.stretch.iter().zip(&mut stretch_lambdas) {
                    let [a, b] = constraint.edge;
                    if weights[a] + weights[b] == 0.0 {
                        continue;
                    }
                    let delta = positions[b] - positions[a];
                    let length = delta.length();
                    if length > EPSILON {
                        let n = delta / length;
                        project(
                            &mut positions,
                            &weights,
                            constraint.edge,
                            [-n, n],
                            length - constraint.rest * rest_scale,
                            (stretch_compliance, f32::INFINITY),
                            lambda,
                        );
                    }
                }
                for (constraint, lambda) in self.bend.iter().zip(&mut bend_lambdas) {
                    if constraint.points.iter().all(|&v| weights[v] == 0.0) {
                        continue;
                    }
                    if let Some((angle, gradients)) = dihedral(constraint.points.map(|p| positions[p])) {
                        let delta = angle - constraint.rest;
                        project(
                            &mut positions,
                            &weights,
                            constraint.points,
                            gradients,
                            delta.sin().atan2(delta.cos()),
                            (bend_compliance, constraint.max_motion),
                            lambda,
                        );
                    }
                }
                if let Some(size) = size {
                    size.project(&mut positions, &weights, &mut gradients, rest_scale);
                }
            }
            if let Some(contact) = &contact {
                self.resolve_contacts(contact, &weights, &mut positions, &mut previous, &mut contact_scratch);
            }
        }
        let result: Vec<_> = positions
            .into_iter()
            .zip(&weights)
            .zip(&self.original)
            .map(|((p, &weight), &original)| if weight == 0.0 { original } else { p * self.scale + self.center })
            .collect();
        result.iter().all(|p| p.is_finite()).then_some(result)
    }

    fn resolve_contacts(
        &self,
        contact: &ClothContacts<'_, '_>,
        weights: &[f32],
        positions: &mut [Vec3],
        previous: &mut [Vec3],
        scratch: &mut ContactScratch,
    ) {
        let clearance = self.scale * 0.001;
        let sweep = |from: Vec3, to: Vec3, motion: Option<Vec3>, ground: Option<f32>| {
            let from = from * self.scale + self.center;
            let to = to * self.scale + self.center;
            if ground.is_none()
                && (from.min(to).cmpgt(contact.mesh_bounds.max).any()
                    || from.max(to).cmplt(contact.mesh_bounds.min).any())
            {
                return None;
            }
            let hit = slide_contact(from, to, contact.surfaces, ground, clearance, motion.map(|v| v * self.scale))?;
            Some(Contact { position: (hit.position - self.center) / self.scale, motion: hit.motion / self.scale })
        };

        if !contact.mesh_bounds.is_empty() {
            scratch.starts.clear();
            scratch.starts.extend_from_slice(previous);
        }
        for ((p, old), &weight) in positions.iter_mut().zip(previous.iter_mut()).zip(weights) {
            if weight > 0.0
                && let Some(hit) = sweep(*old, *p, None, contact.ground)
            {
                *p = hit.position;
                // Positional separation from a collider is not momentum.
                *old = *p - hit.motion;
            }
        }
        if contact.mesh_bounds.is_empty() {
            return;
        }

        // Gather edge and face contacts from the same vertex-corrected
        // positions. Applying them immediately lets one sample's correction
        // create another sweep across the same collider in this step.
        scratch.corrections.clear();
        scratch.corrections.resize(positions.len(), SampleCorrection::default());
        let sweep_sample = |from, to, motion| sweep(from, to, Some(motion), None);
        for edge in &self.stretch {
            resolve_sample(
                edge.edge,
                weights,
                &scratch.starts,
                positions,
                previous,
                &mut scratch.corrections,
                &sweep_sample,
            );
        }
        for &face in &self.triangles {
            resolve_sample(
                face,
                weights,
                &scratch.starts,
                positions,
                previous,
                &mut scratch.corrections,
                &sweep_sample,
            );
        }

        // Average overlapping sample corrections so the impulse cannot grow
        // with the number of neighboring contacts. Sweep each corrected
        // vertex again because the correction may encounter another surface.
        for ((p, old), correction) in positions.iter_mut().zip(previous).zip(&scratch.corrections) {
            if correction.count == 0 {
                continue;
            }
            let from = *p;
            let scale = (correction.count as f32).recip();
            *p += correction.position * scale;
            *old += correction.previous * scale;
            if *p != from
                && let Some(hit) = sweep(from, *p, Some(*p - *old), contact.ground)
            {
                *p = hit.position;
                *old = *p - hit.motion;
            }
        }
    }
}

struct ClothContacts<'a, 'data> {
    surfaces: &'a [ContactSurface<'data>],
    ground: Option<f32>,
    mesh_bounds: Aabb,
}

#[derive(Default)]
struct ContactScratch {
    starts: Vec<Vec3>,
    corrections: Vec<SampleCorrection>,
}

#[derive(Clone, Copy, Default)]
struct SampleCorrection {
    position: Vec3,
    previous: Vec3,
    count: u32,
}

/// Gather an edge or triangle contact using the cloth's inverse masses,
/// so only movable vertices receive corrections.
fn resolve_sample<const N: usize>(
    vertices: [usize; N],
    weights: &[f32],
    starts: &[Vec3],
    positions: &[Vec3],
    previous: &[Vec3],
    corrections: &mut [SampleCorrection],
    sweep: &impl Fn(Vec3, Vec3, Vec3) -> Option<Contact>,
) {
    let total = vertices.iter().map(|&v| weights[v]).sum::<f32>();
    if total == 0.0 {
        return;
    }
    let average = |points: &[Vec3]| vertices.iter().map(|&v| points[v]).sum::<Vec3>() / N as f32;
    let to = average(positions);
    let motion = to - average(previous);
    let Some(hit) = sweep(average(starts), to, motion) else {
        return;
    };
    let offset = hit.position - to;
    let previous_offset = offset + motion - hit.motion;
    for v in vertices {
        let share = N as f32 * weights[v] / total;
        if share > 0.0 {
            let correction = &mut corrections[v];
            correction.position += offset * share;
            correction.previous += previous_offset * share;
            correction.count += 1;
        }
    }
}

/// Area-weighted directions from the visible cloth faces at the current step.
fn face_normals(positions: &[Vec3], triangles: &[[usize; 3]], normals: &mut [Vec3]) {
    normals.fill(Vec3::ZERO);
    for &face in triangles {
        let [a, b, c] = face.map(|v| positions[v]);
        let normal = (b - a).cross(c - a);
        for v in face {
            normals[v] += normal;
        }
    }
}

struct Contact {
    position: Vec3,
    motion: Vec3,
}

/// Resolve the nearest contact along the move, then spend the remaining
/// tangential motion on the surface. Repeat to catch corners between pieces.
fn slide_contact(
    mut from: Vec3,
    mut to: Vec3,
    surfaces: &[ContactSurface<'_>],
    ground: Option<f32>,
    clearance: f32,
    motion: Option<Vec3>,
) -> Option<Contact> {
    let above_ground = |mut point: Vec3| {
        if let Some(y) = ground {
            point.y = point.y.max(y + clearance);
        }
        point
    };
    let start = above_ground(from);
    let mut corrected = start != from;
    from = start;
    let mut motion = motion.unwrap_or(to - from);
    for _ in 0..3 {
        let delta = to - from;
        let length = delta.length();
        if length <= EPSILON {
            return corrected.then_some(Contact { position: from, motion });
        }
        let direction = delta / length;
        let mut contact = ground.filter(|&y| to.y < y).map(|y| ((y - from.y) / direction.y, Vec3::Y));
        for &(surface, index) in surfaces {
            let reach = contact.map_or(length, |(distance, _)| distance);
            if let Some(hit) = index.first_on_segment(surface, from, direction, reach) {
                let normal = if hit.normal.dot(direction) > 0.0 { -hit.normal } else { hit.normal };
                contact = Some((hit.t, normal));
            }
        }
        let Some((distance, normal)) = contact else {
            return corrected.then_some(Contact { position: to, motion });
        };
        corrected = true;
        motion -= normal * motion.dot(normal).min(0.0);
        let point = from + direction * distance;
        let remaining = to - point;
        from = above_ground(point + normal * clearance);
        to = from + remaining - normal * remaining.dot(normal).min(0.0);
    }
    Some(Contact { position: from, motion })
}

struct Pull {
    seed: [u32; 3],
    center: Vec3,
    radius: f32,
    displacement: Vec3,
}

fn compliance(resistance: f32, range: f32, dt: f32) -> f32 {
    (1.0 - resistance.clamp(0.0, 1.0)).powi(3) * range / (dt * dt)
}

fn project<const N: usize>(
    positions: &mut [Vec3],
    weights: &[f32],
    points: [usize; N],
    gradients: [Vec3; N],
    error: f32,
    (compliance, max_motion): (f32, f32),
    lambda: &mut f32,
) {
    let mut denominator = compliance;
    let mut largest: f32 = 0.0;
    for (&p, g) in points.iter().zip(gradients) {
        let weight = weights[p];
        let gradient_sq = g.length_squared();
        denominator += weight * gradient_sq;
        largest = largest.max(weight * weight * gradient_sq);
    }
    if denominator > EPSILON {
        let correction = limit_motion((-error - compliance * *lambda) / denominator, largest, max_motion);
        *lambda += correction;
        for (p, g) in points.into_iter().zip(gradients) {
            positions[p] += g * (weights[p] * correction);
        }
    }
}

fn limit_motion(correction: f32, largest_weighted_gradient_sq: f32, max_motion: f32) -> f32 {
    if correction * correction * largest_weighted_gradient_sq > max_motion * max_motion {
        correction.signum() * max_motion / largest_weighted_gradient_sq.sqrt()
    } else {
        correction
    }
}

/// Signed hinge angle and its derivatives with respect to the shared edge and opposite vertices.
fn dihedral([a, b, c, d]: [Vec3; 4]) -> Option<(f32, [Vec3; 4])> {
    let edge = b - a;
    let n = edge.cross(c - a);
    let m = (d - a).cross(edge);
    let length = edge.length();
    let n_len = n.length();
    let m_len = m.length();
    if length <= EPSILON || n_len <= EPSILON || m_len <= EPSILON {
        return None;
    }
    let n = n / n_len;
    let m = m / m_len;
    let angle = (edge / length).dot(n.cross(m)).atan2(n.dot(m));
    let c_gradient = -n * (length / n_len);
    let d_gradient = -m * (length / m_len);
    let c_along = (c - a).dot(edge) / (length * length);
    let d_along = (d - a).dot(edge) / (length * length);
    let b_gradient = -c_gradient * c_along - d_gradient * d_along;
    let a_gradient = -b_gradient - c_gradient - d_gradient;
    Some((angle, [a_gradient, b_gradient, c_gradient, d_gradient]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(scale: f32) -> Mesh {
        // A horizontal grid with its left edge fixed, leaving room to sag.
        let mut mesh = crate::primitives::plane(8, scale);
        for (p, mask) in mesh.positions.iter().zip(&mut mesh.mask) {
            if p.x < -scale * 0.49 {
                *mask = 1.0;
            }
        }
        mesh
    }

    #[test]
    fn drape_repeats_at_different_scales_and_preserves_pins() {
        let a = sheet(1.0);
        let b = sheet(10.0);
        let cloth = Cloth::new(&a).unwrap();
        let first = cloth.drape(ClothSettings::default(), || false).unwrap();
        assert_eq!(cloth.drape(ClothSettings::default(), || false).unwrap(), first);
        let larger = Cloth::new(&b).unwrap().drape(ClothSettings::default(), || false).unwrap();
        assert!(first.iter().zip(&a.positions).any(|(p, q)| p.y < q.y - 0.05));
        for (v, (p, q)) in first.iter().zip(&a.positions).enumerate() {
            if a.mask[v] == 1.0 {
                assert_eq!(p, q);
            }
            assert!(p.distance(larger[v] / 10.0) < 1e-4);
        }
        assert!(cloth.drape(ClothSettings::default(), || true).is_none());
    }

    #[test]
    fn hidden_faces_pin_their_boundary_and_a_pull_pins_the_rim() {
        let mut mesh = sheet(1.0);
        let mut hidden = vec![false; mesh.triangle_count()];
        hidden[0] = true;
        mesh.set_hidden(hidden);
        let cloth = Cloth::new(&mesh).unwrap();
        let result = cloth.drape(ClothSettings::default(), || false).unwrap();
        for &v in &mesh.triangles[0] {
            assert_eq!(result[v as usize], mesh.positions[v as usize]);
        }
        let hit = mesh.raycast(Vec3::Y, Vec3::NEG_Y).unwrap();
        let seed = mesh.triangles[hit.triangle as usize];
        let result = cloth.pull(seed, hit.point, 0.4, Vec3::Y * 0.3, || false).unwrap();
        for (p, original) in result.iter().zip(&mesh.positions) {
            if original.length() >= 0.4 {
                assert_eq!(p, original);
            }
        }
        assert!(result.iter().any(|p| p.y > 0.05));
    }

    #[test]
    fn moving_vertices_stop_at_a_separate_collider() {
        let mesh = sheet(1.0);
        let mut floor = crate::primitives::plane(2, 3.0);
        floor.replace_positions(floor.positions.iter().map(|&p| p - Vec3::Y * 0.12).collect());
        let cloth = Cloth::new(&mesh).unwrap();
        let settings = ClothSettings { steps: 55, ..ClothSettings::default() };
        let cleared = cloth.drape(settings, || false).unwrap();
        let hit = cloth.drape_against(settings, &floor, || false).unwrap();
        assert!(cleared.iter().any(|p| p.y < -0.2));
        assert!(hit.iter().all(|p| p.y >= -0.121));
        assert!(hit.iter().any(|p| p.y < -0.115));
    }

    #[test]
    fn cloth_edges_and_faces_catch_on_a_collider_between_vertices() {
        let mesh = Mesh::from_data(crate::MeshData {
            positions: vec![Vec3::new(-0.5, 0.04, -0.5), Vec3::new(-0.5, 0.04, 0.5), Vec3::new(0.5, 0.04, -0.5)],
            triangles: vec![[0, 1, 2]],
            ..Default::default()
        });
        let cloth = Cloth::new(&mesh).unwrap();
        let settings = ClothSettings { steps: 6, ..Default::default() };
        let free = cloth.drape(settings, || false).unwrap();
        assert!(free.iter().all(|p| p.y < -0.01));

        for indices in [&[0, 1][..], &[0, 1, 2]] {
            let center = indices.iter().map(|&v| mesh.positions[v]).sum::<Vec3>() / indices.len() as f32;
            let mut square = crate::primitives::plane(1, 0.08);
            square.replace_positions(square.positions.iter().map(|&p| p + center.with_y(0.02)).collect());
            let caught = cloth.drape_against(settings, &square, || false).unwrap();
            let sample = indices.iter().map(|&v| caught[v]).sum::<Vec3>() / indices.len() as f32;
            assert!(sample.y >= 0.019, "cloth sample {indices:?} passed through: {sample:?}");

            square.set_hidden(vec![true; square.triangle_count()]);
            assert_eq!(cloth.drape_against(settings, &square, || false).unwrap(), free);
        }
    }

    #[test]
    fn collision_uses_the_edited_surface_and_slides_along_the_first_hit() {
        let lower = crate::primitives::plane(2, 2.0);
        let mut edited = crate::primitives::plane(8, 2.0);
        edited.replace_positions(
            edited.positions.iter().map(|&p| Vec3::new(p.x, if p.x < 0.0 { 0.8 } else { 0.3 }, p.z)).collect(),
        );
        let indexes = [RaycastIndex::new(&lower), RaycastIndex::new(&edited)];
        let surfaces = [((&lower).into(), &indexes[0]), ((&edited).into(), &indexes[1])];
        let from = Vec3::new(-0.65, 1.0, -0.2);
        let to = Vec3::new(-0.45, -0.1, 0.2);
        let hit = slide_contact(from, to, &surfaces, Some(-0.2), 0.001, None).unwrap();
        assert!(hit.position.abs_diff_eq(Vec3::new(to.x, 0.801, to.z), 1e-5));
        assert!(hit.motion.abs_diff_eq(Vec3::new(to.x - from.x, 0.0, to.z - from.z), 1e-5));

        let low_hit = slide_contact(Vec3::new(0.5, 1.0, 0.0), Vec3::new(0.5, -0.1, 0.0), &surfaces, None, 0.001, None)
            .unwrap()
            .position;
        assert!((low_hit.y - 0.301).abs() < 1e-5, "{low_hit:?}");

        edited.set_hidden(vec![true; edited.triangle_count()]);
        let indexes = [RaycastIndex::new(&lower), RaycastIndex::new(&edited)];
        let surfaces = [((&lower).into(), &indexes[0]), ((&edited).into(), &indexes[1])];
        let hidden_hit = slide_contact(from, to, &surfaces, None, 0.001, None).unwrap().position;
        assert!((hidden_hit.y - 0.001).abs() < 1e-5, "{hidden_hit:?}");
    }

    #[test]
    fn grazing_sphere_sweep_catches_a_shared_edge_with_ground_enabled() {
        let sphere = crate::primitives::icosphere(5, 1.0);
        let index = RaycastIndex::new(&sphere);
        let surfaces = [((&sphere).into(), &index)];
        // The first missed contact from a dense sheet draping over this
        // sphere. In single precision both adjacent faces reject the hit.
        let from = Vec3::new(-0.5551624, 0.18511909, 0.81171274);
        let to = Vec3::new(-0.5564759, 0.15315336, 0.8159273);
        for ground in [-1.16, -1.30] {
            let hit = slide_contact(from, to, &surfaces, Some(ground), 0.002, None).expect("sphere contact");
            assert!(hit.position.length() >= 1.0, "{:?}", hit.position);
        }
    }

    #[test]
    fn separate_pieces_and_the_ground_support_the_same_drape() {
        let positions = [-1.0, 0.0, 1.0]
            .into_iter()
            .flat_map(|x| [Vec3::new(x - 0.1, 1.0, -0.1), Vec3::new(x, 1.0, 0.1), Vec3::new(x + 0.1, 1.0, -0.1)])
            .collect();
        let mesh = Mesh::from_data(crate::MeshData {
            positions,
            triangles: vec![[0, 1, 2], [3, 4, 5], [6, 7, 8]],
            ..Default::default()
        });
        let platform = |offset: Vec3| {
            let mut p = crate::primitives::plane(2, 0.6);
            p.replace_positions(p.positions.iter().map(|v| *v + offset).collect());
            p
        };
        let a = platform(Vec3::new(-1.0, 0.6, 0.0));
        let b = platform(Vec3::new(0.0, 0.3, 0.0));
        let cloth = Cloth::new(&mesh).unwrap();
        let settings = ClothSettings { steps: 55, ..ClothSettings::default() };
        let result = cloth.drape_with_collisions(settings, &[&a, &b], Some(0.1), || false).unwrap();
        let reverse = cloth.drape_with_collisions(settings, &[&b, &a], Some(0.1), || false).unwrap();
        assert_eq!(result, reverse);
        for p in result {
            let expected = if p.x < -0.5 {
                0.6
            } else if p.x < 0.5 {
                0.3
            } else {
                0.1
            };
            assert!((p.y - expected).abs() < 0.004, "{p:?} expected {expected}");
        }
    }

    #[test]
    fn preserve_size_reduces_area_drift_over_an_edited_support() {
        let mut cloth_mesh = crate::primitives::plane(24, 1.6);
        cloth_mesh.replace_positions(cloth_mesh.positions.iter().map(|p| *p + Vec3::Y * 0.65).collect());
        cloth_mesh.mask[0] = 1.0;
        let mut support = crate::primitives::plane(10, 0.7);
        support.replace_positions(
            support.positions.iter().map(|p| Vec3::new(p.x, if p.z < 0.0 { 0.42 } else { 0.22 }, p.z)).collect(),
        );
        let cloth = Cloth::new(&cloth_mesh).unwrap();
        let settings = ClothSettings { steps: 48, ..ClothSettings::default() };
        let regular = cloth.drape_with_collisions(settings, &[&support], Some(0.0), || false).unwrap();
        let preserve = ClothSettings { preserve_size: true, ..settings };
        let retained = cloth.drape_with_collisions(preserve, &[&support], Some(0.0), || false).unwrap();
        let area_error = |positions: &[Vec3]| {
            cloth_mesh
                .triangles
                .iter()
                .map(|face| {
                    let area = |points: &[Vec3]| {
                        let [a, b, c] = face.map(|v| points[v as usize]);
                        (b - a).cross(c - a).length() * 0.5
                    };
                    (area(positions) - area(&cloth_mesh.positions)).abs()
                })
                .sum::<f32>()
                / cloth_mesh.surface_area()
        };
        let before = area_error(&regular);
        let after = area_error(&retained);
        assert!(after < before * 0.65, "local area drift: {before} -> {after}");
        assert_eq!(retained[0], cloth_mesh.positions[0]);
        assert!(retained.iter().all(|p| p.y >= -1e-5));
        assert!(retained.iter().any(|p| p.y < 0.01));
        assert_eq!(retained, cloth.drape_with_collisions(preserve, &[&support], Some(0.0), || false).unwrap());
    }

    #[test]
    fn preserve_size_keeps_enclosed_volume_as_cloth_hits_the_ground() {
        let mut mesh = crate::primitives::icosphere(2, 0.5);
        mesh.replace_positions(mesh.positions.iter().map(|p| *p + Vec3::Y * 0.8).collect());
        let rest_volume = mesh.signed_volume();
        let cloth = Cloth::new(&mesh).unwrap();
        let settings = ClothSettings { steps: 48, ..ClothSettings::default() };
        let error = |preserve_size| {
            let positions = cloth
                .drape_with_collisions(ClothSettings { preserve_size, ..settings }, &[], Some(0.0), || false)
                .unwrap();
            assert!(positions.iter().all(|p| p.y >= -1e-5));
            assert!(positions.iter().any(|p| p.y < 0.01));
            let mut deformed = mesh.clone();
            deformed.replace_positions(positions);
            ((deformed.signed_volume() - rest_volume) / rest_volume).abs()
        };
        let before = error(false);
        let after = error(true);
        assert!(after < 0.04 && after < before * 0.5, "relative volume drift: {before} -> {after}");
    }

    #[test]
    fn stiff_size_preserving_cloth_stays_bounded_with_two_colliders_and_ground() {
        let translated = |mut mesh: Mesh, offset: Vec3| {
            mesh.replace_positions(mesh.positions.iter().map(|p| *p + offset).collect());
            mesh
        };
        let left = translated(crate::primitives::cube(3, 0.55), Vec3::new(-0.28, 0.22, 0.11));
        let right = translated(crate::primitives::icosphere(2, 0.32), Vec3::new(0.39, 0.2, -0.15));
        let settings = ClothSettings {
            gravity: 0.55,
            stretch: 1.0,
            bend: 0.94,
            steps: 80,
            preserve_size: true,
            ..Default::default()
        };
        let shell = crate::primitives::icosphere(4, 0.6);
        let sheet = translated(crate::primitives::plane(48, 1.8), Vec3::Y * 0.92);
        for mesh in [shell, sheet] {
            let cloth = Cloth::new(&mesh).unwrap();
            let draped = cloth.drape_with_collisions(settings, &[&left, &right], Some(0.0), || false).unwrap();
            assert!(draped.iter().all(|p| p.y >= -1e-5));
            let max_stretch = cloth
                .stretch
                .iter()
                .map(|edge| {
                    let [a, b] = edge.edge;
                    draped[a].distance(draped[b]) / (edge.rest * cloth.scale)
                })
                .fold(0.0, f32::max);
            assert!(max_stretch < 5.0, "maximum stretch: {max_stretch}");
            assert!(draped.iter().zip(&mesh.positions).any(|(a, b)| a.distance(*b) > 0.05));
        }
    }

    #[test]
    fn dense_sheet_contact_stays_bounded_at_nearby_ground_heights() {
        let mut mesh = crate::primitives::plane(100, 6.0);
        mesh.replace_positions(mesh.positions.iter().map(|&p| p + Vec3::Y * 1.2306762).collect());
        let sphere = Collider::new(&crate::primitives::icosphere(6, 1.0));
        let cloth = Cloth::new(&mesh).unwrap();
        let solve = |settings, ground| cloth.drape_with_colliders(settings, &[&sphere], ground, || false).unwrap();
        let max_stretch = |positions: &[Vec3]| {
            cloth
                .stretch
                .iter()
                .map(|edge| {
                    let [a, b] = edge.edge;
                    positions[a].distance(positions[b]) / (edge.rest * cloth.scale)
                })
                .fold(0.0, f32::max)
        };
        let settings = ClothSettings::default();
        for floor in [None, Some(-1.16), Some(-1.30)] {
            let points = solve(settings, floor);
            let stretch = max_stretch(&points);
            assert!(stretch < 3.0, "collider spikes at {floor:?}: {stretch:.2}x");
            assert!(points.iter().all(|p| p.length() >= 0.99));
            if let Some(y) = floor {
                assert!(points.iter().all(|p| p.y >= y - 1e-5));
            }
        }

        let preserve = ClothSettings { gravity: 0.5, preserve_size: true, ..settings };
        let area = |positions: &[Vec3]| {
            mesh.triangles
                .iter()
                .map(|t| {
                    let [a, b, c] = t.map(|v| positions[v as usize]);
                    (b - a).cross(c - a).length() * 0.5
                })
                .sum::<f32>()
        };
        let rest_area = area(&mesh.positions);
        let high = solve(preserve, Some(-1.16));
        let low = solve(preserve, Some(-1.30));
        for points in [&high, &low] {
            let ratio = area(points) / rest_area;
            assert!((0.89..1.11).contains(&ratio), "preserved area ratio {ratio:.3}");
            let stretch = max_stretch(points);
            assert!(stretch < 2.8, "preserved edge stretch {stretch:.2}x");
            assert!(points.iter().all(|p| p.length() >= 0.99));
            assert!(points.iter().any(|p| p.y > 0.95));
        }
        assert_eq!(high, solve(preserve, Some(-1.16)));
    }

    #[test]
    fn negative_gravity_lifts_and_negative_pressure_deflates() {
        let mesh = crate::primitives::icosphere(2, 0.5);
        let cloth = Cloth::new(&mesh).unwrap();
        let settings = ClothSettings { steps: 18, ..Default::default() };
        let centroid_height = |points: &[Vec3]| points.iter().map(|p| p.y).sum::<f32>() / points.len() as f32;
        let average_radius = |points: &[Vec3]| points.iter().map(|p| p.length()).sum::<f32>() / points.len() as f32;
        for sign in [-1.0, 1.0] {
            let gravity = cloth.drape(ClothSettings { gravity: sign, ..settings }, || false).unwrap();
            assert!(sign * (centroid_height(&gravity) - centroid_height(&mesh.positions)) < -0.05);
            let inflate =
                cloth.drape(ClothSettings { force: ClothForce::Inflate(sign), ..settings }, || false).unwrap();
            let radius_change = average_radius(&inflate) - average_radius(&mesh.positions);
            assert!(sign * radius_change > 0.015, "pressure {sign}: radius changed by {radius_change}");
        }
    }

    #[test]
    fn expand_reverses_rest_size_with_preserve_size_enabled() {
        let mesh = crate::primitives::plane(8, 1.0);
        let cloth = Cloth::new(&mesh).unwrap();
        let area = |points: &[Vec3]| {
            mesh.triangles
                .iter()
                .map(|tri| {
                    let [a, b, c] = tri.map(|v| points[v as usize]);
                    (b - a).cross(c - a).length() * 0.5
                })
                .sum::<f32>()
        };
        let settings = ClothSettings { force: ClothForce::Expand(0.8), preserve_size: true, ..Default::default() };
        let expanded = cloth.drape(settings, || false).unwrap();
        assert!(area(&expanded) > 1.5 * area(&mesh.positions));
        let contracted = cloth.drape(ClothSettings { force: ClothForce::Expand(-0.8), ..settings }, || false).unwrap();
        assert!(area(&contracted) < 0.6 * area(&mesh.positions));
        assert_eq!(expanded, cloth.drape(settings, || false).unwrap());
    }

    #[test]
    fn scale_and_pinch_reverse_their_guides_and_keep_pins() {
        let mesh = sheet(1.0);
        let cloth = Cloth::new(&mesh).unwrap();
        let pivot = Vec3::new(-0.5, 0.0, 0.0);
        let mean_x = |points: &[Vec3]| points.iter().map(|p| p.x).sum::<f32>() / points.len() as f32;
        for sign in [-1.0, 1.0] {
            let drives = [
                (ClothForce::Scale { amount: sign, pivot }, sign),
                (ClothForce::Pinch { amount: sign, point: pivot }, -sign),
            ];
            for (force, sign) in drives {
                let result = cloth.drape(ClothSettings { force, ..Default::default() }, || false).unwrap();
                assert!(sign * (mean_x(&result) - mean_x(&mesh.positions)) > 0.02, "{force:?}");
                assert!(
                    result
                        .iter()
                        .zip(&mesh.positions)
                        .zip(&mesh.mask)
                        .all(|((moved, rest), &mask)| mask < 1.0 || moved == rest)
                );
            }
        }
    }

    #[test]
    fn a_dense_collider_snapshot_reuses_its_index_and_matches_the_live_surface() {
        let cloth = Cloth::new(&sheet(1.0)).unwrap();
        let mut dense = crate::primitives::plane(80, 2.0);
        dense.replace_positions(dense.positions.iter().map(|&p| p - Vec3::Y * 0.1).collect());
        let settings = ClothSettings { steps: 28, ..ClothSettings::default() };
        let collider = Collider::new(&dense);
        assert!(collider.index.get().is_none());
        let first = cloth.drape_with_colliders(settings, &[&collider], None, || false).unwrap();
        let index = collider.index.get().unwrap();
        assert_eq!(first, cloth.drape_against(settings, &dense, || false).unwrap());
        let next = ClothSettings { steps: 29, ..settings };
        assert!(cloth.drape_with_colliders(next, &[&collider], None, || false).is_some());
        assert!(std::ptr::eq(index, collider.index.get().unwrap()));
    }

    #[test]
    fn hinge_gradients_match_finite_differences() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::new(0.3, 0.8, 0.5), Vec3::new(0.7, -0.8, 0.6)];
        let (_, gradients) = dihedral(points).unwrap();
        for v in 0..4 {
            for axis in 0..3 {
                let mut plus = points;
                let mut minus = points;
                plus[v][axis] += 0.001;
                minus[v][axis] -= 0.001;
                let numeric = (dihedral(plus).unwrap().0 - dihedral(minus).unwrap().0) / 0.002;
                assert!((numeric - gradients[v][axis]).abs() < 1e-3);
            }
        }
    }
}
