//! A single row of quads projected from a viewport stroke (RFC 0055).

use super::{DrawMode, Editor, Mirror, PICK_PT, Vec2, Vec3, add_path_quad, add_path_vertex};
use crate::editor::JobResult;
use oxy_mesh::retopo::{Cage, corners, edge_key};
use oxy_mesh::{Mesh, RayHit};
use oxy_render::Camera;
use std::sync::Arc;

pub const MAX_SEGMENTS: usize = 48;
const MAX_POINTS: usize = 512;

struct Surface {
    piece: u64,
    topology: u64,
    edit: u64,
    faces: u64,
}

impl Surface {
    fn capture(piece: u64, mesh: &Mesh) -> Self {
        Self { piece, topology: mesh.topology_version(), edit: mesh.edit_version(), faces: mesh.face_version() }
    }

    fn matches(&self, ed: &Editor) -> bool {
        ed.retopo.as_ref().is_some_and(|r| r.surface == self.piece)
            && ed.surface_piece().is_some_and(|p| p.visible)
            && ed.snapping_surface().is_some_and(|mesh| {
                mesh.topology_version() == self.topology
                    && mesh.edit_version() == self.edit
                    && mesh.face_version() == self.faces
            })
    }
}

struct Border {
    // Each endpoint has a drawn and a reflected vertex. They can share an
    // index on the symmetry plane.
    vertices: [[u32; 2]; 2],
    points: [[Vec3; 2]; 2],
    screen: [Vec2; 2],
}

impl Border {
    fn pick(ed: &Editor, pointer: Vec2, mirror: Option<Mirror>) -> Result<Option<Self>, &'static str> {
        let (Some(r), Some(cage)) = (ed.retopo.as_ref(), ed.retopo_cage()) else { return Ok(None) };
        let reach = PICK_PT * ed.pixels_per_point.max(0.5);
        let edges = cage.edge_faces();
        let closest = edges
            .iter()
            .filter_map(|(&edge, faces)| {
                let &[face] = faces.as_slice() else { return None };
                let [Some(a), Some(b)] = edge.map(|v| r.screen.get(v as usize).copied().flatten()) else {
                    return None;
                };
                let delta = b - a;
                let length2 = delta.length_squared();
                if length2 <= 1e-6 {
                    return None;
                }
                let along = ((pointer - a).dot(delta) / length2).clamp(0.0, 1.0);
                let distance = pointer.distance_squared(a + delta * along);
                (distance <= reach * reach).then_some((distance, edge, face, [a, b]))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let Some((_, mut edge, face, mut screen)) = closest else { return Ok(None) };

        let polygon = corners(&cage.faces[face]);
        let positions: Option<Vec<_>> =
            polygon.iter().map(|&v| ed.retopo_project(cage.positions[v as usize])).collect();
        let positions = positions.ok_or("Start on a border with a visible face.")?;
        let origin = screen[0];
        let area: f32 = positions
            .iter()
            .zip(positions.iter().cycle().skip(1))
            .map(|(&a, &b)| (a - origin).perp_dot(b - origin))
            .sum();
        if !area.is_finite() || area.abs() < 1e-3 {
            return Err("Orbit to see the face beside the border, then draw again.");
        }
        let forward = polygon.iter().zip(polygon.iter().cycle().skip(1)).any(|(&a, &b)| [a, b] == edge);
        // Orient the edge with the existing face on its positive side. The
        // projected strip uses the negative side and the same rail order.
        if forward != (area > 0.0) {
            edge.reverse();
            screen.reverse();
        }

        let partner = if let Some(mirror) = mirror {
            let error = "Start on matching mirrored border edges, or turn off Mirror across X.";
            let [Some(a), Some(b)] = edge.map(|v| mirror.partner(cage, v)) else { return Err(error) };
            if edge_key(a, b) == edge_key(edge[0], edge[1])
                || !edges.get(&edge_key(a, b)).is_some_and(|faces| faces.len() == 1)
                || mirror.path_crosses_plane(edge.map(|v| cage.positions[v as usize]))
            {
                return Err(error);
            }
            [a, b]
        } else {
            edge
        };
        let vertices = std::array::from_fn(|i| [edge[i], partner[i]]);
        let points = vertices.map(|pair| pair.map(|v| cage.positions[v as usize]));
        Ok(Some(Self { vertices, points, screen }))
    }

    fn still_open(&self, cage: &Cage) -> bool {
        let edges = cage.edge_faces();
        (0..2).all(|side| {
            let edge = self.vertices.map(|pair| pair[side]);
            edge.iter().zip(&self.points).all(|(&v, pair)| cage.positions.get(v as usize) == Some(&pair[side]))
                && edges.get(&edge_key(edge[0], edge[1])).is_some_and(|faces| faces.len() == 1)
        })
    }
}

pub struct Stroke {
    pub points: Vec<Vec2>,
    pub(super) mode: DrawMode,
    camera: Camera,
    pub(super) canvas: [f32; 4],
    scale: f32,
    revision: u64,
    generation: u64,
    surface: Surface,
    border: Option<Border>,
    offset: Vec2,
    pub(super) mirror: Option<Mirror>,
}

impl Stroke {
    pub(super) fn start(ed: &Editor, point: Vec2) -> Option<Self> {
        let surface = ed.surface_piece().filter(|piece| piece.visible)?.id;
        ed.retopo_surface_at(point)?;
        let r = ed.retopo.as_ref()?;
        Some(Self {
            points: vec![point],
            mode: r.mode,
            camera: ed.camera,
            canvas: ed.canvas,
            scale: ed.pixels_per_point.max(0.5),
            revision: ed.history.revision(),
            generation: r.generation,
            border: None,
            offset: Vec2::ZERO,
            surface: Surface::capture(surface, ed.snapping_surface()?),
            mirror: ed.retopo_mirror(),
        })
    }

