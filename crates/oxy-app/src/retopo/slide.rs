//! Slide existing cage edges along their neighbours and onto the live surface.

use super::{CLICK_PT, Editor, Mirror, Snapshot, Vec2, Vec3, vertex_normals};
use crate::editor::Drag;
use oxy_mesh::polyedit::{EdgeReach, Slide, reach_edges};
use oxy_mesh::polyshape;
use oxy_mesh::retopo::{corners, edge_key, polygon_normal};

struct Point {
    vertex: u32,
    partner: Option<u32>,
    origin: Vec3,
    rails: [Vec3; 2],
    normal: Vec3,
}

pub struct SlideDrag {
    pub(super) before: Snapshot,
    start: Vec2,
    axis: Vec2,
    reach: [f32; 2],
    mirror: Option<Mirror>,
    points: Vec<Point>,
    faces: Vec<(usize, Vec3)>,
}

impl SlideDrag {
    fn new(ed: &Editor, start: Vec2, a: u32, b: u32, before: Snapshot) -> Result<Self, &'static str> {
        let c = &before.cage;
        let reach = if ed.retopo.as_ref().is_some_and(|r| r.slide_loop) { EdgeReach::Loop } else { EdgeReach::One };
        let mut edges = reach_edges(c, a, b, reach);
        if let Some(i) = edges.iter().position(|&edge| edge == edge_key(a, b)) {
            edges.swap(0, i);
            edges[0] = [a, b];
        }
        let slide = polyshape::edge_slide(c, &edges);
        let (axis, reach) = screen_axis(ed, &slide, [a, b]).ok_or("Orbit to see the edges beside the slide.")?;
        let mirror = ed.retopo_mirror();
        let midpoint = (c.positions[a as usize] + c.positions[b as usize]) * 0.5;
        let normals = vertex_normals(c);
        let mut affected = vec![false; c.positions.len()];
        let mut points = Vec::with_capacity(slide.verts.len());
        for (i, &v) in slide.verts.iter().enumerate() {
            let origin = slide.start[i];
            let partner = mirror.and_then(|m| m.partner(c, v).filter(|&p| m.partner(c, p) == Some(v)));
            if c.is_pinned(v) || partner.is_some_and(|p| c.is_pinned(p)) {
                continue;
            }
            // When a loop already includes both halves, drive a pair from
            // the side the user picked. A centreline vertex drives itself.
            if let (Some(m), Some(p)) = (mirror, partner)
                && p != v
                && slide.verts.binary_search(&p).is_ok()
                && (origin.x >= m.cx) != (midpoint.x >= m.cx)
            {
                continue;
            }
            let mut normal = normals[v as usize];
            if partner == Some(v) {
                normal.x = 0.0;
            }
            points.push(Point { vertex: v, partner, origin, rails: [slide.dir[i], slide.back[i]], normal });
            affected[v as usize] = true;
            if let Some(p) = partner {
                affected[p as usize] = true;
            }
        }
        if points.is_empty() {
            return Err("Unpin the edge vertices to slide them.");
        }
        let faces = c
            .faces
            .iter()
            .enumerate()
            .filter(|(_, face)| corners(face).iter().any(|&v| affected[v as usize]))
            .map(|(i, face)| {
                let pts: Vec<_> = corners(face).iter().map(|&v| c.positions[v as usize]).collect();
                (i, polygon_normal(&pts))
            })
            .collect();
        Ok(Self { before, start, axis, reach, mirror, points, faces })
    }

    fn moves(&self, ed: &Editor, pointer: Vec2) -> Option<Vec<(u32, Vec3)>> {
        let delta = pointer - self.start;
        let along = if delta.length() >= CLICK_PT * ed.pixels_per_point.max(0.5) { delta.dot(self.axis) } else { 0.0 };
        let side = usize::from(along < 0.0);
        let amount = (along.abs() / self.reach[side]).min(0.98);
        let cage = &self.before.cage;
        let mut moves = Vec::with_capacity(self.points.len() * 2);
        for p in &self.points {
            let offset = p.rails[side] * amount;
            let mut position = p.origin;
            if offset != Vec3::ZERO {
                let mut target = p.origin + offset;
                if let Some(m) = self.mirror
                    && p.partner == Some(p.vertex)
                {
                    target.x = m.cx;
                }
                let reach = p.rails[side].length();
                let normal = p.normal.normalize_or(Vec3::Y);
                // Rays ignore hits at the origin. Offset the start so an
                // already coplanar target can still hit the reference.
                let epsilon = (reach * 1e-4).max(target.abs().max_element() * 4.0 * f32::EPSILON).max(1e-6);
                position = ed.project_along(target + normal * epsilon, normal)?;
                // Only accept a local surface hit, even if a ray intersects
                // another part of the reference further away.
                if position.distance(target) > reach {
                    return None;
                }
            }
            if let (Some(m), Some(partner)) = (self.mirror, p.partner) {
                if partner == p.vertex {
                    if offset != Vec3::ZERO {
                        position.x = m.cx;
                    }
                } else {
                    let other =
                        if offset == Vec3::ZERO { cage.positions[partner as usize] } else { m.reflect(position) };
                    moves.push((partner, other));
                }
            }
            moves.push((p.vertex, position));
        }
        moves.sort_unstable_by_key(|&(v, _)| v);
        let mut pts = Vec::new();
        for &(i, normal) in &self.faces {
            if normal == Vec3::ZERO {
                continue;
            }
            pts.clear();
            pts.extend(corners(&cage.faces[i]).iter().map(|&v| {
                moves.binary_search_by_key(&v, |&(id, _)| id).map_or(cage.positions[v as usize], |i| moves[i].1)
            }));
            if polygon_normal(&pts).dot(normal) <= 0.0 {
                return None;
            }
        }
        Some(moves)
    }
}

