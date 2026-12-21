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
    rotations: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Connection {
    edge: [u32; 2],
    faces: [usize; 2],
    turn: u8,
    confidence: f32,
}

pub(super) struct Field {
    frames: Vec<[Vec3; 2]>,
    connections: Vec<Connection>,
}

pub(super) fn face_field(triangles: &[[u32; 3]], graph: &Graph, orientations: &[Vec3]) -> Option<Field> {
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
    Some(Field { frames, connections })
}

impl Field {
    pub(super) fn layout(&self, triangles: &[[u32; 3]]) -> Option<Layout> {
        let (rotations, cuts) = comb_frames(self.frames.len(), self.connections.clone());
        self.build(triangles, rotations, cuts, &[])
    }

    /// Reframe the incident faces without recombing the rest of the island.
    pub(super) fn reroute(
        &self,
        triangles: &[[u32; 3]],
        previous: &Layout,
        joined: &[[u32; 2]],
        second_side: bool,
    ) -> Option<Layout> {
        let mut rotations = previous.rotations.clone();
        for edge in joined {
            let &Connection { faces: [a, b], turn, .. } = self.connections.iter().find(|c| c.edge == *edge)?;
            if second_side {
                rotations[b] = (rotations[a] + turn) % 4;
            } else {
                rotations[a] = (rotations[b] + 4 - turn) % 4;
            }
        }
        let mut cuts: Vec<_> = self
            .connections
            .iter()
            .filter_map(|&Connection { edge, faces: [a, b], turn, .. }| {
                let residual = (rotations[a] + turn + 4 - rotations[b]) % 4;
                (residual != 0).then_some((edge, residual))
            })
            .collect();
        cuts.sort_unstable_by_key(|&(edge, _)| edge);
        self.build(triangles, rotations, cuts, joined)
    }

    fn build(
        &self,
        triangles: &[[u32; 3]],
        rotations: Vec<u8>,
        cuts: Vec<CutEdge>,
        joined: &[[u32; 2]],
    ) -> Option<Layout> {
        if cuts.is_empty() || cuts.iter().any(|(edge, _)| joined.binary_search(edge).is_ok()) {
            return None;
        }
        let (edges, turns): (Vec<_>, Vec<_>) = cuts.into_iter().unzip();
        let cut = UvCutTopology::from_seams(triangles, &edges)?;
        let frames = self
            .frames
            .iter()
            .zip(&rotations)
            .map(|(&[normal, x], &turn)| {
                let along = rosy(x, normal, turn as usize);
                [along, normal.cross(along)]
            })
            .collect();
        Some(Layout { cut, frames, turns, rotations })
    }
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

    #[test]
    fn rerouting_joins_the_pinned_edge_and_moves_the_cut_to_adjacent_edges() {
        let triangles = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]];
        let connections = [
            ([0, 1], [0, 1], 1, 0.5),
            ([0, 2], [0, 3], 0, 0.9),
            ([0, 3], [1, 3], 0, 1.0),
            ([1, 2], [0, 2], 0, 1.0),
            ([1, 3], [1, 2], 0, 1.0),
            ([2, 3], [2, 3], 0, 1.0),
        ]
        .map(|(edge, faces, turn, confidence)| Connection { edge, faces, turn, confidence });
        let field = Field { frames: vec![[Vec3::Z, Vec3::X]; 4], connections: connections.to_vec() };
        let initial = field.layout(&triangles).unwrap();
        assert_eq!(initial.cut.seams.len(), 1);
        let repaired = field.reroute(&triangles, &initial, &[[0, 1]], true).unwrap();
        let seams: Vec<_> =
            repaired.cut.seams.iter().map(|[side, _]| side.map(|v| repaired.cut.source_vertices[v])).collect();
        assert_eq!(seams, [[0, 3], [1, 3]]);
        assert_eq!(repaired.rotations, [0, 1, 0, 0]);
    }
}