    pub(super) fn snap_start(&mut self, ed: &Editor, pointer: Vec2) -> Result<(), &'static str> {
        self.border = Border::pick(ed, pointer, self.mirror)?;
        if let Some(border) = &self.border {
            let middle = (border.screen[0] + border.screen[1]) * 0.5;
            self.offset = middle - pointer;
            self.points[0] = middle;
        }
        Ok(())
    }

    pub fn start_border(&self) -> Option<[Vec3; 2]> {
        self.border.as_ref().map(|b| b.points.map(|p| p[0]))
    }

    pub(super) fn push(&mut self, point: Vec2) {
        let point = point + self.offset;
        if self.points.last().is_some_and(|last| last.distance(point) < 2.0 * self.scale) {
            return;
        }
        if self.points.len() == MAX_POINTS {
            let mut index = 0;
            self.points.retain(|_| {
                index += 1;
                index % 2 == 1 || index == MAX_POINTS
            });
        }
        self.points.push(point);
    }

    pub(super) fn matches(&self, ed: &Editor) -> bool {
        self.revision == ed.history.revision()
            && ed.retopo.as_ref().is_some_and(|r| r.mode == self.mode && r.generation == self.generation)
            && self.mirror == ed.retopo_mirror()
            && self.surface.matches(ed)
    }

    pub(super) fn snap_to_mirror(&self, mut point: Vec3) -> Vec3 {
        if let Some(mirror) = self.mirror {
            let reach = 6.0 * self.scale * self.camera.world_per_pixel(point, self.canvas[3]);
            if (point.x - mirror.cx).abs() <= reach.max(mirror.tol) {
                point.x = mirror.cx;
            }
        }
        point
    }

    pub(super) fn hit(&self, mesh: &Mesh, point: Vec2) -> Option<RayHit> {
        let [x, y, width, height] = self.canvas;
        let p = point - Vec2::new(x, y);
        if p.min_element() < 0.0 || p.x >= width || p.y >= height {
            return None;
        }
        let (origin, direction) = self.camera.ray(p, Vec2::new(width, height));
        mesh.raycast(origin, direction)
    }
}