/// Measure pointer travel from the edge under the cursor, even if the loop
/// turns around the sculpt and the far side has a different screen direction.
fn screen_axis(ed: &Editor, slide: &Slide, edge: [u32; 2]) -> Option<(Vec2, [f32; 2])> {
    let [Ok(a), Ok(b)] = edge.map(|v| slide.verts.binary_search(&v)) else { return None };
    let mid = (slide.start[a] + slide.start[b]) * 0.5;
    let base = ed.retopo_project(mid)?;
    let [forward, back] = [&slide.dir, &slide.back]
        .map(|rail| ed.retopo_project(mid + (rail[a] + rail[b]) * 0.5).map_or(Vec2::ZERO, |p| p - base));
    let axis = if forward.length() >= back.length() { forward } else { -back };
    if axis.length_squared() < 1.0 {
        return None;
    }
    let axis = axis.normalize();
    let reach = [forward.dot(axis).max(1.0), (-back).dot(axis).max(1.0)];
    Some((axis, reach))
}

impl Editor {
    pub(super) fn retopo_start_slide(&mut self, pointer: Vec2, a: u32, b: u32) {
        let Some(before) = self.snapshot() else { return };
        match SlideDrag::new(self, pointer, a, b, before) {
            Ok(slide) => {
                self.drag = Drag::Retopo(Box::new(super::RetopoDrag::Slide(slide)));
                self.status = "Drag across the edge to slide along its neighbours.".into();
            }
            Err(message) => self.status = message.into(),
        }
    }

    pub(super) fn retopo_update_slide(&mut self, pointer: Vec2) -> bool {
        let Drag::Retopo(drag) = &self.drag else { return false };
        let super::RetopoDrag::Slide(slide) = drag.as_ref() else { return false };
        let Some(mut moves) = slide.moves(self, pointer) else {
            self.status = "Slide would leave the reference surface or fold a face.".into();
            return true;
        };
        let Some(cage) = self.retopo_cage() else { return true };
        moves.retain(|&(v, p)| cage.positions[v as usize] != p);
        if !moves.is_empty() {
            self.retopo_set_points(&moves);
            self.status = "Edge slide preview".into();
        }
        true
    }
}
