//! Smooth fourfold directions as phases so equivalent quarter turns agree
//! in the average even along curved surfaces.

use super::super::{ATTRACTOR_WEIGHT, CONSTRAINT_WEIGHT, CREASE_WEIGHT, Graph, tangent_basis};
use glam::{Quat, Vec2, Vec3};
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Frame {
    normal: Vec3,
    axes: (Vec3, Vec3),
}

impl Frame {
    fn phase(self, direction: Vec3) -> Vec2 {
        let tangent = Vec2::new(direction.dot(self.axes.0), direction.dot(self.axes.1)).normalize_or_zero();
        let square = multiply(tangent, tangent);
        multiply(square, square)
    }
}

fn multiply(a: Vec2, b: Vec2) -> Vec2 {
    Vec2::new(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x)
}

pub(in crate::auto_retopo) fn relax(
    graph: &Graph,
    orientations: &[Vec3],
    guides: &HashMap<usize, Vec3>,
    attractors: &HashMap<usize, Vec3>,
) -> Vec<Vec3> {
    let frames: Vec<_> = graph
        .normals
        .iter()
        .map(|normal| {
            let normal = normal.normalize_or(Vec3::Y);
            Frame { normal, axes: tangent_basis(normal) }
        })
        .collect();
    let mut phases: Vec<_> =
        frames.iter().zip(orientations).map(|(&frame, &direction)| frame.phase(direction)).collect();

    let mut weights = Vec::with_capacity(frames.len());
    let mut pins = Vec::with_capacity(frames.len());
    let mut links = Vec::with_capacity(frames.len());
    for (i, &frame) in frames.iter().enumerate() {
        let mut pin = Vec2::ZERO;
        let mut weight = 0.0;
        for (targets, strength) in [(guides, CONSTRAINT_WEIGHT), (attractors, ATTRACTOR_WEIGHT)] {
            if let Some(&direction) = targets.get(&i) {
                pin += frame.phase(direction) * strength;
                weight += strength;
            }
        }
        let mut crease = Vec2::ZERO;
        let mut crease_count = 0;
        let neighbors = graph.neighbors[i]
            .iter()
            .map(|&j| {
                let j = j as usize;
                let joint = [i.min(j) as u32, i.max(j) as u32];
                if graph.crease_edges.contains(&joint) {
                    crease += frame.phase(graph.positions[j] - graph.positions[i]);
                    crease_count += 1;
                }
                let other = frames[j];
                let along = Quat::from_rotation_arc(other.normal, frame.normal) * other.axes.0;
                (j, frame.phase(along))
            })
            .collect::<Vec<_>>();
        if crease_count != 0 {
            // Treat both directions on a source crease as the same axis.
            pin += (CREASE_WEIGHT / crease_count as f32) * crease;
            weight += CREASE_WEIGHT;
        }
        pins.push(pin);
        weights.push((weight + neighbors.len() as f32).max(1.0).recip());
        links.push(neighbors);
    }

    let mut next = phases.clone();
    for _ in 0..64 {
        for (i, value) in next.iter_mut().enumerate() {
            let sum: Vec2 = links[i].iter().map(|&(j, change)| multiply(change, phases[j])).sum();
            // Keep the magnitude during diffusion. Conflicting directions
            // can cancel near poles and recover from their neighbors.
            *value = phases[i].lerp((pins[i] + sum) * weights[i], 0.8);
        }
        std::mem::swap(&mut phases, &mut next);
    }
    frames
        .into_iter()
        .zip(phases)
        .zip(orientations)
        .map(|((frame, phase), &before)| {
            if phase.length_squared() <= 1e-12 {
                return before;
            }
            let (sin, cos) = (0.25 * phase.y.atan2(phase.x)).sin_cos();
            frame.axes.0 * cos + frame.axes.1 * sin
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_retopo::rosy;

    #[test]
    fn phase_relaxation_preserves_equivalent_turns_and_follows_a_guide() {
        let mesh = oxy_mesh::primitives::plane(6, 6.0);
        let graph = Graph::from_mesh(&mesh, 45.0);
        let normal = graph.normals[0];
        let frame = Frame { normal, axes: tangent_basis(normal) };
        let guide = frame.axes.0;
        let diagonal = (frame.axes.0 + frame.axes.1).normalize();
        let varied: Vec<_> = (0..graph.len()).map(|i| rosy(diagonal, normal, i % 4)).collect();
        let uniform = vec![diagonal; graph.len()];
        let handle = graph
            .positions
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.length_squared().total_cmp(&b.length_squared()))
            .unwrap()
            .0;
        let guides = HashMap::from([(handle, guide)]);
        let attractors = HashMap::new();
        let result = relax(&graph, &varied, &guides, &attractors);
        let reference = relax(&graph, &uniform, &guides, &attractors);
        for (&a, &b) in result.iter().zip(&reference) {
            assert!(frame.phase(a).distance(frame.phase(b)) < 1e-5);
        }
        assert!(frame.phase(result[handle]).dot(frame.phase(guide)) > 0.99);
    }
}