#[derive(Clone, Copy)]
pub struct Section {
    pub sides: [Vec3; 2],
    normal: Vec3,
}

pub struct Preview {
    stroke: Arc<Stroke>,
    pub rows: Option<Vec<Section>>,
}

impl Preview {
    pub fn quads(&self) -> impl Iterator<Item = [Vec3; 4]> + '_ {
        self.rows.as_deref().unwrap_or_default().windows(2).enumerate().flat_map(|(i, pair)| {
            let [a, b] = pair[0].sides;
            let [d, c] = pair[1].sides;
            let original = [a, b, c, d];
            let reflected = self.stroke.mirror.map(|m| {
                let [ma, mb] = if i == 0
                    && let Some(border) = &self.stroke.border
                {
                    border.points.map(|p| p[1])
                } else {
                    [m.reflect(a), m.reflect(b)]
                };
                [m.reflect(d), m.reflect(c), mb, ma]
            });
            std::iter::once(original).chain(reflected)
        })
    }
}

pub struct Built {
    stroke: Arc<Stroke>,
    rows: Result<Vec<Section>, &'static str>,
}

impl Editor {
    pub(super) fn retopo_finish_strip_stroke(&mut self, stroke: Stroke) {
        if stroke.points.len() < 2 {
            return;
        }
        if self.canvas != stroke.canvas || !stroke.matches(self) {
            self.status = "Strip cancelled because the view or surface changed".into();
            return;
        }
        if let Some(r) = self.retopo.as_mut() {
            r.strip = Some(Preview { stroke: Arc::new(stroke), rows: None });
        }
        self.retopo_refresh_strip();
    }

    pub(crate) fn retopo_refresh_strip(&mut self) {
        if self.job.is_some() {
            return;
        }
        self.retopo_prune_strip();
        let Some(r) = &mut self.retopo else { return };
        let Some(preview) = &mut r.strip else { return };
        preview.rows = None;
        let (stroke, width, segments) = (Arc::clone(&preview.stroke), r.strip_width, r.strip_segments);
        let Some(mesh) = self.snapping_surface() else { return };
        let build = move |mesh: &Mesh| Built { rows: build_rows(&stroke, mesh, width, segments), stroke };
        if mesh.triangle_count() > 100_000 {
            let mesh = mesh.clone();
            self.start_job("Preview retopology strip".into(), Vec::new(), move || {
                Ok(JobResult::RetopoStrip(build(&mesh)))
            });
        } else {
            let built = build(mesh);
            self.status = self.retopo_install_strip(built);
        }
    }

    pub(crate) fn retopo_install_strip(&mut self, built: Built) -> String {
        self.retopo_prune_strip();
        let preview = self.retopo.as_mut().and_then(|r| r.strip.as_mut());
        if let Some(preview) = preview.filter(|p| Arc::ptr_eq(&p.stroke, &built.stroke)) {
            return match built.rows {
                Ok(rows) => {
                    preview.rows = Some(rows);
                    if preview.stroke.border.is_some() {
                        "Strip snapped to the border. Adjust width or segments, then apply.".into()
                    } else {
                        "Strip preview ready. Adjust width or segments, then apply.".into()
                    }
                }
                Err(message) => {
                    preview.rows = None;
                    message.into()
                }
            };
        }
        "Strip preview cancelled".into()
    }

    pub(crate) fn retopo_prune_strip(&mut self) {
        if self.retopo.as_ref().and_then(|r| r.strip.as_ref()).is_some_and(|p| !p.stroke.matches(self)) {
            self.retopo.as_mut().unwrap().strip = None;
        }
    }

    pub(crate) fn retopo_cancel_strip(&mut self) -> bool {
        let cancelled = self.retopo.as_mut().is_some_and(|r| r.strip.take().is_some());
        if cancelled {
            self.status = "Strip preview cancelled".into();
        }
        cancelled
    }

