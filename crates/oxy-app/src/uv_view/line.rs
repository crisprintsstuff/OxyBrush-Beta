//! Follow one UV line without walking across a split vertex or chasing
//! coincident positions. Work only on the fans touched by a double-click.
use std::{
    collections::{BTreeSet, HashSet},
    time::Instant,
};

use glam::Vec2;
use oxy_mesh::Mesh;
use oxy_topo::uv_edit::UvEdge;

use super::{Edge, Hits, Layout, Modify, seam_loop};

#[derive(Clone, Copy, PartialEq)]
enum Seed {
    Point(u32),
    Edge(UvEdge),
}

pub(super) enum Input {
    Pane { double: bool },
    Model,
}

#[derive(Clone, Copy)]
pub(super) struct Click {
    seed: Seed,
    at: Instant,
    pos: Vec2,
    model: bool,
    change: Modify,
}

impl Click {
    // Rapid clicks on adjacent components are common during extended
    // selection. Require the same component, including its side of a seam.
    pub(super) fn paired(last: &mut Option<Self>, hits: &Hits, pos: Vec2, change: Modify, input: Input) -> bool {
        let previous = last.take();
        let seed = match (hits.points.first(), hits.edges.first()) {
            (Some(&fan), _) => Seed::Point(fan),
            (_, Some(&(key, _))) => Seed::Edge(key),
            _ => return false,
        };
        let model = matches!(input, Input::Model);
        let at = Instant::now();
        if previous.is_some_and(|p| {
            p.seed == seed
                && p.model == model
                && p.change == change
                && p.pos.distance(pos) <= 6.
                && match input {
                    Input::Model => at.duration_since(p.at).as_secs_f32() < 0.4,
                    Input::Pane { double } => double,
                }
        }) {
            return true;
        }
        *last = Some(Self { seed, pos, at, model, change });
        false
    }
}

impl Layout {
    pub(super) fn vertex(&self, mesh: &Mesh, fan: u32) -> u32 {
        let i = fan as usize;
        mesh.triangles[i / 3][i % 3]
    }

    // Layout edges are sorted by owner face in each of two runs.
    fn spokes(&self, mesh: &Mesh, fan: u32) -> Vec<&Edge> {
        let mut result = Vec::new();
        let vertex = self.vertex(mesh, fan);
        for face in mesh.vertex_triangles(vertex).iter().map(|i| i as usize) {
            if mesh.hidden()[face] || self.islands[face] == 0 {
                return Vec::new();
            }
            for shared in [false, true] {
                result.extend(self.owned_edges(face, shared).filter(|edge| edge.fans(self).contains(&fan)));
            }
        }
        result
    }

    // A border run must stay paired with a single fan on the other side.
    // None inside Some represents a genuine open mesh rim.
    fn other_side(&self, mesh: &Mesh, edge: &Edge, at: u32) -> Option<Option<u32>> {
        let vertex = self.vertex(mesh, at);
        let mut opposite = None;
        for face in mesh.vertex_triangles(vertex).iter().map(|i| i as usize) {
            let tri = mesh.triangles[face];
            if face != edge.face && edge.vertices.iter().all(|v| tri.contains(v)) {
                let other = self.fans[3 * face + tri.iter().position(|&v| v == vertex)?];
                if other == at || opposite.is_some() {
                    return None; // slit tip or non-manifold edge
                }
                opposite = Some(other);
            }
        }
        Some(opposite)
    }

