//! Position-based cloth with stretching along edges and signed dihedral bending.
//! Compliance and accumulated multipliers follow Macklin, Müller and Chentanez,
//! XPBD (2016): https://mmacklin.com/xpbd.pdf.

use crate::{Mesh, Vec3};
use std::collections::BTreeMap;

const DT: f32 = 1.0 / 60.0;
const ITERATIONS: usize = 4;
const EPSILON: f32 = 1e-8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClothSettings {
    pub gravity: f32,
    pub stretch: f32,
    pub bend: f32,
    pub steps: u32,
}

impl Default for ClothSettings {
    fn default() -> Self {
        Self { gravity: 1.0, stretch: 0.85, bend: 0.4, steps: 32 }
    }
}

struct Stretch {
    edge: [usize; 2],
    rest: f32,
}

struct Bend {
    points: [usize; 4],
    rest: f32,
}

#[derive(Default)]
struct Edge {
    opposite: [usize; 2],
    faces: usize,
}

/// Cloth constraints on a snapshot, normalized to the longest side of its bounds.
pub struct Cloth {
    original: Vec<Vec3>,
    rest: Vec<Vec3>,
    mobility: Vec<f32>,
    inverse_mass: Vec<f32>,
    neighbors: Vec<Vec<usize>>,
    stretch: Vec<Stretch>,
    bend: Vec<Bend>,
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
            for (edge, opposite) in [([a, b], c), ([b, c], a), ([c, a], b)] {
                let item = edges.entry([edge[0].min(edge[1]), edge[0].max(edge[1])]).or_default();
                if item.faces < 2 {
                    item.opposite[item.faces] = opposite;
                }
                item.faces += 1;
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
        for (edge, item) in edges {
            let [a, b] = edge;
            neighbors[a].push(b);
            neighbors[b].push(a);
            stretch.push(Stretch { edge, rest: rest[a].distance(rest[b]) });
            if item.faces == 2 && item.opposite[0] != item.opposite[1] {
                let [c, d] = item.opposite;
                let points = [a, b, c, d];
                if let Some((angle, _)) = dihedral(points.map(|p| rest[p])) {
                    bend.push(Bend { points, rest: angle });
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

    /// Sweep moving vertices against a separate, static mesh. A small offset
    /// on the incident side keeps a resting vertex from tunneling next step.
    pub fn drape_against(
        &self,
        settings: ClothSettings,
        collider: &Mesh,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        let skin = self.scale * 0.001;
        let bounds = collider.bounds();
        let contact = |from: Vec3, to: Vec3| {
            let movement = to - from;
            let length = movement.length();
            if length <= EPSILON {
                return to;
            }
            let direction = movement / length;
            if bounds.ray_entry(from, direction.recip()).is_none_or(|entry| entry > length) {
                return to;
            }
            let Some(hit) = collider.raycast(from, direction).filter(|hit| hit.t <= length) else { return to };
            let side = if hit.normal.dot(direction) > 0.0 { -hit.normal } else { hit.normal };
            hit.point + side * skin
        };
        self.solve(settings, None, Some(&contact), cancelled)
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
        contact: Option<&dyn Fn(Vec3, Vec3) -> Vec3>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Vec<Vec3>> {
        let mut positions = self.rest.clone();
        let mut previous = self.rest.clone();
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
        let gravity = Vec3::NEG_Y * (settings.gravity.clamp(0.0, 4.0) * 9.81 * DT * DT);
        let stretch_compliance = compliance(settings.stretch, 0.025);
        let bend_compliance = compliance(settings.bend, 8.0);
        let steps = settings.steps.clamp(1, 80);
        for step in 0..steps {
            if cancelled() {
                return None;
            }
            for (v, ((p, old), &weight)) in positions.iter_mut().zip(&mut previous).zip(&weights).enumerate() {
                if weight > 0.0 {
                    let velocity = (*p - *old) * 0.98;
                    *old = *p;
                    *p += velocity + gravity * self.mobility[v];
                }
            }
            stretch_lambdas.fill(0.0);
            bend_lambdas.fill(0.0);
            for _ in 0..ITERATIONS {
                if let Some(targets) = &targets {
                    let fraction = (step + 1) as f32 / steps as f32;
                    for &(v, displacement, influence) in targets {
                        positions[v] = positions[v].lerp(self.rest[v] + displacement * fraction, influence);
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
                            length - constraint.rest,
                            stretch_compliance,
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
                            bend_compliance,
                            lambda,
                        );
                    }
                }
            }
            if let Some(contact) = contact {
                for ((p, old), &weight) in positions.iter_mut().zip(&mut previous).zip(&weights) {
                    if weight > 0.0 {
                        *p = (contact(*old * self.scale + self.center, *p * self.scale + self.center) - self.center)
                            / self.scale;
                    }
                }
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
}

struct Pull {
    seed: [u32; 3],
    center: Vec3,
    radius: f32,
    displacement: Vec3,
}

fn compliance(resistance: f32, range: f32) -> f32 {
    (1.0 - resistance.clamp(0.0, 1.0)).powi(3) * range / (DT * DT)
}

fn project<const N: usize>(
    positions: &mut [Vec3],
    weights: &[f32],
    points: [usize; N],
    gradients: [Vec3; N],
    error: f32,
    compliance: f32,
    lambda: &mut f32,
) {
    let denominator = points.iter().zip(gradients).fold(compliance, |d, (&p, g)| d + weights[p] * g.length_squared());
    if denominator > EPSILON {
        let correction = (-error - compliance * *lambda) / denominator;
        *lambda += correction;
        for (p, g) in points.into_iter().zip(gradients) {
            positions[p] += g * (weights[p] * correction);
        }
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