    pub(crate) fn retopo_apply_strip(&mut self) {
        self.retopo_prune_strip();
        if self.job.is_some() {
            return;
        }
        let Some(preview) = self.retopo.as_ref().and_then(|r| r.strip.as_ref()) else { return };
        let Some(rows) = preview.rows.clone() else { return };
        let stroke = Arc::clone(&preview.stroke);
        let border = stroke.border.as_ref();
        let mirror = stroke.mirror;
        let label = if border.is_some() { "Retopo: join strip to border" } else { "Retopo: add strip" };
        self.status = "Could not add the strip to the retopology cage".into();
        if self.retopo_edit(label, |_, cage| append_strip(&rows, cage, mirror, border)) {
            let quads = (rows.len() - 1) * if mirror.is_some() { 2 } else { 1 };
            self.status = if border.is_some() {
                format!("Joined {quads} strip quads to the border")
            } else {
                format!("Added {quads} strip quads")
            };
        }
    }
}

pub(super) fn sample(points: &[Vec2], intervals: usize) -> Option<Vec<Vec2>> {
    let mut distances = vec![0.0];
    for pair in points.windows(2) {
        distances.push(distances.last()? + pair[0].distance(pair[1]));
    }
    let length = *distances.last()?;
    if !length.is_finite() || length <= 0.0 {
        return None;
    }
    let mut edge = 1;
    let mut result = Vec::with_capacity(intervals + 1);
    for i in 0..intervals {
        let at = length * i as f32 / intervals as f32;
        while edge + 1 < points.len() && distances[edge] <= at {
            edge += 1;
        }
        let span = distances[edge] - distances[edge - 1];
        result.push(points[edge - 1].lerp(points[edge], (at - distances[edge - 1]) / span));
    }
    result.push(*points.last()?);
    Some(result)
}

fn project(stroke: &Stroke, mesh: &Mesh, width: f32, segments: usize) -> Option<Vec<Section>> {
    let h = stroke.canvas[3];
    let cast = |point| stroke.hit(mesh, point);
    let steps = segments.clamp(1, MAX_SEGMENTS) * 2;
    let samples = sample(&stroke.points, steps)?;
    let half_width = 0.5 * width * stroke.scale;
    let mut rows = Vec::with_capacity(steps / 2 + 1);
    let mut previous: Option<[Vec2; 2]> = None;
    let mut previous_hit: Option<(Vec3, f32)> = None;
    for (i, &point) in samples.iter().enumerate() {
        let tangent = (samples[(i + 1).min(steps)] - samples[i.saturating_sub(1)]).try_normalize()?;
        let side = tangent.perp() * half_width;
        let border = if i == 0 { stroke.border.as_ref() } else { None };
        let ends = border.map_or([point - side, point + side], |b| b.screen);
        // A tight turn can reverse or cross a rail. Reject the strip so a
        // narrower width or a smoother stroke can restore usable quads.
        if let Some([a, b]) = previous {
            let [d, c] = ends;
            let edges = [b - a, c - b, d - c, a - d];
            if (0..4).any(|j| edges[j].perp_dot(edges[(j + 1) % 4]) >= 0.0) {
                return None;
            }
        }
        previous = Some(ends);
        let center = cast(point)?;
        let sides = match border {
            Some(border) => border.points.map(|p| p[0]),
            None => [cast(ends[0])?.point, cast(ends[1])?.point],
        };
        let sample_half_width = border.map_or(half_width, |b| b.screen[0].distance(b.screen[1]) * 0.5);
        let scale = stroke.camera.world_per_pixel(center.point, h);
        // Avoid joining a foreground surface to a distant hit behind it.
        if sides[0].distance(center.point).max(sides[1].distance(center.point)) > 6.0 * sample_half_width * scale
            || previous_hit.is_some_and(|(prior, prior_scale)| {
                let screen_step = point.distance(samples[i - 1]);
                prior.distance(center.point) > 6.0 * screen_step * scale.max(prior_scale)
            })
        {
            return None;
        }
        previous_hit = Some((center.point, scale));
        // The intervening cross sections also have to hit the source, but
        // only the even sections are needed as cage vertices.
        if i % 2 == 0 {
            rows.push(Section { sides, normal: center.normal });
        }
    }
    Some(rows)
}

