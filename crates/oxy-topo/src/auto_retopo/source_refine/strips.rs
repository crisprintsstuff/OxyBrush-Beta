//! Add rows along complete strips of authored quads. Changing both opposite
//! edges together keeps every new interior vertex four-way.
use super::Quad;
use crate::auto_retopo::push_quad;
use glam::{Vec2, Vec3};
use oxy_mesh::{EdgeSet, Mesh, MeshData};
use std::collections::HashMap;

fn side(q: &Quad, i: usize) -> [u32; 2] {
    [q.corners[i % 4], q.corners[(i + 1) % 4]]
}

/// Return the number of quads still needing separate triangle splits.
pub(super) fn plan(source: &Mesh, quads: &mut [Quad], splits: usize) -> usize {
    if splits == 0 {
        return 0;
    }
    let mut across = HashMap::with_capacity(4 * quads.len());
    for (face, quad) in quads.iter().enumerate() {
        for i in 0..4 {
            let [a, b] = side(quad, i);
            across.insert([b, a], (face, i));
        }
    }
    let seams: EdgeSet = source.uv_seams().iter().copied().collect();
    let mut visited = vec![[false; 2]; quads.len()];
    let mut strips = Vec::new();
    for start in 0..quads.len() {
        for axis in 0..2 {
            if visited[start][axis] {
                continue;
            }
            let mut strip = Vec::new();
            let mut demand = 0.0;
            let (mut face, mut enter) = (start, axis);
            while !std::mem::replace(&mut visited[face][enter % 2], true) {
                let q = &quads[face];
                let [a, b] = side(q, enter + 2);
                // Leave marked edges and diagonals on their original midpoint
                // split. A strip that ends on a triangle cannot close either.
                if seams.contains(&[a.min(b), a.max(b)]) || seams.contains(&[q.corners[0], q.corners[2]]) {
                    break;
                }
                let Some(&next) = across.get(&[a, b]) else { break };
                strip.push((face, enter % 2));
                demand += q.demand;
                if next == (start, axis) {
                    strips.push((demand / strip.len() as f32, strip));
                    break;
                }
                (face, enter) = next;
            }
        }
    }
    // The input is sorted by corner IDs, including for equal density.
    strips.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut remaining = 2 * splits;
    for (_, strip) in strips {
        // A 2x2 cell becomes 3x2, or 3x3 where two strips cross. Charge
        // crossings even when both directions belong to the same strip.
        let mut cost = 0;
        for &(face, axis) in &strip {
            cost += quads[face].grid[1 - axis];
            quads[face].grid[axis] = 3;
        }
        if cost > remaining || !cost.is_multiple_of(2) {
            for (face, axis) in strip {
                quads[face].grid[axis] = 2;
            }
        } else {
            remaining -= cost;
            if remaining == 0 {
                break;
            }
        }
    }
    remaining / 2
}

#[derive(Clone, Copy, Default)]
struct Point {
    vertex: u32,
    // Barycentric coordinates in sixths, in authored corner order.
    weights: [u8; 4],
}

impl Point {
    fn uv(self, corners: [Vec2; 4]) -> Vec2 {
        let mut uv = Vec2::ZERO;
        for (weight, value) in self.weights.into_iter().zip(corners) {
            uv += value * (weight as f32 / 6.0);
        }
        uv
    }
}

pub(super) struct Grids<'a> {
    pub data: &'a mut MeshData,
    pub diagonals: &'a mut EdgeSet,
    pub midpoints: &'a mut HashMap<[u32; 2], u32>,
    // Directed edge -> point one third of the way from its first endpoint.
    pub thirds: HashMap<[u32; 2], u32>,
}

impl Grids<'_> {
    fn point(&mut self, corners: [u32; 4], mut x: u8, mut y: u8) -> Point {
        // For a 3x2 grid, route the original diagonal through both interior
        // points. The middle segment is a cell side. The two end segments
        // are cell diagonals. Transpose this construction for a 2x3 grid.
        if x == 3 && (y == 2 || y == 4) {
            x = y;
        }
        if y == 3 && (x == 2 || x == 4) {
            y = x;
        }
        let weights = [6 - x.max(y), x.saturating_sub(y), x.min(y), y.saturating_sub(x)];
        let [a, d, b, c] = corners;
        let edge = match (x, y) {
            (x, 0) => Some(([a, d], x)),
            (x, 6) => Some(([c, b], x)),
            (0, y) => Some(([a, c], y)),
            (6, y) => Some(([d, b], y)),
            _ => None,
        };
        let mut add = || {
            let p = corners
                .into_iter()
                .zip(weights)
                .map(|(id, w)| self.data.positions[id as usize] * (w as f32 / 6.0))
                .sum::<Vec3>();
            let index = self.data.positions.len() as u32;
            self.data.positions.push(p);
            index
        };
        let vertex = match edge {
            Some(([start, _], 0)) => start,
            Some(([_, end], 6)) => end,
            Some((mut key, 3)) => {
                key.sort_unstable();
                *self.midpoints.entry(key).or_insert_with(add)
            }
            Some(([start, end], t)) => {
                let key = if t == 2 { [start, end] } else { [end, start] };
                *self.thirds.entry(key).or_insert_with(add)
            }
            None => add(),
        };
        Point { vertex, weights }
    }

    pub(super) fn append(&mut self, source: &Mesh, q: &Quad) {
        let [w, h] = q.grid;
        let mut grid = [[Point::default(); 4]; 4];
        for (j, row) in grid.iter_mut().enumerate().take(h + 1) {
            for (i, point) in row.iter_mut().enumerate().take(w + 1) {
                *point = self.point(q.corners, (6 * i / w) as u8, (6 * j / h) as u8);
            }
        }
        let uvs = source.has_uvs().then(|| {
            q.triangles.map(|face| {
                let tri = source.triangles[face as usize];
                q.corners
                    .map(|id| tri.iter().position(|&v| v == id).map_or(Vec2::ZERO, |i| source.uvs()[face as usize][i]))
            })
        });
        for j in 0..h {
            for i in 0..w {
                let [a, b, c, d] = [grid[j][i], grid[j][i + 1], grid[j + 1][i + 1], grid[j + 1][i]];
                push_quad(&mut self.data.triangles, self.diagonals, a.vertex, b.vertex, c.vertex, d.vertex);
                if let Some(uvs) = uvs {
                    for tri in [[a, b, c], [a, c, d]] {
                        // Each child lies on one source triangle. Even the
                        // hidden diagonal can have discontinuous UVs.
                        let side = usize::from(tri.iter().any(|p| p.weights[1] > 0));
                        self.data.uv.push(tri.map(|p| p.uv(uvs[side])));
                    }
                }
            }
        }
    }
}
