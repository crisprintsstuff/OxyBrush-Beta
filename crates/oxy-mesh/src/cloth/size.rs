use super::{EPSILON, PROJECTION_STEP_FRACTION, Vec3, limit_motion, project};

pub(super) struct SizeConstraints {
    areas: Vec<([usize; 3], f32, f32)>,
    volumes: Vec<Volume>,
}

struct Volume {
    vertices: Vec<usize>,
    faces: Vec<[usize; 3]>,
    rest: f32,
    max_motion: f32,
}

impl SizeConstraints {
    pub(super) fn new(rest: &[Vec3], triangles: &[[usize; 3]], neighbors: &[Vec<usize>], open: &[bool]) -> Self {
        let areas = triangles
            .iter()
            .map(|&face| {
                let rest = area_vector(face.map(|v| rest[v])).length();
                (face, rest, rest.sqrt() * PROJECTION_STEP_FRACTION)
            })
            .collect();
        let mut component = vec![usize::MAX; rest.len()];
        let mut islands: Vec<_> = Vec::new();
        for (seed, adjacent) in neighbors.iter().enumerate() {
            if adjacent.is_empty() || component[seed] != usize::MAX {
                continue;
            }
            let id = islands.len();
            let mut vertices = vec![seed];
            component[seed] = id;
            let mut cursor = 0;
            while let Some(&v) = vertices.get(cursor) {
                for &next in &neighbors[v] {
                    if component[next] == usize::MAX {
                        component[next] = id;
                        vertices.push(next);
                    }
                }
                cursor += 1;
            }
            let closed = vertices.iter().all(|&v| !open[v]);
            islands.push((closed, Volume { vertices, faces: Vec::new(), rest: 0.0, max_motion: 0.0 }));
        }
        for &face in triangles {
            let (closed, volume) = &mut islands[component[face[0]]];
            if *closed {
                volume.faces.push(face);
            }
        }
        let volumes = islands
            .into_iter()
            .filter_map(|(closed, mut shell)| {
                if !closed {
                    return None;
                }
                let origin = rest[shell.vertices[0]];
                shell.rest = shell.faces.iter().map(|face| six_times_volume(face.map(|v| rest[v] - origin))).sum();
                let area: f32 = shell.faces.iter().map(|face| area_vector(face.map(|v| rest[v])).length()).sum();
                shell.max_motion = (area / shell.faces.len() as f32).sqrt() * PROJECTION_STEP_FRACTION;
                (shell.rest.is_finite() && shell.rest != 0.0).then_some(shell)
            })
            .collect();
        Self { areas, volumes }
    }

    pub(super) fn gradient_buffer(&self, vertices: usize) -> Vec<Vec3> {
        if self.volumes.is_empty() { Vec::new() } else { vec![Vec3::ZERO; vertices] }
    }

    pub(super) fn project(&self, positions: &mut [Vec3], weights: &[f32], gradients: &mut [Vec3], rest_scale: f32) {
        let area_scale = rest_scale * rest_scale;
        for &(face, rest, max_motion) in &self.areas {
            let [a, b, c] = face.map(|v| positions[v]);
            let normal = area_vector([a, b, c]);
            let area = normal.length();
            if area > EPSILON {
                let n = normal / area;
                let derivatives = [(b - c).cross(n), (c - a).cross(n), (a - b).cross(n)];
                project(positions, weights, face, derivatives, area - rest * area_scale, (0.0, max_motion), &mut 0.0);
            }
        }
        for shell in &self.volumes {
            shell.project(positions, weights, gradients, area_scale * rest_scale);
        }
    }
}

impl Volume {
    // PBD (Müller et al., 2007, §4.4), at unity pressure. The signed sum is six
    // times the volume. Subtracting a local origin reduces cancellation. The
    // derivative of that origin cancels over a closed, oriented surface.
    fn project(&self, positions: &mut [Vec3], weights: &[f32], gradients: &mut [Vec3], volume_scale: f32) {
        for &v in &self.vertices {
            gradients[v] = Vec3::ZERO;
        }
        let origin = positions[self.vertices[0]];
        let mut volume = 0.0;
        for &[i, j, k] in &self.faces {
            let [a, b, c] = [i, j, k].map(|v| positions[v] - origin);
            let bc = b.cross(c);
            volume += a.dot(bc);
            gradients[i] += bc;
            gradients[j] += c.cross(a);
            gradients[k] += a.cross(b);
        }
        let mut denominator = 0.0;
        let mut largest: f32 = 0.0;
        for &v in &self.vertices {
            let weight = weights[v];
            let gradient_sq = gradients[v].length_squared();
            denominator += weight * gradient_sq;
            largest = largest.max(weight * weight * gradient_sq);
        }
        let correction = limit_motion((self.rest * volume_scale - volume) / denominator, largest, self.max_motion);
        if correction.is_finite() {
            for &v in &self.vertices {
                positions[v] += gradients[v] * (weights[v] * correction);
            }
        }
    }
}

fn six_times_volume([a, b, c]: [Vec3; 3]) -> f32 {
    a.dot(b.cross(c))
}

fn area_vector([a, b, c]: [Vec3; 3]) -> Vec3 {
    (b - a).cross(c - a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Mesh, MeshData, cloth::Cloth, primitives::icosphere};

    #[test]
    fn volume_targets_are_separate_and_exclude_open_or_mixed_winding_shells() {
        let sphere = icosphere(0, 0.4);
        let mut data = MeshData::default();
        for side in 0..4 {
            let offset = data.positions.len() as u32;
            data.positions.extend(sphere.positions.iter().map(|p| *p + Vec3::X * side as f32));
            data.triangles.extend(sphere.triangles.iter().enumerate().map(|(i, face)| {
                let mut face = face.map(|v| v + offset);
                if side == 1 || (side == 3 && i == 0) {
                    face.swap(1, 2);
                }
                face
            }));
        }
        data.hidden = vec![false; data.triangles.len()];
        data.hidden[2 * sphere.triangle_count()] = true;
        let mesh = Mesh::from_data(data);
        let cloth = Cloth::new(&mesh).unwrap();
        let size = SizeConstraints::new(&cloth.rest, &cloth.triangles, &cloth.neighbors, &cloth.open);
        assert_eq!(size.areas.len(), mesh.triangle_count() - 1);
        assert_eq!(size.volumes.len(), 2);
        let a = size.volumes[0].rest;
        let b = size.volumes[1].rest;
        assert!(a * b < 0.0 && ((a + b) / a).abs() < 1e-4);
    }
}
