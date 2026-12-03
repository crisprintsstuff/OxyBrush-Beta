//! A single row of quads projected from a viewport stroke (RFC 0055).

use super::{DrawMode, Editor, Mirror, Vec2, Vec3, add_path_quad, add_path_vertex};
use crate::editor::JobResult;
use oxy_mesh::retopo::Cage;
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

pub struct Stroke {
    pub points: Vec<Vec2>,
    pub(super) mode: DrawMode,
    camera: Camera,
    pub(super) canvas: [f32; 4],
    scale: f32,
    revision: u64,
    surface: Surface,
    pub(super) mirror: Option<Mirror>,
}

impl Stroke {
    pub(super) fn start(ed: &Editor, point: Vec2) -> Option<Self> {
        let surface = ed.surface_piece().filter(|piece| piece.visible)?.id;
        ed.retopo_surface_at(point)?;
        Some(Self {
            points: vec![point],
            mode: ed.retopo.as_ref()?.mode,
            camera: ed.camera,
            canvas: ed.canvas,
            scale: ed.pixels_per_point.max(0.5),
            revision: ed.history.revision(),
            surface: Surface::capture(surface, ed.snapping_surface()?),
            mirror: ed.retopo_mirror(),
        })
    }

    pub(super) fn push(&mut self, point: Vec2) {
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
            && ed.retopo.as_ref().is_some_and(|r| r.mode == self.mode)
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
        self.rows.as_deref().unwrap_or_default().windows(2).flat_map(|pair| {
            let [a, b] = pair[0].sides;
            let [d, c] = pair[1].sides;
            let original = [a, b, c, d];
            let reflected = self.stroke.mirror.map(|m| [d, c, b, a].map(|p| m.reflect(p)));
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
                    "Strip preview ready. Adjust width or segments, then apply.".into()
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
        let mirror = preview.stroke.mirror;
        self.status = "Could not add the strip to the retopology cage".into();
        if self.retopo_edit("Retopo: add strip", |_, cage| append_strip(&rows, cage, mirror)) {
            let quads = (rows.len() - 1) * if mirror.is_some() { 2 } else { 1 };
            self.status = format!("Added {quads} strip quads");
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
        let ends = [point - side, point + side];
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
        let left = cast(ends[0])?.point;
        let right = cast(ends[1])?.point;
        let scale = stroke.camera.world_per_pixel(center.point, h);
        // Avoid joining a foreground surface to a distant hit behind it.
        if left.distance(center.point).max(right.distance(center.point)) > 6.0 * half_width * scale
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
            rows.push(Section { sides: [left, right], normal: center.normal });
        }
    }
    Some(rows)
}

fn build_rows(stroke: &Stroke, mesh: &Mesh, width: f32, segments: usize) -> Result<Vec<Section>, &'static str> {
    let mut rows = project(stroke, mesh, width, segments)
        .ok_or("Strip could not fit the visible surface. Narrow it or draw a smoother stroke.")?;
    if let Some(mirror) = stroke.mirror {
        for row in &mut rows {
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

fn append_strip(rows: &[Section], cage: &mut Cage, mirror: Option<Mirror>) -> bool {
    let vertices: Vec<_> = rows.iter().map(|r| r.sides.map(|p| add_path_vertex(cage, p, mirror))).collect();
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
    use oxy_mesh::retopo::corners;

    #[test]
    fn samples_include_ends_and_ignore_pointer_event_density() {
        let points = [Vec2::ZERO, Vec2::X, Vec2::new(8.0, 0.0)];
        let sampled = sample(&points, 4).unwrap();
        assert_eq!(sampled, [0.0, 2.0, 4.0, 6.0, 8.0].map(|x| Vec2::new(x, 0.0)));
    }

    #[test]
    fn consecutive_quads_share_an_edge_with_opposite_winding() {
        let mut cage = Cage::default();
        let rows = [0.0, 1.0, 2.0]
            .map(|x| Section { sides: [Vec3::new(x, -0.5, 0.0), Vec3::new(x, 0.5, 0.0)], normal: Vec3::Z });
        assert!(append_strip(&rows, &mut cage, None));
        assert_eq!(cage.quad_count(), 2);
        assert_eq!(cage.border_edges().len(), 6);
        assert!(cage.faces.iter().all(|face| {
            let vertices = corners(face);
            let p = |i: usize| cage.positions[vertices[i] as usize];
            (p(1) - p(0)).cross(p(2) - p(1)).z > 0.0
        }));
    }
}
