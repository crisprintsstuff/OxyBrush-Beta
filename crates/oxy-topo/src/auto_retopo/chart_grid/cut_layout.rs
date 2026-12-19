//! Transport the cross field between adjacent source faces. Cut where a
//! quarter-turn mismatch remains after joining the most reliable edges.

use super::super::{Graph, best_rosy_match, rosy, tangent_basis};
use crate::uv_cut::UvCutTopology;
use glam::{Quat, Vec3};
use std::collections::{HashMap, hash_map::Entry};

pub(super) struct Layout {
    pub cut: UvCutTopology,
    pub frames: Vec<[Vec3; 2]>,
    pub turns: Vec<u8>,
}

struct Connection {
    edge: [u32; 2],
    faces: [usize; 2],
    turn: u8,
    confidence: f32,
}

pub(super) fn layout(triangles: &[[u32; 3]], graph: &Graph, orientations: &[Vec3]) -> Option<Layout> {
    let frames: Vec<_> = triangles
        .iter()
        .map(|&triangle| {
            let vertices = triangle.map(|v| v as usize);
            let [a, b, c] = vertices.map(|v| graph.positions[v]);
            let normal = (b - a).cross(c - a).try_normalize()?;
            let transported = vertices
                .map(|v| Quat::from_rotation_arc(graph.normals[v].normalize_or(normal), normal) * orientations[v]);
            let along = transported
                .iter()
                .map(|&frame| best_rosy_match(frame, normal, transported[0]))
                .sum::<Vec3>()
                .normalize_or(tangent_basis(normal).0);
            Some([normal, along])
        })
        .collect::<Option<_>>()?;

    let mut edges = HashMap::with_capacity(triangles.len());
    let mut connections = Vec::new();
    for (face, &[a, b, c]) in triangles.iter().enumerate() {
        for edge in [[a, b], [b, c], [c, a]].map(|[i, j]| [i.min(j), i.max(j)]) {
            match edges.entry(edge) {
                Entry::Vacant(entry) => {
                    entry.insert(Some(face));
                }
                Entry::Occupied(mut entry) => {
                    let before = entry.get_mut().take()?;
                    let [n, x] = frames[before];
                    let [m, y] = frames[face];
                    let target = Quat::from_rotation_arc(n, m) * x;
                    let (turn, agreement) = (0..4)
                        .map(|turn| (turn as u8, target.dot(rosy(y, m, turn))))
                        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))?;
                    // Keep the frame coherent in smooth regions first. The
                    // residual cuts can then pass through less certain turns.
                    let confidence = agreement * (0.25 + n.dot(m).max(0.0));
                    connections.push(Connection { edge, faces: [before, face], turn, confidence });
                }
            }
        }
    }
    let (rotations, cuts) = comb_frames(frames.len(), connections);
    if cuts.is_empty() {
        return None;
    }
    let (edges, turns): (Vec<_>, Vec<_>) = cuts.into_iter().unzip();
    let cut = UvCutTopology::from_seams(triangles, &edges)?;
    let frames = frames
        .into_iter()
        .zip(rotations)
        .map(|([normal, x], turn)| {
            let along = rosy(x, normal, turn as usize);
            [along, normal.cross(along)]
        })
        .collect();
    Some(Layout { cut, frames, turns })
}

type CutEdge = ([u32; 2], u8);

fn comb_frames(face_count: usize, mut connections: Vec<Connection>) -> (Vec<u8>, Vec<CutEdge>) {
    connections.sort_unstable_by(|a, b| b.confidence.total_cmp(&a.confidence).then(a.edge.cmp(&b.edge)));
    let mut frames =
        FaceFrames { parents: (0..face_count).collect(), turns: vec![0; face_count], sizes: vec![1; face_count] };
    let mut cuts = Vec::new();
    for Connection { edge, faces: [a, b], turn, .. } in connections {
        if let Some(turn) = frames.connect(a, b, turn) {
            cuts.push((edge, turn));
        }
    }
    // UvCutTopology orders seam pairs by source edge and keeps the first
    // encountered face on the first side. Keep the turns in that order.
    cuts.sort_unstable_by_key(|&(edge, _)| edge);
    let turns = (0..face_count).map(|face| frames.root(face).1).collect();
    (turns, cuts)
}

struct FaceFrames {
    parents: Vec<usize>,
    turns: Vec<u8>,
    sizes: Vec<usize>,
}

impl FaceFrames {
    fn root(&self, mut face: usize) -> (usize, u8) {
        let mut turn = 0;
        while self.parents[face] != face {
            turn = (turn + self.turns[face]) % 4;
            face = self.parents[face];
        }
        (face, turn)
    }

    fn connect(&mut self, first: usize, second: usize, turn: u8) -> Option<u8> {
        let (a, first_turn) = self.root(first);
        let (b, second_turn) = self.root(second);
        let residual = (first_turn + turn + 4 - second_turn) % 4;
        if a == b {
            return (residual != 0).then_some(residual);
        }
        if self.sizes[a] < self.sizes[b] {
            self.parents[a] = b;
            self.turns[a] = (4 - residual) % 4;
            self.sizes[b] += self.sizes[a];
        } else {
            self.parents[b] = a;
            self.turns[b] = residual;
            self.sizes[a] += self.sizes[b];
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combing_faces_places_the_cut_at_the_weakest_conflicting_edge() {
        let connections = vec![
            Connection { edge: [0, 1], faces: [0, 3], turn: 3, confidence: 0.5 },
            Connection { edge: [0, 2], faces: [1, 2], turn: 1, confidence: 0.9 },
            Connection { edge: [0, 3], faces: [0, 1], turn: 1, confidence: 0.8 },
            Connection { edge: [0, 4], faces: [2, 3], turn: 0, confidence: 1.0 },
        ];
        let (turns, cuts) = comb_frames(4, connections);
        assert_eq!((turns[1] + 4 - turns[0]) % 4, 1);
        assert_eq!((turns[2] + 4 - turns[1]) % 4, 1);
        assert_eq!(turns[2], turns[3]);
        assert_eq!(cuts, vec![([0, 1], 1)]);
    }
}