fn build_rows(stroke: &Stroke, mesh: &Mesh, width: f32, segments: usize) -> Result<Vec<Section>, &'static str> {
    if let Some(border) = &stroke.border
        && (border.screen[1] - border.screen[0]).perp_dot(stroke.points[1] - stroke.points[0]) >= 0.0
    {
        return Err("Draw away from the border to extend the cage.");
    }
    let mut rows = project(stroke, mesh, width, segments)
        .ok_or("Strip could not fit the visible surface. Narrow it or draw a smoother stroke.")?;
    if let Some(mirror) = stroke.mirror {
        let first_new = usize::from(stroke.border.is_some());
        for row in &mut rows[first_new..] {
            row.sides = row.sides.map(|p| stroke.snap_to_mirror(p));
        }
        if mirror.path_crosses_plane(rows.iter().flat_map(|row| row.sides))
            || rows.iter().any(|row| row.sides.iter().all(|p| p.x == mirror.cx))
        {
            return Err("Draw the strip on one side of the mirror plane, or turn off Mirror across X.");
        }
    }
    Ok(rows)
}

fn append_strip(rows: &[Section], cage: &mut Cage, mirror: Option<Mirror>, border: Option<&Border>) -> bool {
    let mut vertices = Vec::with_capacity(rows.len());
    if let Some(border) = border {
        if !border.still_open(cage) {
            return false;
        }
        vertices.push(border.vertices);
    }
    vertices.extend(rows[vertices.len()..].iter().map(|r| r.sides.map(|p| add_path_vertex(cage, p, mirror))));
    for (i, rows) in rows.windows(2).enumerate() {
        let [a, b] = vertices[i];
        let [d, c] = vertices[i + 1];
        if add_path_quad(cage, [a, b, c, d], rows[0].normal + rows[1].normal, mirror).is_none() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_include_ends_and_ignore_pointer_event_density() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::new(8.0, 0.0)];
        let sampled = sample(&points, 4).unwrap();
        assert_eq!(sampled, [0.0, 2.0, 4.0, 6.0, 8.0].map(|x| Vec2::new(x, 0.0)));
    }

    #[test]
    fn border_is_revalidated_before_adding_strip_vertices() {
        let mut cage = Cage::default();
        let rows = [-1.0, 0.0, 1.0]
            .map(|x| Section { sides: [Vec3::new(x, -0.5, 0.0), Vec3::new(x, 0.5, 0.0)], normal: Vec3::Z });
        assert!(append_strip(&rows[..2], &mut cage, None, None));
        let border = Border {
            vertices: [[2, 2], [3, 3]],
            points: rows[1].sides.map(|p| [p; 2]),
            screen: [Vec2::new(0.0, -0.5), Vec2::new(0.0, 0.5)],
        };
        assert!(append_strip(&rows[1..], &mut cage, None, Some(&border)));
        assert_eq!(cage.edge_faces()[&[2, 3]].len(), 2);
        assert_eq!(cage.positions.len(), 6);
        assert!(!append_strip(&rows[1..], &mut cage, None, Some(&border)));
        assert_eq!(cage.positions.len(), 6);
        assert_eq!(cage.quad_count(), 2);
    }

    #[test]
    fn consecutive_quads_share_an_edge_with_opposite_winding() {
        let mut cage = Cage::default();
        let rows = [0.0, 1.0, 2.0]
            .map(|x| Section { sides: [Vec3::new(x, -0.5, 0.0), Vec3::new(x, 0.5, 0.0)], normal: Vec3::Z });
        assert!(append_strip(&rows, &mut cage, None, None));
        assert_eq!(cage.quad_count(), 2);
        assert_eq!(cage.border_edges().len(), 6);
        assert!(cage.faces.iter().all(|face| {
            let vertices = corners(face);
            let p = |i: usize| cage.positions[vertices[i] as usize];
            (p(1) - p(0)).cross(p(2) - p(1)).z > 0.0
        }));
    }
}