    fn continuation<'a>(&self, mesh: &Mesh, fan: u32, incoming: &Edge, spokes: &[&'a Edge]) -> Option<&'a Edge> {
        let mut borders = spokes.iter().copied().filter(|e| !e.shared);
        if !incoming.shared {
            let (a, b) = (borders.next()?, borders.next()?);
            if borders.next().is_some() || self.other_side(mesh, a, fan)? != self.other_side(mesh, b, fan)? {
                return None;
            }
            return Some(if a.key() == incoming.key() { b } else { a });
        }
        if borders.next().is_some() || spokes.iter().any(|e| mesh.uv_seams().binary_search(&e.vertices).is_ok()) {
            return None;
        }
        let at = self.vertex(mesh, fan);
        let from = incoming.vertices.into_iter().find(|&v| v != at)?;
        let next = seam_loop::opposite(mesh, from, at)?;
        spokes.iter().copied().find(|e| e.vertices.contains(&next))
    }

    fn walk(&self, mesh: &Mesh, seed: &Edge, mut visit: impl FnMut(&Edge)) {
        visit(seed);
        if seed.shared && mesh.is_inner_edge(seed.vertices) {
            return;
        }
        let mut seen = BTreeSet::from([seed.key()]);
        for mut fan in seed.fans(self) {
            let mut incoming = seed;
            while let Some(next) = self.continuation(mesh, fan, incoming, &self.spokes(mesh, fan)) {
                if !seen.insert(next.key()) {
                    break;
                }
                visit(next);
                let [a, b] = next.fans(self);
                fan = if a == fan { b } else { a };
                incoming = next;
            }
        }
    }

    pub(super) fn expand_lines(&self, mesh: &Mesh, hits: &mut Hits, offset: impl Fn(u32) -> Vec2) {
        for (key, shared) in std::mem::take(&mut hits.edges) {
            if let Some(seed) = self.owned_edges(key.face, shared).find(|e| e.key() == key) {
                self.walk(mesh, seed, |edge| hits.edges.push((edge.key(), edge.shared)));
            }
        }
        hits.points.sort_unstable();
        hits.points.dedup();
        let mut points = HashSet::new();
        for fan in std::mem::take(&mut hits.points) {
            points.insert(fan);
            let spokes = self.spokes(mesh, fan);
            let border = spokes.iter().any(|e| !e.shared);
            let aim = offset(fan);
            // At an exact center hit prefer the most horizontal line.
            let aim = if aim.length_squared() <= 0.25 { Vec2::X } else { aim };
            let seed = spokes
                .iter()
                .copied()
                .filter(|e| if border { !e.shared } else { !mesh.is_inner_edge(e.vertices) })
                .max_by(|a, b| {
                    let score = |e: &Edge| {
                        let [a, b] = e.fans(self).map(&offset);
                        (b - a).normalize_or_zero().dot(aim).abs()
                    };
                    score(a).total_cmp(&score(b))
                });
            if let Some(edge) = seed
                && self.continuation(mesh, fan, edge, &spokes).is_some()
            {
                self.walk(mesh, edge, |e| points.extend(e.fans(self)));
            }
        }
        hits.points.extend(points);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    fn grid(split: bool) -> (Mesh, Layout) {
        let mesh = primitives::plane(4, 4.);
        let mut diagonals = HashSet::new();
        let corners = mesh
            .triangles
            .iter()
            .map(|t| {
                for [a, b] in [[0, 1], [1, 2], [2, 0]] {
                    let d = mesh.positions[t[a] as usize] - mesh.positions[t[b] as usize];
                    if d.x != 0. && d.z != 0. {
                        diagonals.insert([t[a].min(t[b]), t[a].max(t[b])]);
                    }
                }
                let right = split && t.iter().any(|&v| mesh.positions[v as usize].x > 0.);
                t.map(|v| {
                    let p = mesh.positions[v as usize];
                    Vec2::new(if right { -p.x } else { p.x }, p.z + if right { 1. } else { 0. })
                })
            })
            .collect();
        mesh.set_quad_diagonals(diagonals);
        let layout = Layout::build(mesh.triangles.clone(), corners);
        (mesh, layout)
    }

    fn row(mesh: &Mesh, layout: &Layout, start: Vec2, aim: Vec2) -> Hits {
        let fan = layout.pick_pin(start, 0.01, None).unwrap();
        let mut hits = Hits { points: vec![fan], ..Default::default() };
        layout.expand_lines(mesh, &mut hits, |i| start + aim - layout.corners[i as usize / 3][i as usize % 3]);
        hits
    }

    fn run(mesh: &Mesh, layout: &Layout, start: Vec2, end: Vec2) -> Hits {
        let e = layout.edges.iter().find(|e| e.positions.contains(&start) && e.positions.contains(&end)).unwrap();
        let mut hits = Hits { edges: vec![(e.key(), e.shared)], ..Default::default() };
        layout.expand_lines(mesh, &mut hits, |_| unreachable!());
        hits
    }

    #[test]
    fn point_direction_chooses_an_axis_and_diagonals_do_not_extend() {
        let (mut mesh, l) = grid(false);
        for aim in [Vec2::X, Vec2::Y] {
            let hits = row(&mesh, &l, Vec2::ZERO, aim);
            assert_eq!(hits.points.len(), 5);
            assert!(hits.points.iter().all(|&i| l.corners[i as usize / 3][i as usize % 3].perp_dot(aim) == 0.));
        }
        assert_eq!(run(&mesh, &l, Vec2::ZERO, Vec2::X).edges.len(), 4);
        assert_eq!(run(&mesh, &l, Vec2::splat(-2.), Vec2::new(-1., -2.)).edges.len(), 16);
        let e = l.edges.iter().find(|e| mesh.is_inner_edge(e.vertices)).unwrap();
        assert_eq!(run(&mesh, &l, e.positions[0], e.positions[1]).edges.len(), 1);
        let seam = run(&mesh, &l, Vec2::ZERO, Vec2::Y).edges[0].0.vertices;
        assert!(mesh.set_uv_seam(seam, true));
        assert_eq!(run(&mesh, &l, Vec2::ZERO, Vec2::X).edges.len(), 2);
        assert_eq!(row(&mesh, &l, Vec2::ZERO, Vec2::X).points.len(), 1);
        mesh.set_uv_seam(seam, false);
        let mut hidden = vec![false; mesh.triangles.len()];
        hidden[e.face] = true;
        mesh.set_hidden(hidden);
        assert!(l.spokes(&mesh, e.fans(&l)[0]).is_empty());
    }

    #[test]
    fn border_follows_one_uv_copy_and_stops_where_the_opposite_fan_ends() {
        let (mesh, l) = grid(true);
        assert_eq!(l.count, 2);
        let border = run(&mesh, &l, Vec2::new(0., -2.), Vec2::NEG_Y);
        assert_eq!(border.edges.len(), 4);
        assert!(
            border.edges.iter().all(|(e, shared)| !shared && l.islands[e.face] == l.islands[border.edges[0].0.face])
        );
        let mut model = l.edge_hits(&mesh, border.edges[0].0.vertices);
        l.expand_lines(&mesh, &mut model, |_| unreachable!());
        assert_eq!(model.edges.len(), 8);
        let across = run(&mesh, &l, Vec2::new(-2., 0.), Vec2::new(-1., 0.));
        assert_eq!(across.edges.len(), 2);
        let points = row(&mesh, &l, Vec2::ZERO, Vec2::X);
        assert_eq!(points.points.len(), 5);
        assert!(points.points.iter().all(|&i| l.islands[i as usize / 3] == l.islands[points.points[0] as usize / 3]));
    }

    #[test]
    fn irregular_interior_junction_keeps_the_seed() {
        let tri = primitives::plane(4, 4.);
        tri.set_quad_diagonals(HashSet::new());
        let layout = Layout::build(
            tri.triangles.clone(),
            tri.triangles
                .iter()
                .map(|t| {
                    t.map(|v| {
                        let p = tri.positions[v as usize];
                        Vec2::new(p.x, p.z)
                    })
                })
                .collect(),
        );
        assert_eq!(row(&tri, &layout, Vec2::ZERO, Vec2::X).points.len(), 1);
        assert_eq!(run(&tri, &layout, Vec2::ZERO, Vec2::X).edges.len(), 1);
        assert_eq!(layout.count, 1);
    }
}
