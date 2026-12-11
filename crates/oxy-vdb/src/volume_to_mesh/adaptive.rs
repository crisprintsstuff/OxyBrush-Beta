//! A two-level contour mesh. Collapse compatible vertices within a 2×2×2
//! cell on a shared fine contour, leaving the fine cells near edits intact.

use crate::tree::{Transform, VdbFloatGrid};
use glam::{IVec3, Vec3};
use rustc_hash::FxHashSet;

const REMOVED: [u32; 3] = [u32::MAX; 3];
const MIN_NORMAL_DOT: f32 = 0.866; // Keep bends of about 30 degrees or more.

pub(super) fn coarsen(
    positions: &mut [Vec3],
    triangles: &mut Vec<[u32; 3]>,
    transform: Transform,
    fine_tiles: &FxHashSet<IVec3>,
) {
    let mut candidates: Vec<_> = positions
        .iter()
        .enumerate()
        .filter_map(|(index, &position)| {
            let cell = (transform.world_to_continuous_index(position) * 0.5).floor().as_ivec3();
            (!fine_tiles.contains(&VdbFloatGrid::leaf_origin(cell * 2))).then_some((cell.to_array(), index as u32))
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    candidates.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            let [a, b] = [positions[a.1 as usize], positions[b.1 as usize]];
            a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z))
        })
    });

    let mut contour = Contour::new(positions, triangles);
    let mut kept = Vec::new();
    for cell in candidates.chunk_by(|a, b| a.0 == b.0) {
        kept.clear();
        for &(_, vertex) in cell {
            if !kept.iter().any(|&keep| contour.collapse_edge(keep, vertex)) {
                kept.push(vertex);
            }
        }
    }
    triangles.retain(|face| *face != REMOVED);
}

struct Contour<'a> {
    positions: &'a mut [Vec3],
    faces: &'a mut [[u32; 3]],
    incident: Vec<Vec<usize>>,
}

impl<'a> Contour<'a> {
    fn new(positions: &'a mut [Vec3], faces: &'a mut [[u32; 3]]) -> Self {
        let mut incident = vec![Vec::new(); positions.len()];
        for (index, face) in faces.iter().enumerate() {
            for &v in face {
                incident[v as usize].push(index);
            }
        }
        Self { positions, faces, incident }
    }

    fn collapse_edge(&mut self, keep: u32, remove: u32) -> bool {
        let around_keep = &self.incident[keep as usize];
        let around_remove = &self.incident[remove as usize];
        let mut edge_faces = around_keep.iter().map(|&i| self.faces[i]).filter(|face| face.contains(&remove));
        let (Some(first), Some(second), None) = (edge_faces.next(), edge_faces.next(), edge_faces.next()) else {
            return false;
        };
        let [Some(a), Some(b)] = [first, second].map(|face| face.into_iter().find(|&v| v != keep && v != remove))
        else {
            return false;
        };
        if a == b {
            return false;
        }

        // The link condition for contracting an interior edge. Its endpoints
        // may only share the two neighbors on the edge's incident triangles.
        if around_remove
            .iter()
            .flat_map(|&i| self.faces[i])
            .any(|v| ![keep, remove, a, b].contains(&v) && around_keep.iter().any(|&i| self.faces[i].contains(&v)))
        {
            return false;
        }

        let position = self.positions[keep as usize].lerp(self.positions[remove as usize], 0.5);
        let normal = (self.normal(first, None) + self.normal(second, None)).normalize_or_zero();
        let mut surviving = Vec::with_capacity(around_keep.len() + around_remove.len());
        for &index in around_keep.iter().chain(around_remove) {
            let face = self.faces[index];
            let before = self.normal(face, None);
            if normal.dot(before) < MIN_NORMAL_DOT {
                return false;
            }
            if face.contains(&keep) && face.contains(&remove) {
                continue;
            }
            let replacement = face.map(|v| if v == remove { keep } else { v });
            if before.dot(self.normal(replacement, Some((keep, position)))) < MIN_NORMAL_DOT {
                return false;
            }
            // The link of a tetrahedron has an extra shared edge. Its two
            // surviving faces would otherwise become coincident.
            let mut key = replacement;
            key.sort_unstable();
            if surviving.contains(&key) {
                return false;
            }
            surviving.push(key);
        }

        self.positions[keep as usize] = position;
        let removed_faces = std::mem::take(&mut self.incident[remove as usize]);
        for index in removed_faces {
            let face = &mut self.faces[index];
            if face.contains(&keep) {
                for &v in face.iter().filter(|&&v| v != remove) {
                    self.incident[v as usize].retain(|&i| i != index);
                }
                *face = REMOVED;
            } else {
                *face = face.map(|v| if v == remove { keep } else { v });
                self.incident[keep as usize].push(index);
            }
        }
        true
    }

    fn normal(&self, face: [u32; 3], moved: Option<(u32, Vec3)>) -> Vec3 {
        let [a, b, c] = face.map(|v| {
            if let Some((vertex, position)) = moved
                && vertex == v
            {
                position
            } else {
                self.positions[v as usize]
            }
        });
        (b - a).cross(c - a).normalize_or_zero()
    }
}
