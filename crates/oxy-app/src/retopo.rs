//! Retopology tool (RFC 0012): draw a new low-polygon mesh of quads by hand
//! over a sculpt, the "live surface".
//!
//! Points snap to the live surface. The new mesh is an ordinary piece
//! ("Retopo") whose mesh is built from a [`Cage`] of explicit quads and
//! triangles; every edit is one undo step (`History::record_cage`), and the
//! cage is saved with the project. Until the first face exists, the loose
//! points are kept here (the "draft") and nothing is in the scene.
//!
//! Controls, with the Retopology window open:
//! - click the surface: place a point; drag a point, edge or face to move it
//!   (a point dropped on another point welds the two);
//! - Shift: preview the quad (or triangle) the nearest open points make;
//!   Shift+click makes it; Shift+drag relaxes the points under the cursor;
//! - Tab+drag a border edge: pull out a new quad from it;
//! - Ctrl+click an edge: insert an edge loop across its quad ring;
//! - Ctrl+Shift+click: delete the point or face under the cursor;
//! - Alt+click a point, edge or face: pin its points (Alt+click again to
//!   unpin); relax leaves pinned points where they are.

use crate::editor::{Drag, Editor};
use glam::{Vec2, Vec3};
use oxy_doc::Piece;
use oxy_history::Step;
use oxy_mesh::Mesh;
use oxy_mesh::raycast::RaycastIndex;
use oxy_mesh::retopo::{Cage, corners};
use std::collections::BTreeMap;

mod contour;
mod slide;
pub(crate) mod strip;
mod strokes;
pub use strokes::StrokeSample;

/// Screen distance (logical points) within which a press picks a point or edge.
pub const PICK_PT: f32 = 9.0;
/// How far (logical points) Shift looks for open points to make a face.
pub const FACE_REACH_PT: f32 = 160.0;
/// A press that moves less than this (logical points) is a click.
const CLICK_PT: f32 = 4.0;
const MAX_EDIT_FACES: usize = 100_000;

/// The tool's state while its window is open.
pub struct Retopo {
    /// The piece new points snap to.
    pub surface: u64,
    /// The piece holding the cage, once it has a face.
    pub cage_piece: Option<u64>,
    /// Original snapping surface when the cage and surface are the same piece.
    edit_surface: Option<Box<Mesh>>,
    /// Loose points placed before the first face.
    pub draft: Cage,
    draft_undo: Vec<Cage>,
    draft_redo: Vec<Cage>,
    draft_transitions: BTreeMap<u64, DraftTransition>,
    guide_history: BTreeMap<u64, Option<Guide>>,
    pub guide_redo: Option<Guide>,
    /// Relax brush: how much each move relaxes (0..=1), and its radius (points).
    pub relax_strength: f32,
    pub relax_radius_pt: f32,
    /// Mirror every action across the X symmetry plane of the surface.
    pub mirror: bool,
    /// Subdivision levels for "Subdivide and project".
    pub project_levels: u32,
    pub mode: DrawMode,
    pub strip_width: f32,
    pub strip_segments: usize,
    pub stroke_segments: usize,
    pub slide_loop: bool,
    pub strip: Option<strip::Preview>,
    pub contour_points: usize,
    pub guide: Option<Guide>,
    /// Where each cage vertex is on screen (window px), None when hidden
    /// behind the surface or off screen. Recomputed when the view or the
    /// cage changes.
    pub screen: Vec<Option<Vec2>>,
    view_key: Option<ViewKey>,
    occluder_indices: Vec<RaycastIndex>,
    /// Faces whose winding faces the current camera.
    front_faces: Vec<bool>,
    pub(crate) visible_edges: Vec<VisibleEdge>,
    /// Bumped on every change to the cage's points.
    generation: u64,
}

pub(crate) struct VisibleEdge {
    pub(crate) vertices: [u32; 2],
    pub(crate) points: [Vec2; 2],
    // Fractions along the original projected edge, for insert-loop and hover.
    pub(crate) range: [f32; 2],
}

struct CageView {
    screen: Vec<Option<Vec2>>,
    front_faces: Vec<bool>,
    edges: Vec<VisibleEdge>,
}

impl Retopo {
    pub(crate) fn visible_edge(&self, a: u32, b: u32) -> Option<&VisibleEdge> {
        let key = [a.min(b), a.max(b)];
        let i = self.visible_edges.binary_search_by_key(&key, |edge| edge.vertices).ok()?;
        self.visible_edges.get(i)
    }

    /// Clip a face with a single visible run of corners along its perimeter.
    pub(crate) fn visible_face(&self, i: usize, corners: &[u32]) -> Option<Vec<Vec2>> {
        if !self.front_faces.get(i).copied().unwrap_or(false) {
            return None;
        }
        let mut points = Vec::with_capacity(corners.len());
        let mut cuts = 0;
        for (&a, &b) in corners.iter().zip(corners.iter().cycle().skip(1)) {
            let pa = *self.screen.get(a as usize)?;
            let pb = *self.screen.get(b as usize)?;
            if let Some(pa) = pa {
                points.push(pa);
            }
            if pa.is_some() != pb.is_some() {
                cuts += 1;
                // A straight cut between several disjoint runs could fill
                // across an occluder. Leave their visible wires independently.
                if cuts > 2 {
                    return None;
                }
                let edge = self.visible_edge(a, b)?;
                let hidden = if pa.is_none() { a } else { b };
                points.push(edge.points[usize::from(hidden == edge.vertices[1])]);
            }
        }
        (points.len() >= 3).then_some(points)
    }
}

/// A scene step that crosses between a loose draft and a real cage piece.
struct DraftTransition {
    piece: u64,
    creates_piece: bool,
    cage: Cage,
    undo: Vec<Cage>,
    redo: Vec<Cage>,
}

/// The last boundary in an ongoing contour or freehand patch.
pub struct Guide {
    pub mode: DrawMode,
    pub points: Vec<Vec3>,
    pub attached: bool,
    pub mirror: Option<Mirror>,
    generation: u64,
    revision: u64,
}

impl Guide {
    fn label(&self) -> &str {
        if self.mode == DrawMode::Contour { "first contour" } else { "first stroke" }
    }

    fn matches(&self, mode: DrawMode, count: usize, generation: u64, revision: u64) -> bool {
        self.mode == mode && self.points.len() == count && self.generation == generation && self.revision == revision
    }
}

#[derive(Clone, PartialEq)]
struct ViewKey {
    camera: oxy_render::Camera,
    canvas: [f32; 4],
    revision: u64,
    generation: u64,
    count: usize,
    occluders: Vec<(u64, u64, u64, u64)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DrawMode {
    Points,
    Contour,
    Strip,
    Strokes,
    Slide,
}

/// A drag in the retopology tool.
pub enum RetopoDrag {
    /// Moving points; `origin` are their positions at the press.
    Move {
        verts: Vec<u32>,
        start: Vec2,
        origin: Vec<Vec3>,
        before: Snapshot,
        moved: bool,
        partners: Vec<Option<u32>>,
    },
    /// Shift held at the press: a click makes the previewed face, a drag relaxes.
    Shift {
        start: Vec2,
        before: Snapshot,
        relaxing: bool,
    },
    /// Tab+drag on a border edge: the new quad follows the pointer.
    Extend {
        a: u32,
        b: u32,
        start: Vec2,
    },
    /// Draw the section plane from a line in the viewport.
    Contour {
        start: Vec2,
    },
    Path(strip::Stroke),
    Slide(slide::SlideDrag),
}

/// The cage (and the piece's mesh) before a drag, for its undo step.
pub struct Snapshot {
    mesh: Option<Mesh>,
    cage: Cage,
}

/// What is under the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Vertex(u32),
    /// An edge and how far along it (0 at the first vertex).
    Edge(u32, u32, f32),
    Face(usize),
}

/// The X mirror plane of the retopology tool: points at exactly mirrored
/// positions are each other's partners; points on the plane are their own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mirror {
    pub cx: f32,
    /// How close (world units) counts as the same position.
    pub tol: f32,
}

impl Mirror {
    pub fn reflect(&self, p: Vec3) -> Vec3 {
        Vec3::new(2.0 * self.cx - p.x, p.y, p.z)
    }

    pub fn reflect_dir(&self, d: Vec3) -> Vec3 {
        Vec3::new(-d.x, d.y, d.z)
    }

    pub fn on_plane(&self, p: Vec3) -> bool {
        (p.x - self.cx).abs() <= self.tol
    }

    fn path_crosses_plane(&self, points: impl IntoIterator<Item = Vec3>) -> bool {
        let mut left = false;
        let mut right = false;
        for point in points {
            left |= point.x < self.cx;
            right |= point.x > self.cx;
        }
        left && right
    }

    /// The vertex at `p` mirrored, if any (`p` itself when on the plane).
    pub fn find(&self, c: &Cage, p: Vec3) -> Option<u32> {
        let q = if self.on_plane(p) { p } else { self.reflect(p) };
        c.positions
            .iter()
            .enumerate()
            .map(|(i, x)| (i, x.distance(q)))
            .filter(|&(_, d)| d <= self.tol)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i as u32)
    }

    /// The partner of vertex `v` (itself when it is on the plane).
    pub fn partner(&self, c: &Cage, v: u32) -> Option<u32> {
        self.find(c, *c.positions.get(v as usize)?)
    }

    /// Weld together vertices at the same position as each of `ps` (a quad
    /// and its mirror image share the vertices on the plane).
    pub fn weld_coincident(&self, c: &mut Cage, ps: &[Vec3]) {
        for &p in ps {
            let near: Vec<u32> = c
                .positions
                .iter()
                .enumerate()
                .filter(|(_, x)| x.distance(p) <= self.tol)
                .map(|(i, _)| i as u32)
                .collect();
            if near.len() >= 2 {
                c.weld(near[0].min(near[1]), near[0].max(near[1]));
            }
        }
    }
}

/// Each new path vertex gets a reflected partner, or shares its index on the seam.
fn add_path_vertex(cage: &mut Cage, point: Vec3, mirror: Option<Mirror>) -> [u32; 2] {
    let vertex = cage.add_vertex(point);
    let partner = mirror.filter(|m| point.x != m.cx).map_or(vertex, |m| cage.add_vertex(m.reflect(point)));
    [vertex, partner]
}

fn add_path_quad(cage: &mut Cage, vertices: [[u32; 2]; 4], outward: Vec3, mirror: Option<Mirror>) -> Option<usize> {
    let primary = vertices.map(|[v, _]| v);
    let face = cage.add_face(&primary, outward)?;
    if let Some(mirror) = mirror {
        let mut reflected = vertices.map(|[_, v]| v);
        reflected.reverse();
        let partner = cage.add_face(&reflected, mirror.reflect_dir(outward))?;
        // Reflection reverses handedness. Adjoining faces must agree on
        // whether both halves need to reverse the supplied winding.
        if (corners(&cage.faces[face])[0] == primary[0]) != (corners(&cage.faces[partner])[0] == reflected[0]) {
            return None;
        }
    }
    Some(face)
}

/// A face's vertices as a sorted set.
fn face_key(c: &[u32]) -> Vec<u32> {
    let mut k = c.to_vec();
    k.sort_unstable();
    k
}

/// Reuse a linked cage, or recover one from the current polygon mesh.
fn ensure_editable_cage(piece: &mut Piece) -> bool {
    let tris = piece.mesh.triangle_count();
    if piece.is_spheres() || piece.link.is_some() || tris == 0 {
        return false;
    }
    if let Some(cage) = piece.cage.as_mut().filter(|c| c.is_linked_to(&piece.mesh)) {
        return cage.faces.len() <= MAX_EDIT_FACES && cage.sync_from(&piece.mesh);
    }
    let min_faces = piece
        .mesh
        .known_polygons()
        .map_or(tris.div_ceil(2), |(quads, ngons)| tris.saturating_sub(quads.len() + ngons.len()));
    if min_faces > MAX_EDIT_FACES {
        return false;
    }
    let cage = oxy_mesh::polyedit::recover_polygon_cage(&piece.mesh);
    if cage.faces.len() > MAX_EDIT_FACES {
        return false;
    }
    piece.cage = Some(cage);
    true
}

impl Editor {
    /// The mirror plane, while mirroring is on.
    pub fn retopo_mirror(&self) -> Option<Mirror> {
        let r = self.retopo.as_ref()?;
        if !r.mirror {
            return None;
        }
        let s = self.surface_piece()?;
        let cx = s.symmetry_center.map_or(0.0, |c| c.x);
        let tol = (s.mesh.bounds().extent().length() * 1e-4).max(1e-6);
        Some(Mirror { cx, tol })
    }

    /// Open the retopology tool. With a retopology piece active, continue
    /// it over the piece it was drawn on; otherwise draw over the active piece.
    pub fn start_retopo(&mut self) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        self.cancel_tube();
        if self.poly_edit.is_some() {
            self.finish_poly_edit();
        }
        self.gizmo = None;
        let active = self.scene.active();
        let active_id = active.id;
        let remembered = self.retopo_last.filter(|&(surface, cage)| {
            (surface == active_id || cage == active_id)
                && self.scene.index_of(surface).is_some()
                && self.scene.index_of(cage).is_some()
        });
        let (surface, cage_piece) = if let Some((surface, cage)) = remembered {
            (surface, Some(cage))
        } else if active.cage.is_some() {
            let surface = self
                .scene
                .pieces
                .iter()
                .filter(|p| p.id != active_id && p.visible && p.cage.is_none())
                .max_by_key(|p| p.mesh.triangle_count())
                .map_or(active_id, |p| p.id);
            (surface, Some(active_id))
        } else {
            (active_id, None)
        };
        self.open_retopo(surface, cage_piece);
    }

    /// Edit the selected mesh in place, using its current surface for snapping.
    pub fn retopo_edit_active(&mut self) {
        if self.job.is_some() {
            self.status = "Wait for the running operation to finish".into();
            return;
        }
        if self.retopo.as_ref().is_some_and(|r| !r.draft.is_empty()) {
            self.status = "Finish the loose retopology points or close the tool before switching meshes".into();
            return;
        }
        let Some(id) = self.scene.try_active().map(|p| p.id) else { return };
        self.pointer_up();
        self.open_retopo(id, Some(id));
    }

    fn open_retopo(&mut self, surface: u64, cage_piece: Option<u64>) {
        if let Some(id) = cage_piece
            && !self.scene.get_mut(id).is_some_and(ensure_editable_cage)
        {
            self.status = format!("Retopology needs an independent mesh with faces (up to {MAX_EDIT_FACES} polygons)");
            return;
        }
        if self.scene.index_of(surface).is_none_or(|i| self.scene.pieces[i].mesh.triangle_count() == 0) {
            self.status = "Retopology needs a piece to draw on".into();
            return;
        }
        self.retopo = Some(Retopo {
            surface,
            cage_piece,
            edit_surface: (cage_piece == Some(surface))
                .then(|| Box::new(self.scene.get(surface).unwrap().mesh.clone())),
            draft: Cage::default(),
            draft_undo: Vec::new(),
            draft_redo: Vec::new(),
            draft_transitions: BTreeMap::new(),
            guide_history: BTreeMap::new(),
            guide_redo: None,
            relax_strength: 0.5,
            relax_radius_pt: 40.0,
            mirror: self.symmetry.x,
            project_levels: 3,
            mode: DrawMode::Points,
            strip_width: 32.0,
            strip_segments: 12,
            stroke_segments: 6,
            slide_loop: true,
            strip: None,
            contour_points: 12,
            guide: None,
            screen: Vec::new(),
            view_key: None,
            occluder_indices: Vec::new(),
            front_faces: Vec::new(),
            visible_edges: Vec::new(),
            generation: 0,
        });
        self.retopo_sync();
        let name = self.scene.index_of(surface).map(|i| self.scene.pieces[i].name.clone()).unwrap_or_default();
        self.status = if cage_piece == Some(surface) {
            format!("Retopology: editing {name}")
        } else {
            format!("Retopology on {name}: click to place points, Shift+click between them to make a quad")
        };
    }

    /// Close the tool. The retopology piece stays in the scene.
    pub fn finish_retopo(&mut self) {
        if matches!(self.drag, Drag::Retopo(_)) {
            self.retopo_pointer_up(false);
        }
        if let Some(r) = self.retopo.take() {
            if let Some(c) = r.cage_piece.filter(|c| *c != r.surface) {
                self.retopo_last = Some((r.surface, c));
            }
            let dots = r.draft.positions.len();
            self.status = if r.cage_piece == Some(r.surface) {
                "Retopology done: edits kept on the piece".into()
            } else if r.cage_piece.is_some() {
                "Retopology done: the new mesh is the Retopo piece".into()
            } else if dots > 0 {
                format!("Retopology closed; {dots} loose point(s) without faces were dropped")
            } else {
                "Retopology closed".into()
            };
        }
    }

    /// The cage being drawn: the retopology piece's, or the draft.
    pub fn retopo_cage(&self) -> Option<&Cage> {
        let r = self.retopo.as_ref()?;
        match r.cage_piece.and_then(|id| self.scene.index_of(id)) {
            Some(i) => self.scene.pieces[i].cage.as_ref(),
            None => Some(&r.draft),
        }
    }

    fn retopo_cage_mut(&mut self) -> Option<&mut Cage> {
        let doc = &mut self.documents[self.active_document];
        let cage_piece = doc.retopo.as_ref()?.cage_piece;
        match cage_piece.and_then(|id| doc.scene.pieces.iter().position(|p| p.id == id)) {
            Some(i) => doc.scene.pieces[i].cage.as_mut(),
            None => doc.retopo.as_mut().map(|r| &mut r.draft),
        }
    }

    /// Bring the cage up to date with its piece (a brush or an undo may
    /// have moved the mesh, or removed the piece).
    pub fn retopo_sync(&mut self) {
        let doc = &mut self.documents[self.active_document];
        let Some(r) = doc.retopo.as_mut() else { return };
        // Redo brought back the piece an undo removed: pick it up again.
        if r.cage_piece.is_none()
            && r.draft.is_empty()
            && let Some((s, c)) = doc.retopo_last
            && s == r.surface
            && doc.scene.pieces.iter().any(|p| p.id == c && p.cage.as_ref().is_some_and(|k| k.is_linked_to(&p.mesh)))
        {
            r.cage_piece = Some(c);
            r.view_key = None;
        }
        let Some(id) = r.cage_piece else { return };
        match doc.scene.pieces.iter_mut().find(|p| p.id == id) {
            Some(p) => {
                let linked = p.cage.as_ref().is_some_and(|c| c.is_linked_to(&p.mesh));
                let synced = ensure_editable_cage(p);
                if !linked {
                    r.view_key = None;
                }
                if !synced {
                    self.retopo = None;
                    self.status = format!("Retopology closed: the mesh is empty or exceeds {MAX_EDIT_FACES} polygons");
                    return;
                }
            }
            None => {
                let doc = &mut self.documents[self.active_document];
                if let Some(r) = doc.retopo.as_mut() {
                    r.cage_piece = None;
                    r.view_key = None;
                }
            }
        }
        if self.surface_piece().is_none() {
            self.retopo = None;
            self.status = "Retopology closed: its surface piece is gone".into();
        }
    }

    fn surface_piece(&self) -> Option<&Piece> {
        let id = self.retopo.as_ref()?.surface;
        self.scene.pieces.iter().find(|p| p.id == id)
    }

    fn bump_generation(&mut self) {
        if let Some(r) = self.retopo.as_mut() {
            r.generation += 1;
            r.strip = None;
            r.guide_redo = None;
        }
    }

    fn snapping_surface(&self) -> Option<&Mesh> {
        self.retopo.as_ref()?.edit_surface.as_deref().or_else(|| self.surface_piece().map(|p| &p.mesh))
    }

    /// The live surface under window pixel `p`: point and normal.
    pub fn retopo_surface_at(&self, p: Vec2) -> Option<(Vec3, Vec3)> {
        let s = self.snapping_surface()?;
        let (o, d) = self.camera.ray(self.canvas_local(p), self.canvas_size());
        s.raycast(o, d).map(|h| (h.point, h.normal))
    }

    /// The nearest point of the live surface along `n` (either way) from `p`.
    fn snap_along(&self, p: Vec3, n: Vec3) -> Vec3 {
        self.project_along(p, n).unwrap_or(p)
    }

    fn project_along(&self, p: Vec3, n: Vec3) -> Option<Vec3> {
        let s = self.snapping_surface()?;
        let n = n.normalize_or(Vec3::Y);
        let a = s.raycast(p, n).map(|h| (h.t, h.point));
        let b = s.raycast(p, -n).map(|h| (h.t, h.point));
        match (a, b) {
            (Some(a), Some(b)) => {
                if a.0 <= b.0 {
                    Some(a.1)
                } else {
                    Some(b.1)
                }
            }
            (Some(a), None) => Some(a.1),
            (None, Some(b)) => Some(b.1),
            (None, None) => None,
        }
    }

    /// Window pixel of a world point, ignoring visibility.
    pub fn retopo_project(&self, p: Vec3) -> Option<Vec2> {
        let s = self.camera.project(p, self.canvas_size())?;
        Some(s + Vec2::new(self.canvas[0], self.canvas[1]))
    }

    /// Refresh drawing and picking together when the camera or geometry changes.
    pub fn retopo_refresh_view(&mut self) {
        let (Some(r), Some(cage)) = (self.retopo.as_ref(), self.retopo_cage()) else { return };
        let overlay_piece = r.cage_piece.filter(|&id| id != r.surface);
        let occluders: Vec<_> = self.scene.pieces.iter().filter(|p| p.visible && Some(p.id) != overlay_piece).collect();
        let key = ViewKey {
            camera: self.camera,
            canvas: self.canvas,
            revision: self.history.revision(),
            generation: r.generation,
            count: cage.positions.len(),
            occluders: occluders
                .iter()
                .map(|p| (p.id, p.mesh.topology_version(), p.mesh.edit_version(), p.mesh.face_version()))
                .collect(),
        };
        if r.view_key.as_ref() == Some(&key) {
            return;
        }
        let rebuilt = r
            .view_key
            .as_ref()
            .is_none_or(|previous| previous.occluders != key.occluders)
            .then(|| occluders.iter().map(|p| RaycastIndex::new(&p.mesh)).collect::<Vec<_>>());
        let indices = rebuilt.as_deref().unwrap_or(&r.occluder_indices);
        let view = self.retopo_compute_screen(cage, &occluders, indices);
        let r = self.retopo.as_mut().unwrap();
        if let Some(rebuilt) = rebuilt {
            r.occluder_indices = rebuilt;
        }
        r.screen = view.screen;
        r.front_faces = view.front_faces;
        r.visible_edges = view.edges;
        r.view_key = Some(key);
    }

    fn retopo_compute_screen(&self, cage: &Cage, occluders: &[&Piece], indices: &[RaycastIndex]) -> CageView {
        use rayon::prelude::*;
        let size = self.canvas_size();
        let origin = Vec2::new(self.canvas[0], self.canvas[1]);
        let camera = self.camera;
        let projection = camera.view_projection(size.x / size.y);
        let inverse = projection.inverse();
        let eye = camera.eye();
        let forward = camera.forward();
        let mut facing = vec![true; cage.positions.len()];
        for face in &cage.faces {
            for &v in corners(face) {
                facing[v as usize] = false;
            }
        }
        let front_faces: Vec<_> = cage
            .faces
            .iter()
            .map(|face| {
                let vertices = corners(face);
                let points: Vec<_> = vertices.iter().map(|&v| cage.positions[v as usize]).collect();
                let toward = if camera.orthographic { -forward } else { eye - points[0] };
                let front = oxy_mesh::retopo::polygon_normal(&points).dot(toward) >= 0.0;
                if front {
                    for &v in vertices {
                        facing[v as usize] = true;
                    }
                }
                front
            })
            .collect();
        let surface = self.surface_piece();
        let tolerance = surface.map_or(1e-6, |p| p.mesh.bounds().extent().length() * 2e-3).max(1e-6);
        let surface_index = surface.and_then(|p| occluders.iter().position(|q| p.id == q.id));
        let project = |p: Vec3| {
            let clip = projection * p.extend(1.0);
            (clip.w > 0.0).then(|| clip.truncate().truncate() / clip.w)
        };
        let to_screen = |ndc: Vec2| (ndc * Vec2::new(0.5, -0.5) + Vec2::splat(0.5)) * size;
        let ray = |p: Vec3, ndc: Vec2| {
            let origin = inverse.project_point3(ndc.extend(0.0));
            let end = inverse.project_point3(ndc.extend(1.0));
            let direction = (end - origin).normalize();
            let limit = (p - origin).dot(direction) - tolerance;
            (origin, direction, limit)
        };
        let visible_at = |p: Vec3, skip: Option<usize>| {
            let ndc = project(p)?;
            let s = to_screen(ndc);
            if s.x < -50.0 || s.y < -50.0 || s.x > size.x + 50.0 || s.y > size.y + 50.0 {
                return None;
            }
            let (eye, direction, limit) = ray(p, ndc);
            let hidden = occluders
                .iter()
                .zip(indices)
                .enumerate()
                .any(|(i, (p, index))| Some(i) != skip && index.blocks_view(&p.mesh, eye, direction, limit));
            (!hidden).then_some(s + origin)
        };
        let screen: Vec<_> = cage
            .positions
            .par_iter()
            .zip(&facing)
            .map(|(&p, &front)| front.then(|| visible_at(p, None)).flatten())
            .collect();
        let mut edges: Vec<_> = cage
            .edge_faces()
            .into_par_iter()
            .filter_map(|(vertices @ [a, b], faces)| {
                if !faces.iter().any(|&f| front_faces[f]) {
                    return None;
                }
                let ends = [screen[a as usize], screen[b as usize]];
                match ends {
                    [Some(a), Some(b)] => Some(VisibleEdge { vertices, points: [a, b], range: [0.0, 1.0] }),
                    [None, None] => None,
                    _ => {
                        // Find the boundary along a partially covered edge.
                        // Query it once per shared edge and reuse it for picking and painting.
                        let first = usize::from(ends[0].is_none());
                        let last = 1 - first;
                        let mut from = cage.positions[vertices[first] as usize];
                        let mut to = cage.positions[vertices[last] as usize];
                        let start = ends[first]?;
                        let ndc = project(to)?;
                        let end = to_screen(ndc) + origin;
                        // A straight cage edge can run under the curved live surface
                        // between its endpoints. Preserve that overlay when the
                        // hidden endpoint was covered by a different piece.
                        let skip_surface = surface_index.filter(|&i| {
                            let (eye, direction, limit) = ray(to, ndc);
                            !indices[i].blocks_view(&occluders[i].mesh, eye, direction, limit)
                        });
                        let mut cut = start;
                        for _ in 0..7 {
                            let middle = from.midpoint(to);
                            if let Some(s) = visible_at(middle, skip_surface) {
                                from = middle;
                                cut = s;
                            } else {
                                to = middle;
                            }
                        }
                        let mut points = [start; 2];
                        points[last] = cut;
                        let mut range = [first as f32; 2];
                        let fraction = edge_fraction(start, end, cut);
                        range[last] = if first == 0 { fraction } else { 1.0 - fraction };
                        Some(VisibleEdge { vertices, points, range })
                    }
                }
            })
            .collect();
        edges.sort_unstable_by_key(|edge| edge.vertices);
        CageView { screen, front_faces, edges }
    }

    /// The point, edge or face of the cage under window pixel `p`.
    pub fn retopo_hit(&self, p: Vec2) -> Option<Hit> {
        let r = self.retopo.as_ref()?;
        let cage = self.retopo_cage()?;
        let reach = PICK_PT * self.pixels_per_point.max(0.5);
        let at = |v: u32| r.screen.get(v as usize).copied().flatten();
        let vertex = (0..cage.positions.len() as u32)
            .filter_map(|v| at(v).map(|s| (v, s.distance(p))))
            .filter(|&(_, d)| d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((v, _)) = vertex {
            return Some(Hit::Vertex(v));
        }
        if let Some(edge) = self.retopo_edge_at(p) {
            return Some(edge);
        }
        cage.faces
            .iter()
            .enumerate()
            .find(|(i, f)| r.visible_face(*i, corners(f)).is_some_and(|pts| inside(&pts, p)))
            .map(|(i, _)| Hit::Face(i))
    }

    /// Pick an edge directly, even when its endpoints are in pick range.
    pub(crate) fn retopo_edge_at(&self, p: Vec2) -> Option<Hit> {
        let r = self.retopo.as_ref()?;
        let reach = PICK_PT * self.pixels_per_point.max(0.5);
        let mut best: Option<(f32, Hit)> = None;
        for VisibleEdge { vertices: [a, b], points: [sa, sb], range: [start, end] } in &r.visible_edges {
            let t = edge_fraction(*sa, *sb, p);
            let d = sa.lerp(*sb, t).distance(p);
            if d <= reach && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, Hit::Edge(*a, *b, start + (end - start) * t)));
            }
        }
        best.map(|(_, hit)| hit)
    }

    /// The face Shift would make at `p`: the nearest open points around
    /// the pointer (four for a quad, else three for a triangle).
    pub fn retopo_face_preview(&self, p: Vec2) -> Option<Vec<u32>> {
        let r = self.retopo.as_ref()?;
        let cage = self.retopo_cage()?;
        let open = cage.open_vertices();
        let reach = FACE_REACH_PT * self.pixels_per_point.max(0.5);
        let mut near: Vec<(u32, f32, Vec2)> = (0..cage.positions.len() as u32)
            .filter(|&v| open[v as usize])
            .filter_map(|v| r.screen.get(v as usize).copied().flatten().map(|s| (v, s.distance(p), s)))
            .filter(|&(_, d, _)| d <= reach)
            .collect();
        near.sort_by(|a, b| a.1.total_cmp(&b.1));
        for n in [4, 3] {
            if near.len() < n {
                continue;
            }
            let mut pick: Vec<(u32, f32, Vec2)> = near[..n].to_vec();
            let c = pick.iter().map(|x| x.2).sum::<Vec2>() / n as f32;
            pick.sort_by(|a, b| (a.2 - c).to_angle().total_cmp(&(b.2 - c).to_angle()));
            let pts: Vec<Vec2> = pick.iter().map(|x| x.2).collect();
            let verts: Vec<u32> = pick.iter().map(|x| x.0).collect();
            if inside(&pts, p) && convex(&pts) && cage.face_winding(&verts, Vec3::Z).is_some() {
                return Some(verts);
            }
        }
        None
    }

    fn snapshot(&self) -> Option<Snapshot> {
        let r = self.retopo.as_ref()?;
        let mesh = r.cage_piece.and_then(|id| self.scene.index_of(id)).map(|i| self.scene.pieces[i].mesh.clone());
        Some(Snapshot { mesh, cage: self.retopo_cage()?.clone() })
    }

    /// Put `cage` in place as one undo step named `label`, given the state
    /// before the change. Rebuilds the piece's mesh when faces changed.
    fn commit_cage(&mut self, label: &str, before: Snapshot, mut cage: Cage) -> bool {
        self.bump_generation();
        let doc = &mut self.documents[self.active_document];
        let cage_piece = doc.retopo.as_ref().and_then(|r| r.cage_piece);
        let piece_index = cage_piece.and_then(|id| doc.scene.index_of(id));
        match piece_index {
            Some(i) => {
                let id = self.scene.pieces[i].id;
                let faces_same = before.cage.faces == cage.faces && cage.is_linked_to(&self.scene.pieces[i].mesh);
                if !faces_same {
                    let piece = &self.scene.pieces[i];
                    let message = if piece.multires.is_some() {
                        Some("Use Keep this level only to change topology on a piece with subdivision levels")
                    } else if piece.mesh.has_uvs() || piece.mesh.hidden().iter().any(|&hidden| hidden) {
                        Some(
                            "Retopology can move points on this mesh. Topology changes require a mesh without UVs or hidden faces",
                        )
                    } else if cage.faces.is_empty() && self.retopo.as_ref().is_some_and(|r| r.surface == id) {
                        Some("Retopology cannot delete the last face of the edited mesh")
                    } else if cage.faces.len() > MAX_EDIT_FACES {
                        Some("Retopology would exceed the polygon limit")
                    } else {
                        None
                    };
                    if let Some(message) = message {
                        if let Some(mesh) = before.mesh {
                            let piece = &mut self.scene.pieces[i];
                            piece.mesh = mesh;
                            piece.mesh.mark_all_dirty();
                            piece.cage = Some(before.cage);
                        }
                        self.status = message.into();
                        return false;
                    }
                }
                if faces_same {
                    // Only points moved (or loose points changed): move the
                    // mesh's vertices, same topology.
                    let p = &mut self.scene.pieces[i];
                    let n = p.mesh.vertex_count();
                    p.mesh.positions.copy_from_slice(&cage.positions[..n]);
                    let all: Vec<u32> = (0..n as u32).collect();
                    p.mesh.update_after_move(&all);
                    p.mesh.tighten_bounds();
                    p.cage = Some(cage);
                    let prev = before.mesh.unwrap_or_else(|| p.mesh.clone());
                    self.history.record_cage(label, id, prev, Some(before.cage));
                } else if let Some(mut mesh) = cage.build_mesh() {
                    let p = &mut self.scene.pieces[i];
                    let source = before.mesh.as_ref().unwrap_or(&p.mesh);
                    if source.is_painted() || source.mask.iter().any(|&m| m != 0.0) {
                        let groups = mesh.groups().to_vec();
                        oxy_topo::transfer_attributes(&[source], &mut mesh);
                        mesh.set_groups(groups);
                    }
                    let prev = p.replace_mesh(mesh);
                    p.cage = Some(cage);
                    self.history.record_cage(label, id, before.mesh.unwrap_or(prev), Some(before.cage));
                } else {
                    // No faces left: the piece goes; its loose points stay as the draft.
                    let piece = self.scene.pieces.remove(i);
                    self.history.record(label, Step::Removed { index: i, piece: Box::new(piece) });
                    let entry = self.history.newest_id().expect("recorded removal");
                    let r = self.retopo.as_mut().unwrap();
                    r.draft_transitions.insert(
                        entry,
                        DraftTransition {
                            piece: id,
                            creates_piece: false,
                            cage: Cage::default(),
                            undo: Vec::new(),
                            redo: Vec::new(),
                        },
                    );
                    r.cage_piece = None;
                    r.draft_undo.clear();
                    r.draft_redo.clear();
                    cage.linked = None;
                    r.draft = cage;
                }
            }
            None => {
                if cage.faces.is_empty() {
                    let doc = &mut self.documents[self.active_document];
                    if let Some(r) = doc.retopo.as_mut() {
                        r.draft_undo.push(before.cage);
                        r.draft_redo.clear();
                        r.draft = cage;
                        doc.history.discard_redo();
                    }
                    return true;
                }
                let Some(mesh) = cage.build_mesh() else { return false };
                let name = self.scene.unique_name("Retopo");
                let mut piece = Piece::new(name, mesh);
                piece.cage = Some(cage);
                let id = piece.id;
                let index = self.scene.pieces.len();
                self.scene.pieces.push(piece);
                self.history.record(label, Step::Inserted { index });
                let entry = self.history.newest_id().expect("recorded insertion");
                let r = self.retopo.as_mut().unwrap();
                r.draft_transitions.insert(
                    entry,
                    DraftTransition {
                        piece: id,
                        creates_piece: true,
                        cage: before.cage,
                        undo: std::mem::take(&mut r.draft_undo),
                        redo: Vec::new(),
                    },
                );
                r.cage_piece = Some(id);
                r.draft = Cage::default();
                r.draft_redo.clear();
                self.retopo_last = Some((r.surface, id));
            }
        }
        true
    }

    /// Change the cage with `f` as one undo step. False if `f` changed nothing.
    pub fn retopo_edit(&mut self, label: &str, f: impl FnOnce(&Editor, &mut Cage) -> bool) -> bool {
        self.retopo_sync();
        let Some(before) = self.snapshot() else { return false };
        let mut cage = before.cage.clone();
        if !f(self, &mut cage) {
            return false;
        }
        self.commit_cage(label, before, cage)
    }

    /// Make the face Shift previews at `p`.
    pub fn retopo_make_face(&mut self, p: Vec2) -> bool {
        self.retopo_refresh_view();
        let Some(verts) = self.retopo_face_preview(p) else { return false };
        let outward = self.retopo_outward(&verts);
        let label = if verts.len() == 4 { "Retopo: add quad" } else { "Retopo: add triangle" };
        let mirror = self.retopo_mirror();
        self.retopo_edit(label, |_, c| {
            // The mirror image's points, found before the face is added.
            let partners: Option<Vec<u32>> = mirror.and_then(|m| verts.iter().map(|&v| m.partner(c, v)).collect());
            if c.add_face(&verts, outward).is_none() {
                return false;
            }
            if let (Some(m), Some(mv)) = (mirror, partners)
                && face_key(&mv) != face_key(&verts)
            {
                c.add_face(&mv, m.reflect_dir(outward));
            }
            true
        })
    }

    /// The direction a new face should face: the surface's normal there,
    /// else towards the camera.
    fn retopo_outward(&self, verts: &[u32]) -> Vec3 {
        let Some(cage) = self.retopo_cage() else { return Vec3::Y };
        let c = verts.iter().map(|&v| cage.positions[v as usize]).sum::<Vec3>() / verts.len() as f32;
        let toward_camera = -self.camera.forward();
        self.retopo_project(c)
            .and_then(|s| self.retopo_surface_at(s))
            .map(|(_, n)| if n.dot(toward_camera) < 0.0 { -n } else { n })
            .unwrap_or(toward_camera)
    }

    /// Insert an edge loop through edge `(a, b)` at `t`; new points snap to the surface.
    pub fn retopo_insert_loop(&mut self, a: u32, b: u32, t: f32) -> bool {
        let mirror = self.retopo_mirror();
        self.retopo_edit("Retopo: insert loop", |ed, c| {
            let mirrored = mirror.and_then(|m| Some((m.partner(c, a)?, m.partner(c, b)?)));
            let mut new = c.insert_loop(a, b, t);
            if new.is_empty() {
                return false;
            }
            // The mirror image's loop, unless the first one already crossed it.
            if let Some((ma, mb)) = mirrored
                && [ma.min(mb), ma.max(mb)] != [a.min(b), a.max(b)]
                && c.edges().contains(&[ma.min(mb), ma.max(mb)])
            {
                new.extend(c.insert_loop(ma, mb, t));
            }
            let before: Vec<Vec3> = new.iter().map(|&v| c.positions[v as usize]).collect();
            for &v in &new {
                let p = c.positions[v as usize];
                c.positions[v as usize] = ed.snap_along(p, vertex_normal(c, v));
            }
            // Keep the two sides exact mirror images after snapping.
            if let Some(m) = mirror {
                symmetrize(c, &new, &before, m);
            }
            true
        })
    }

    /// Delete what is under window pixel `p`: a point (and its faces), or a face.
    /// Pin the points of the point, edge or face at `p` (and their mirror
    /// images), or unpin them if they all are already. One undo step.
    pub fn retopo_pin_at(&mut self, p: Vec2) -> bool {
        let mirror = self.retopo_mirror();
        let Some(hit) = self.retopo_hit(p) else { return false };
        self.retopo_edit("Retopo: pin points", |_, c| {
            let mut verts: Vec<u32> = match hit {
                Hit::Vertex(v) => vec![v],
                Hit::Edge(a, b, _) => vec![a, b],
                Hit::Face(f) => corners(&c.faces[f]).to_vec(),
            };
            if let Some(m) = mirror {
                let partners: Vec<u32> = verts.iter().filter_map(|&v| m.partner(c, v)).collect();
                verts.extend(partners);
            }
            let pin = !verts.iter().all(|&v| c.is_pinned(v));
            for v in verts {
                c.set_pinned(v, pin);
            }
            true
        })
    }

    /// Unpin every point. One undo step; false if nothing was pinned.
    pub fn retopo_unpin_all(&mut self) -> bool {
        self.retopo_edit("Retopo: unpin all", |_, c| {
            let any = c.pinned_count() > 0;
            c.pinned.clear();
            any
        })
    }

    pub fn retopo_delete_at(&mut self, p: Vec2) -> bool {
        let mirror = self.retopo_mirror();
        match self.retopo_hit(p) {
            Some(Hit::Vertex(v)) => self.retopo_edit("Retopo: delete point", |_, c| {
                let mv = mirror.and_then(|m| m.partner(c, v)).filter(|&w| w != v);
                // The higher index first: removing a vertex renumbers the last one.
                let mut gone = vec![v];
                gone.extend(mv);
                gone.sort_unstable_by(|x, y| y.cmp(x));
                for g in gone {
                    c.remove_vertex(g);
                }
                true
            }),
            Some(Hit::Face(f)) => self.retopo_edit("Retopo: delete face", |_, c| {
                let key = face_key(corners(&c.faces[f]));
                let mirrored: Option<Vec<u32>> =
                    mirror.and_then(|m| corners(&c.faces[f]).iter().map(|&v| m.partner(c, v)).collect());
                let mut gone = vec![f];
                if let Some(mk) = mirrored.map(|v| face_key(&v)).filter(|mk| *mk != key)
                    && let Some(g) = c.faces.iter().position(|x| face_key(corners(x)) == mk)
                {
                    gone.push(g);
                }
                gone.sort_unstable_by(|x, y| y.cmp(x));
                for g in gone {
                    c.remove_face(g);
                }
                true
            }),
            Some(Hit::Edge(a, b, _)) => self.retopo_edit("Retopo: delete faces", |_, c| {
                let mut edges = vec![(a, b)];
                if let Some(m) = mirror
                    && let (Some(ma), Some(mb)) = (m.partner(c, a), m.partner(c, b))
                {
                    edges.push((ma, mb));
                }
                let before = c.faces.len();
                c.faces.retain(|f| {
                    let k = corners(f);
                    !edges.iter().any(|&(x, y)| k.contains(&x) && k.contains(&y))
                });
                c.faces.len() != before
            }),
            None => false,
        }
    }

    /// Pointer press with the tool open. True if handled (always, so the
    /// sculpt under the cursor is never changed by accident).
    pub(crate) fn retopo_pointer_down(&mut self, p: Vec2) -> bool {
        if self.retopo.is_none() {
            return false;
        }
        self.retopo_sync();
        if self.retopo.is_none() {
            return false;
        }
        self.retopo_refresh_view();
        let m = self.active_modifiers();
        if m.ctrl && m.shift {
            self.retopo_delete_at(p);
            return true;
        }
        if m.alt && !m.ctrl && !m.shift && self.retopo_pin_at(p) {
            return true;
        }
        if m.ctrl {
            if let Some(Hit::Edge(a, b, t)) = self.retopo_hit(p) {
                self.retopo_insert_loop(a, b, t);
            }
            return true;
        }
        let mode = self.retopo.as_ref().unwrap().mode;
        if mode != DrawMode::Points && !m.shift && !m.alt && !self.tab_held {
            if self.job.is_some() {
                self.status = "Wait for the running operation to finish".into();
            } else if mode == DrawMode::Contour {
                self.drag = Drag::Retopo(Box::new(RetopoDrag::Contour { start: p }));
            } else if mode == DrawMode::Slide {
                if let Some(Hit::Edge(a, b, _)) = self.retopo_edge_at(p) {
                    self.retopo_start_slide(p, a, b);
                } else if self.retopo_surface_at(p).is_none() {
                    self.drag = Drag::Orbit;
                } else {
                    self.status = "Drag across a visible cage edge to slide it.".into();
                }
            } else if let Some(mut stroke) = strip::Stroke::start(self, p) {
                if mode == DrawMode::Strip
                    && let Err(message) = stroke.snap_start(self, p)
                {
                    self.retopo_cancel_strip();
                    self.status = message.into();
                    return true;
                }
                self.drag = Drag::Retopo(Box::new(RetopoDrag::Path(stroke)));
            } else {
                self.drag = Drag::Orbit;
            }
            return true;
        }
        let Some(before) = self.snapshot() else { return true };
        if m.shift {
            self.drag = Drag::Retopo(Box::new(RetopoDrag::Shift { start: p, before, relaxing: false }));
            return true;
        }
        let hit = self.retopo_hit(p);
        if self.tab_held {
            if let Some(Hit::Edge(a, b, _)) = hit
                && self.retopo_cage().is_some_and(|c| c.border_edges().contains(&[a.min(b), a.max(b)]))
            {
                self.drag = Drag::Retopo(Box::new(RetopoDrag::Extend { a, b, start: p }));
            }
            return true;
        }
        let verts: Vec<u32> = match hit {
            Some(Hit::Vertex(v)) => vec![v],
            Some(Hit::Edge(a, b, _)) => vec![a, b],
            Some(Hit::Face(f)) => self.retopo_cage().map(|c| corners(&c.faces[f]).to_vec()).unwrap_or_default(),
            None => {
                // On the surface: a new point (drag to place it). Elsewhere: orbit.
                if self.retopo_surface_at(p).is_none() {
                    self.drag = Drag::Orbit;
                    return true;
                }
                let Some(v) = self.retopo_add_point_live(p) else { return true };
                vec![v]
            }
        };
        let origin: Vec<Vec3> = {
            let c = self.retopo_cage().unwrap();
            verts.iter().map(|&v| c.positions[v as usize]).collect()
        };
        let partners: Vec<Option<u32>> = match (self.retopo_mirror(), self.retopo_cage()) {
            (Some(m), Some(c)) => verts.iter().map(|&v| m.partner(c, v)).collect(),
            _ => vec![None; verts.len()],
        };
        // A new point's press already changed the cage: take the snapshot
        // from before it, so placing and moving it is one undo step.
        self.drag =
            Drag::Retopo(Box::new(RetopoDrag::Move { verts, start: p, origin, before, moved: false, partners }));
        true
    }

    /// Add a point without an undo step (it is part of the drag that follows).
    fn retopo_add_point_live(&mut self, p: Vec2) -> Option<u32> {
        let (mut at, _) = self.retopo_surface_at(p)?;
        let mirror = self.retopo_mirror();
        // Close to the mirror plane: onto it (one point, shared by both sides).
        let near_plane = 6.0 * self.pixels_per_point.max(0.5) * self.camera.world_per_pixel(at, self.canvas_size().y);
        let on_plane = mirror.is_some_and(|m| (at.x - m.cx).abs() <= near_plane);
        if let (true, Some(m)) = (on_plane, mirror) {
            at.x = m.cx;
        }
        let c = self.retopo_cage_mut()?;
        let v = c.add_vertex(at);
        if let (false, Some(m)) = (on_plane, mirror) {
            c.add_vertex(m.reflect(at));
        }
        self.bump_generation();
        self.retopo_refresh_view();
        Some(v)
    }

    /// Move cage points (and the matching mesh vertices) without an undo step.
    fn retopo_set_points(&mut self, moves: &[(u32, Vec3)]) {
        let Some(r) = self.retopo.as_ref() else { return };
        let piece = r.cage_piece.and_then(|id| self.scene.pieces.iter().position(|p| p.id == id));
        if let Some(c) = self.retopo_cage_mut() {
            for &(v, p) in moves {
                if let Some(x) = c.positions.get_mut(v as usize) {
                    *x = p;
                }
            }
        }
        if let Some(i) = piece {
            let mesh = &mut self.scene.pieces[i].mesh;
            let n = mesh.vertex_count() as u32;
            let moved: Vec<u32> = moves
                .iter()
                .filter(|(v, _)| *v < n)
                .map(|&(v, p)| {
                    mesh.positions[v as usize] = p;
                    v
                })
                .collect();
            if !moved.is_empty() {
                mesh.update_after_move(&moved);
            }
        }
        self.bump_generation();
    }

    /// Pointer motion with a retopology drag. True if one is active.
    pub(crate) fn retopo_pointer_moved(&mut self, pos: Vec2) -> bool {
        let Drag::Retopo(d) = &mut self.drag else { return false };
        let click = CLICK_PT * self.pixels_per_point.max(0.5);
        match d.as_mut() {
            RetopoDrag::Move { verts, start, origin, moved, partners, .. } => {
                if !*moved && pos.distance(*start) < click {
                    return true;
                }
                *moved = true;
                let delta = pos - *start;
                let (verts, origin, partners) = (verts.clone(), origin.clone(), partners.clone());
                let mirror = self.retopo_mirror();
                // Each point follows the pointer on screen and lands on the surface.
                let mut moves: Vec<(u32, Vec3)> = Vec::new();
                for ((&v, &o), &partner) in verts.iter().zip(&origin).zip(&partners) {
                    let Some(s) = self.retopo_project(o) else { continue };
                    let Some((mut p, _)) = self.retopo_surface_at(s + delta) else { continue };
                    match (mirror, partner) {
                        // On the plane: slides along it.
                        (Some(m), Some(w)) if w == v => p.x = m.cx,
                        // Its mirror image follows (unless it is being dragged too).
                        (Some(m), Some(w)) if !verts.contains(&w) => moves.push((w, m.reflect(p))),
                        _ => {}
                    }
                    moves.push((v, p));
                }
                self.retopo_set_points(&moves);
                true
            }
            RetopoDrag::Shift { start, relaxing, .. } => {
                if !*relaxing && pos.distance(*start) < click {
                    return true;
                }
                *relaxing = true;
                self.retopo_relax_at(pos);
                true
            }
            RetopoDrag::Path(stroke) => {
                stroke.push(pos);
                true
            }
            RetopoDrag::Slide(_) => self.retopo_update_slide(pos),
            RetopoDrag::Extend { .. } | RetopoDrag::Contour { .. } => true,
        }
    }

    /// One relax step on the points within the relax radius of `pos`.
    pub fn retopo_relax_at(&mut self, pos: Vec2) {
        self.retopo_refresh_view();
        let Some(r) = self.retopo.as_ref() else { return };
        let radius = r.relax_radius_pt * self.pixels_per_point.max(0.5);
        let strength = r.relax_strength;
        let under: Vec<u32> = r
            .screen
            .iter()
            .enumerate()
            .filter_map(|(v, s)| s.filter(|s| s.distance(pos) <= radius).map(|_| v as u32))
            .collect();
        let Some(mut cage) = self.retopo_cage().cloned() else { return };
        let mirror = self.retopo_mirror();
        let partners: Vec<Option<u32>> = match mirror {
            Some(m) => under.iter().map(|&v| m.partner(&cage, v)).collect(),
            None => Vec::new(),
        };
        let moved = cage.relax(&under, strength);
        let mut moves: Vec<(u32, Vec3)> = Vec::new();
        for &v in &moved {
            let mut p = self.snap_along(cage.positions[v as usize], vertex_normal(&cage, v));
            if let Some(m) = mirror {
                let partner = under.iter().position(|&u| u == v).and_then(|i| partners[i]);
                match partner {
                    Some(w) if w == v => p.x = m.cx,
                    Some(w) if !under.contains(&w) => moves.push((w, m.reflect(p))),
                    _ => {}
                }
            }
            moves.push((v, p));
        }
        self.retopo_set_points(&moves);
    }

    /// The quad a Tab+drag from edge `(a, b)` to `pos` would add: the new
    /// points next to `a` and `b`, on the surface.
    pub fn retopo_extend_points(&self, a: u32, b: u32, start: Vec2, pos: Vec2) -> Option<(Vec3, Vec3)> {
        let c = self.retopo_cage()?;
        let delta = pos - start;
        let pa = self.retopo_project(c.positions[a as usize])? + delta;
        let pb = self.retopo_project(c.positions[b as usize])? + delta;
        Some((self.retopo_surface_at(pa)?.0, self.retopo_surface_at(pb)?.0))
    }

    /// Flatten the displayed level explicitly before changing its topology.
    pub fn retopo_keep_level(&mut self) {
        if let Some(index) = self.retopo.as_ref().and_then(|r| r.cage_piece).and_then(|id| self.scene.index_of(id)) {
            self.scene.set_active(index);
            self.keep_level_only();
            self.retopo_sync();
        }
    }

    /// Give the retopology piece `levels` subdivision levels, each projected
    /// onto the surface, in the background: level 1 stays the drawn quad
    /// mesh, the top level carries the sculpt's detail. One undo step.
    pub fn retopo_project_detail(&mut self, levels: u32) {
        self.retopo_sync();
        let Some(r) = self.retopo.as_ref() else { return };
        let (Some(cage_id), surface_id) = (r.cage_piece, r.surface) else {
            self.status = "Draw some quads first, then project the detail onto them".into();
            return;
        };
        if cage_id == surface_id {
            self.status = "Subdivide and project needs a separate reference surface".into();
            return;
        }
        let (Some(ci), Some(si)) = (self.scene.index_of(cage_id), self.scene.index_of(surface_id)) else { return };
        if self.scene.pieces[ci].multires.is_some() {
            self.status =
                "This retopology mesh already has subdivision levels: undo, or delete them, to project again".into();
            return;
        }
        let levels = levels.clamp(1, 5);
        let tris = self.scene.pieces[ci].mesh.triangle_count() * 4usize.pow(levels);
        if self.max_triangles > 0 && tris > self.max_triangles {
            self.status =
                format!("{levels} levels would make {tris} triangles (limit {}): try fewer", self.max_triangles);
            return;
        }
        if self.job.is_some() {
            self.status = "Another operation is still running".into();
            return;
        }
        self.pointer_up();
        // The job's result goes to the active piece.
        self.scene.set_active(ci);
        let base = self.scene.pieces[ci].mesh.clone();
        let surface = self.scene.pieces[si].mesh.clone();
        // Quad levels follow the drawn quads (Catmull–Clark), unless
        // triangle levels are chosen.
        let stack = self.new_level_stack(&self.scene.pieces[ci]);
        self.start_job(format!("Project detail ({levels} levels)"), Vec::new(), move || {
            let sources = [&surface];
            let projector = oxy_topo::SurfaceProjector::new(&sources);
            let mut mesh = base;
            let mut mr = stack;
            for _ in 0..levels {
                // Not `add_level`, which would first spread this level's
                // projection down into the drawn quads.
                let prepared = mr.prepare_attributes(&mesh);
                mesh = Mesh::from_data(mr.add_level_prepared(prepared));
                mr.bind(&mesh);
                projector.project(&mut mesh);
                mr.set_active_positions(&mesh);
            }
            Ok(crate::editor::JobResult::Levels { mesh, multires: Some(mr), previous: None, strokes: None })
        });
        self.status = format!("Projecting the sculpt onto the retopology mesh ({levels} levels, {tris} triangles)…");
    }

    fn retopo_set_guide(&mut self, mode: DrawMode, points: Vec<Vec3>, attached: bool, mirror: Option<Mirror>) {
        if !attached {
            self.history.discard_redo();
        }
        let entry = attached.then(|| self.history.newest_id()).flatten();
        let revision = self.history.revision();
        if let Some(r) = self.retopo.as_mut() {
            if let Some(id) = entry {
                r.guide_history.insert(id, r.guide.take());
            }
            r.guide_redo = None;
            r.guide = Some(Guide { mode, points, attached, mirror, generation: r.generation, revision });
        }
    }

    pub(crate) fn retopo_after_history(&mut self) {
        let revision = self.history.revision();
        if let Some((entry, undone)) = self.history.last_moved()
            && let Some(r) = self.retopo.as_mut()
        {
            if let Some(transition) = r.draft_transitions.get_mut(&entry) {
                let draft = transition.creates_piece == undone;
                r.cage_piece = (!draft).then_some(transition.piece);
                std::mem::swap(&mut r.draft, &mut transition.cage);
                std::mem::swap(&mut r.draft_undo, &mut transition.undo);
                std::mem::swap(&mut r.draft_redo, &mut transition.redo);
                r.generation += 1;
                r.view_key = None;
            }
            if let Some(prior) = r.guide_history.get_mut(&entry) {
                std::mem::swap(&mut r.guide, prior);
                if let Some(anchor) = &mut r.guide {
                    anchor.generation = r.generation;
                    anchor.revision = revision;
                }
            }
        }
        self.retopo_sync();
    }

    pub(crate) fn retopo_draft_can_step(&self, undo: bool) -> bool {
        let Some(r) = &self.retopo else { return false };
        if undo {
            r.guide.as_ref().is_some_and(|anchor| !anchor.attached)
                || (r.cage_piece.is_none() && !r.draft_undo.is_empty())
        } else {
            r.guide_redo.is_some() || (r.cage_piece.is_none() && !r.draft_redo.is_empty())
        }
    }

    /// Undo or redo draft work that has not yet added a face to the scene.
    pub(crate) fn retopo_step_draft(&mut self, undo: bool) -> bool {
        let revision = self.history.revision();
        let Some(r) = self.retopo.as_mut() else { return false };
        if undo && r.guide.as_ref().is_some_and(|anchor| !anchor.attached) {
            let guide = r.guide.take().unwrap();
            let status = format!("Undid Retopo: {}", guide.label());
            r.guide_redo = Some(guide);
            self.status = status;
            return true;
        }
        if !undo
            && r.draft_redo.is_empty()
            && let Some(mut anchor) = r.guide_redo.take()
        {
            anchor.generation = r.generation;
            anchor.revision = revision;
            let status = format!("Redid Retopo: {}", anchor.label());
            r.guide = Some(anchor);
            self.status = status;
            return true;
        }
        if r.cage_piece.is_some() {
            return false;
        }
        let (from, to, label) = if undo {
            (&mut r.draft_undo, &mut r.draft_redo, "Undid Retopo draft edit")
        } else {
            (&mut r.draft_redo, &mut r.draft_undo, "Redid Retopo draft edit")
        };
        let Some(cage) = from.pop() else { return false };
        to.push(std::mem::replace(&mut r.draft, cage));
        r.generation += 1;
        self.status = label.into();
        true
    }

    /// Esc during a drag: put the cage back as it was at the press.
    pub(crate) fn retopo_cancel_drag(&mut self) {
        let Drag::Retopo(d) = std::mem::replace(&mut self.drag, Drag::None) else { return };
        let before = match *d {
            RetopoDrag::Move { before, .. } | RetopoDrag::Shift { before, .. } => before,
            RetopoDrag::Slide(slide) => slide.before,
            RetopoDrag::Extend { .. } | RetopoDrag::Contour { .. } | RetopoDrag::Path(_) => {
                self.status = "Cancelled".into();
                return;
            }
        };
        let piece = self.retopo.as_ref().and_then(|r| r.cage_piece).and_then(|id| self.scene.index_of(id));
        match (piece, before.mesh) {
            (Some(i), Some(mesh)) => {
                let p = &mut self.scene.pieces[i];
                p.mesh = mesh;
                p.mesh.mark_all_dirty();
                p.cage = Some(before.cage);
            }
            _ => {
                if let Some(r) = self.retopo.as_mut() {
                    r.draft = before.cage;
                }
            }
        }
        self.bump_generation();
        self.status = "Cancelled".into();
    }

    /// Release with the tool open. True if a retopology drag ended.
    pub(crate) fn retopo_pointer_up(&mut self, background: bool) -> bool {
        let Drag::Retopo(_) = &self.drag else { return false };
        let Drag::Retopo(d) = std::mem::replace(&mut self.drag, Drag::None) else { unreachable!() };
        let pos = self.pointer;
        match *d {
            RetopoDrag::Move { verts, before, moved, .. } => {
                let Some(mut cage) = self.retopo_cage().cloned() else { return true };
                let added = cage.positions.len() > before.cage.positions.len();
                let mut label = if added { "Retopo: add point" } else { "Retopo: move" };
                // A single point dropped on another one welds the two.
                if moved
                    && verts.len() == 1
                    && let Some(p) = pos
                {
                    self.retopo_refresh_view();
                    let reach = PICK_PT * self.pixels_per_point.max(0.5);
                    let v = verts[0];
                    let target = self.retopo.as_ref().and_then(|r| {
                        r.screen
                            .iter()
                            .enumerate()
                            .filter(|&(w, s)| w as u32 != v && s.is_some_and(|s| s.distance(p) <= reach))
                            .min_by(|x, y| x.1.unwrap().distance(p).total_cmp(&y.1.unwrap().distance(p)))
                            .map(|(w, _)| w as u32)
                    });
                    if let Some(w) = target {
                        // The mirror images, by position, before renumbering.
                        let mirror = self.retopo_mirror();
                        let mirrored = mirror
                            .map(|m| (m.reflect(cage.positions[v as usize]), m.reflect(cage.positions[w as usize]), m));
                        cage.weld(w, v);
                        if let Some((pv, pw, m)) = mirrored
                            && let (Some(mv), Some(mw)) = (m.find(&cage, m.reflect(pv)), m.find(&cage, m.reflect(pw)))
                            && mv != mw
                        {
                            cage.weld(mw, mv);
                        }
                        label = "Retopo: weld";
                    }
                }
                if moved || added {
                    self.commit_cage(label, before, cage);
                }
            }
            RetopoDrag::Shift { before, relaxing, .. } => {
                if relaxing {
                    if let Some(cage) = self.retopo_cage().cloned() {
                        self.commit_cage("Retopo: relax", before, cage);
                    }
                } else if let Some(p) = pos {
                    self.retopo_make_face(p);
                }
            }
            RetopoDrag::Slide(slide) => {
                if let Some(cage) = self.retopo_cage()
                    && cage.positions != slide.before.cage.positions
                    && self.commit_cage("Retopo: edge slide", slide.before, cage.clone())
                {
                    self.status = "Applied retopology edge slide".into();
                }
            }
            RetopoDrag::Path(mut stroke) => {
                if let Some(end) = pos {
                    stroke.push(end);
                    if stroke.mode == DrawMode::Strokes {
                        self.retopo_draw_stroke(stroke, background);
                    } else {
                        self.retopo_finish_strip_stroke(stroke);
                    }
                }
                return true;
            }
            RetopoDrag::Contour { start } => {
                if let Some(end) = pos {
                    self.retopo_cut_contour(start, end, background);
                }
                // Only the completed contour operation changes the cage.
                return true;
            }
            RetopoDrag::Extend { a, b, start } => {
                let far_enough = pos.is_some_and(|p| p.distance(start) >= CLICK_PT * self.pixels_per_point.max(0.5));
                let points = pos.filter(|_| far_enough).and_then(|p| self.retopo_extend_points(a, b, start, p));
                if far_enough && points.is_none() {
                    // Both new points must land on the model; say so rather
                    // than dropping the drag without a word.
                    self.status = "Retopo: the new quad would leave the model; drag less far".into();
                }
                if let Some((pa, pb)) = points {
                    let mirror = self.retopo_mirror();
                    self.retopo_edit("Retopo: extend", |_, c| {
                        let (mut pa, mut pb) = (pa, pb);
                        let mirrored = mirror.and_then(|m| Some((m.partner(c, a)?, m.partner(c, b)?, m)));
                        // A corner on the plane extends along the plane.
                        if let Some((ma, mb, m)) = mirrored {
                            if ma == a {
                                pa.x = m.cx;
                            }
                            if mb == b {
                                pb.x = m.cx;
                            }
                        }
                        if c.extend(a, b, pa, pb).is_none() {
                            return false;
                        }
                        if let Some((ma, mb, m)) = mirrored
                            && [ma.min(mb), ma.max(mb)] != [a.min(b), a.max(b)]
                            && c.border_edges().contains(&[ma.min(mb), ma.max(mb)])
                        {
                            c.extend(ma, mb, m.reflect(pa), m.reflect(pb));
                            // New points on the plane are shared by both quads.
                            m.weld_coincident(c, &[pa, pb]);
                        }
                        true
                    });
                }
            }
        }
        self.bump_generation();
        true
    }
}

/// After snapping the new vertices `new` (whose positions before snapping
/// were `before`), make mirror pairs exact again: the one on the +X side
/// keeps its snapped position and its partner takes the reflection; ones
/// that were on the plane stay on it.
fn symmetrize(c: &mut Cage, new: &[u32], before: &[Vec3], m: Mirror) {
    for (i, &v) in new.iter().enumerate() {
        if m.on_plane(before[i]) {
            c.positions[v as usize].x = m.cx;
            continue;
        }
        if before[i].x < m.cx {
            continue;
        }
        let want = m.reflect(before[i]);
        if let Some(j) = before.iter().position(|b| b.distance(want) <= m.tol) {
            c.positions[new[j] as usize] = m.reflect(c.positions[v as usize]);
        }
    }
}

/// Normals of all cage vertices (loose points: zero, so they never count as facing away).
fn vertex_normals(c: &Cage) -> Vec<Vec3> {
    let mut n = vec![Vec3::ZERO; c.positions.len()];
    for f in &c.faces {
        let k = corners(f);
        let pts: Vec<Vec3> = k.iter().map(|&i| c.positions[i as usize]).collect();
        let fnormal = oxy_mesh::retopo::polygon_normal(&pts).normalize_or_zero();
        for &i in k {
            n[i as usize] += fnormal;
        }
    }
    n.iter().map(|x| x.normalize_or_zero()).collect()
}

/// Average normal of the faces around cage vertex `v` (zero for a loose point).
pub fn vertex_normal(c: &Cage, v: u32) -> Vec3 {
    let mut n = Vec3::ZERO;
    for f in &c.faces {
        let k = corners(f);
        if k.contains(&v) {
            let pts: Vec<Vec3> = k.iter().map(|&i| c.positions[i as usize]).collect();
            n += oxy_mesh::retopo::polygon_normal(&pts).normalize_or_zero();
        }
    }
    n.normalize_or(Vec3::Y)
}

fn edge_fraction(a: Vec2, b: Vec2, p: Vec2) -> f32 {
    let ab = b - a;
    ((p - a).dot(ab) / ab.length_squared().max(1e-6)).clamp(0.0, 1.0)
}

/// Whether `p` is inside the polygon `pts` (any winding).
pub fn inside(pts: &[Vec2], p: Vec2) -> bool {
    let mut sign = 0.0f32;
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        let c = (b - a).perp_dot(p - a);
        if c.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    sign != 0.0
}

/// Whether the polygon `pts` is convex (and not degenerate).
fn convex(pts: &[Vec2]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..pts.len() {
        let (a, b, c) = (pts[i], pts[(i + 1) % pts.len()], pts[(i + 2) % pts.len()]);
        let z = (b - a).perp_dot(c - b);
        if z.abs() < 1e-3 {
            return false;
        }
        if sign == 0.0 {
            sign = z.signum();
        } else if z.signum() != sign {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::PointerButton;

    /// The tool open on a sphere, without mirroring (tests that want it turn it on).
    fn editor() -> Editor {
        let mut e = Editor::for_tests();
        e.start_retopo();
        let r = e.retopo.as_mut().expect("tool open");
        r.mirror = false;
        e
    }

    fn click(e: &mut Editor, p: Vec2) {
        e.pointer = Some(p);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
    }

    #[test]
    fn contour_drags_form_a_quad_strip_and_undo_one_cut() {
        let mut e = editor();
        e.retopo.as_mut().unwrap().mode = DrawMode::Contour;
        let cut = |e: &mut Editor, y| drag(e, Vec2::new(320.0, y), Vec2::new(480.0, y));
        cut(&mut e, 270.0);
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.retopo.as_ref().unwrap().guide.as_ref().expect("first ring").points.len(), 12);
        assert!(e.can_undo());
        e.undo();
        assert!(e.retopo.as_ref().unwrap().guide.is_none());
        assert!(e.can_redo());
        e.redo();
        assert_eq!(e.retopo.as_ref().unwrap().guide.as_ref().expect("restored ring").points.len(), 12);

        cut(&mut e, 300.0);
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 12, "{}", e.status);
        e.undo();
        assert!(e.retopo.as_ref().unwrap().guide.as_ref().is_some_and(|anchor| !anchor.attached));
        assert_eq!(e.scene.pieces.len(), 1);
        e.redo();
        assert!(e.retopo.as_ref().unwrap().guide.as_ref().is_some_and(|anchor| anchor.attached));
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 12);
        cut(&mut e, 330.0);
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 24, "{}", e.status);
        assert_eq!(e.retopo_cage().unwrap().border_edges().len(), 24);
        e.undo();
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 12);
        e.redo();
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 24);
    }

    #[test]
    fn freehand_boundaries_bridge_and_extend_the_same_cage() {
        let mut e = editor();
        e.retopo.as_mut().unwrap().mode = DrawMode::Strokes;
        let stroke = |e: &mut Editor, y, reverse| {
            let points = [Vec2::new(355.0, y), Vec2::new(445.0, y)];
            let [a, b] = if reverse { [points[1], points[0]] } else { points };
            drag(e, a, b);
        };
        stroke(&mut e, 270.0, false);
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(e.retopo.as_ref().unwrap().guide.is_some());
        e.undo();
        assert!(e.retopo.as_ref().unwrap().guide.is_none());
        e.redo();
        assert!(e.retopo.as_ref().unwrap().guide.is_some());

        stroke(&mut e, 300.0, true);
        let cage = e.retopo_cage().unwrap();
        assert_eq!(cage.quad_count(), 6, "{}", e.status);
        assert_eq!(cage.positions.len(), 14);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(e.retopo.as_ref().unwrap().guide.as_ref().is_some_and(|g| !g.attached));
        e.redo();
        stroke(&mut e, 270.0, false);
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 6, "backtracking must not overlap the existing faces");
        drag(&mut e, Vec2::new(370.0, 330.0), Vec2::new(25.0, 25.0));
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 6, "off-surface stroke must leave the cage intact");
        stroke(&mut e, 330.0, false);
        let cage = e.retopo_cage().unwrap();
        assert_eq!(cage.quad_count(), 12, "{}", e.status);
        assert_eq!(cage.positions.len(), 21, "the second bridge must reuse the seven previous boundary vertices");
        e.undo();
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 6);
        e.redo();
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 12);
    }

    /// Press or release Tab the way the app does for a real key event.
    fn hold_tab(e: &mut Editor, down: bool) {
        use winit::event::ElementState;
        let state = if down { ElementState::Pressed } else { ElementState::Released };
        crate::app::note_held_key(e, winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::Tab), state);
    }

    fn drag(e: &mut Editor, from: Vec2, to: Vec2) {
        e.pointer = Some(from);
        e.pointer_down(PointerButton::Primary);
        for i in 1..=8 {
            e.pointer_moved(from.lerp(to, i as f32 / 8.0));
        }
        e.pointer_up();
    }

    fn with_keys(e: &mut Editor, shift: bool, ctrl: bool, f: impl FnOnce(&mut Editor)) {
        e.modifiers.shift = shift;
        e.modifiers.ctrl = ctrl;
        f(e);
        e.modifiers.shift = false;
        e.modifiers.ctrl = false;
    }

    /// Four points around the middle of the view, then Shift+click between them.
    fn first_quad(e: &mut Editor) {
        let c = Vec2::new(400.0, 300.0);
        for d in [Vec2::new(-40.0, -40.0), Vec2::new(40.0, -40.0), Vec2::new(40.0, 40.0), Vec2::new(-40.0, 40.0)] {
            click(e, c + d);
        }
        with_keys(e, true, false, |e| click(e, c));
    }

    fn cage_mut(e: &mut Editor) -> &mut Cage {
        let id = e.retopo.as_ref().unwrap().cage_piece.unwrap();
        let i = e.scene.index_of(id).unwrap();
        e.scene.pieces[i].cage.as_mut().unwrap()
    }

    fn cage(e: &Editor) -> &Cage {
        e.retopo_cage().unwrap()
    }

    #[test]
    fn points_snap_to_the_surface_and_shift_click_makes_a_quad_piece() {
        let mut e = editor();
        let c = Vec2::new(400.0, 300.0);
        for d in [Vec2::new(-40.0, -40.0), Vec2::new(40.0, -40.0), Vec2::new(40.0, 40.0), Vec2::new(-40.0, 40.0)] {
            click(&mut e, c + d);
        }
        assert_eq!(e.scene.pieces.len(), 1, "loose points don't add a piece yet");
        assert_eq!(cage(&e).positions.len(), 4);
        // Draft controls are available even with an empty scene history.
        assert!(e.can_undo() && !e.can_redo());
        let positions = cage(&e).positions.clone();
        e.undo();
        assert_eq!(cage(&e).positions.len(), 3);
        assert!(e.can_redo());
        e.redo();
        assert_eq!(cage(&e).positions, positions);
        assert_eq!(cage(&e).positions.len(), 4);
        assert!(cage(&e).positions.iter().all(|p| (p.length() - 1.0).abs() < 0.02), "on the sphere");
        // Shift shows the quad the four points make.
        e.retopo_refresh_view();
        let preview = e.retopo_face_preview(c).expect("a quad preview");
        assert_eq!(preview.len(), 4);
        let sphere = e.scene.pieces[0].mesh.positions.clone();
        with_keys(&mut e, true, false, |e| click(e, c));
        assert_eq!(e.scene.pieces.len(), 2, "the first face makes the Retopo piece");
        assert_eq!(e.scene.pieces[0].mesh.positions, sphere, "the sculpt is untouched");
        let p = &e.scene.pieces[1];
        assert_eq!(p.name, "Retopo");
        assert_eq!(p.mesh.triangle_count(), 2);
        assert_eq!(p.mesh.quad_count(), 1);
        // It faces out of the sphere.
        let c3 = cage(&e);
        let pts: Vec<Vec3> = corners(&c3.faces[0]).iter().map(|&v| c3.positions[v as usize]).collect();
        let centre = pts.iter().sum::<Vec3>() / 4.0;
        assert!(oxy_mesh::retopo::polygon_normal(&pts).dot(centre) > 0.0);
        // One undo step removes it, redo brings it back.
        assert_eq!(e.history.undo_labels().last(), Some("Retopo: add quad"));
        // Per-piece Undo still reaches the cage created on another piece.
        e.undo_per_piece = true;
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(cage(&e).positions, positions);
        e.redo();
        assert_eq!(cage(&e).quad_count(), 1);

        let piece = e.retopo.as_ref().unwrap().cage_piece.unwrap();
        assert!(e.retopo_edit("Retopo: delete face", |_, cage| {
            cage.remove_face(0);
            true
        }));
        let remaining = cage(&e).positions.clone();
        assert!(e.scene.get(piece).is_none());
        e.undo();
        assert_eq!(cage(&e).quad_count(), 1);
        e.undo();
        assert_eq!(cage(&e).positions, positions);
        e.redo();
        assert_eq!(cage(&e).quad_count(), 1);
        e.redo();
        assert!(e.scene.get(piece).is_none());
        assert_eq!(cage(&e).positions, remaining);
    }

    #[test]
    fn alt_click_pins_points_relax_leaves_them_and_undo_works() {
        let mut e = editor();
        first_quad(&mut e);
        // A second quad and a loop across both give an inner point to relax.
        e.retopo_refresh_view();
        let right = Vec2::new(440.0, 300.0);
        hold_tab(&mut e, true);
        drag(&mut e, right, right + Vec2::new(60.0, 0.0));
        hold_tab(&mut e, false);
        e.retopo_refresh_view();
        with_keys(&mut e, false, true, |e| click(e, Vec2::new(360.0, 300.0)));
        assert_eq!(cage(&e).quad_count(), 4, "{}", e.status);
        let inner = {
            let c = cage(&e);
            let border: std::collections::HashSet<u32> = c.border_edges().into_iter().flatten().collect();
            (0..c.positions.len() as u32)
                .find(|v| !border.contains(v) && c.faces.iter().any(|f| corners(f).contains(v)))
                .expect("an inner point")
        };
        // Alt+click it: pinned, as one undo step.
        e.retopo_refresh_view();
        let at = e.retopo.as_ref().unwrap().screen[inner as usize].expect("on screen");
        assert!(matches!(e.retopo_hit(at), Some(Hit::Vertex(v)) if v == inner));
        e.modifiers.alt = true;
        click(&mut e, at);
        e.modifiers.alt = false;
        assert!(cage(&e).is_pinned(inner), "{}", e.status);
        assert_eq!(e.history.undo_labels().last(), Some("Retopo: pin points"));
        // Relax over everything: the pinned point stays put.
        let before = cage(&e).positions[inner as usize];
        let all: Vec<u32> = (0..cage(&e).positions.len() as u32).collect();
        assert!(!cage_mut(&mut e).relax(&all, 1.0).contains(&inner));
        assert_eq!(cage(&e).positions[inner as usize], before);
        // Alt+click again unpins; undo pins it back; Unpin all clears.
        e.retopo_refresh_view();
        e.modifiers.alt = true;
        click(&mut e, at);
        e.modifiers.alt = false;
        assert!(!cage(&e).is_pinned(inner));
        e.undo();
        e.retopo_sync();
        assert!(cage(&e).is_pinned(inner));
        assert!(e.retopo_unpin_all());
        assert_eq!(cage(&e).pinned_count(), 0);
        assert!(!e.retopo_unpin_all(), "nothing left to unpin");
        // Alt+click on empty space pins nothing.
        let n = e.history.undo_labels().count();
        e.modifiers.alt = true;
        click(&mut e, Vec2::new(5.0, 5.0));
        e.modifiers.alt = false;
        assert_eq!(e.history.undo_labels().count(), n);
    }

    #[test]
    fn extend_off_the_model_explains_instead_of_doing_nothing_silently() {
        let mut e = editor();
        first_quad(&mut e);
        e.retopo_refresh_view();
        let right = Vec2::new(440.0, 300.0);
        hold_tab(&mut e, true);
        drag(&mut e, right, right + Vec2::new(5000.0, 0.0));
        hold_tab(&mut e, false);
        assert_eq!(cage(&e).quad_count(), 1);
        assert!(e.status.contains("leave the model"), "{}", e.status);
    }

    #[test]
    fn extend_insert_loop_move_weld_relax_and_delete() {
        let mut e = editor();
        first_quad(&mut e);
        let id = e.retopo.as_ref().unwrap().cage_piece.unwrap();
        // Tab+drag the right edge outward: a second quad.
        e.retopo_refresh_view();
        let right = Vec2::new(440.0, 300.0);
        assert!(matches!(e.retopo_hit(right), Some(Hit::Edge(..))));
        hold_tab(&mut e, true);
        drag(&mut e, right, right + Vec2::new(60.0, 0.0));
        hold_tab(&mut e, false);
        assert_eq!(cage(&e).quad_count(), 2, "{}", e.status);
        // Ctrl+click the top edge: a loop down through the first quad only.
        e.retopo_refresh_view();
        let top = Vec2::new(400.0, 260.0);
        assert!(matches!(e.retopo_hit(top), Some(Hit::Edge(..))));
        with_keys(&mut e, false, true, |e| click(e, top));
        assert_eq!(cage(&e).quad_count(), 3, "{}", e.status);
        e.undo();
        e.retopo_sync();
        // Ctrl+click the left edge: a loop across both quads.
        e.retopo_refresh_view();
        let left = Vec2::new(360.0, 300.0);
        assert!(matches!(e.retopo_hit(left), Some(Hit::Edge(..))));
        with_keys(&mut e, false, true, |e| click(e, left));
        assert_eq!(cage(&e).quad_count(), 4, "{}", e.status);
        let piece = &e.scene.pieces[e.scene.index_of(id).unwrap()];
        assert_eq!(piece.mesh.quad_count(), 4);
        assert!(cage(&e).positions.iter().all(|p| (p.length() - 1.0).abs() < 0.02), "new points on the sphere");
        // Drag a corner: it moves, stays on the sphere, and undoes.
        e.retopo_refresh_view();
        let corner = Vec2::new(360.0, 260.0);
        let Some(Hit::Vertex(v)) = e.retopo_hit(corner) else { panic!("a corner") };
        let before = cage(&e).positions[v as usize];
        drag(&mut e, corner, corner + Vec2::new(-15.0, -10.0));
        let after = cage(&e).positions[v as usize];
        assert!(after.distance(before) > 0.02);
        assert!((after.length() - 1.0).abs() < 0.02);
        let piece = &e.scene.pieces[e.scene.index_of(id).unwrap()];
        assert_eq!(piece.mesh.positions[v as usize], after, "the piece's mesh follows");
        e.undo();
        e.retopo_sync();
        assert_eq!(cage(&e).positions[v as usize], before);
        // Relax with Shift+drag: points move but stay on the surface; one undo step.
        let labels = e.history.undo_labels().count();
        with_keys(&mut e, true, false, |e| {
            drag(e, Vec2::new(380.0, 290.0), Vec2::new(420.0, 310.0));
        });
        assert_eq!(e.history.undo_labels().count(), labels + 1);
        assert!(cage(&e).positions.iter().all(|p| (p.length() - 1.0).abs() < 0.02));
        // A loose point dropped onto a corner welds into it.
        click(&mut e, Vec2::new(300.0, 300.0));
        let n = cage(&e).positions.len();
        e.retopo_refresh_view();
        drag(&mut e, Vec2::new(300.0, 300.0), corner);
        assert_eq!(cage(&e).positions.len(), n - 1, "welded: {}", e.status);
        assert_eq!(e.history.undo_labels().last(), Some("Retopo: weld"));
        // Ctrl+Shift+click a face deletes it.
        e.retopo_refresh_view();
        let faces = cage(&e).faces.len();
        let inside_face = Vec2::new(470.0, 280.0);
        with_keys(&mut e, true, true, |e| click(e, inside_face));
        assert_eq!(cage(&e).faces.len(), faces - 1, "{}", e.status);
    }

    #[test]
    fn exports_as_quads_even_on_a_curved_surface() {
        let mut e = editor();
        first_quad(&mut e);
        e.retopo_refresh_view();
        let right = Vec2::new(440.0, 300.0);
        hold_tab(&mut e, true);
        drag(&mut e, right, right + Vec2::new(90.0, 0.0));
        hold_tab(&mut e, false);
        let id = e.retopo.as_ref().unwrap().cage_piece.unwrap();
        let mesh = &e.scene.pieces[e.scene.index_of(id).unwrap()].mesh;
        let mut obj = Vec::new();
        oxy_io::write_obj(mesh, &mut obj).unwrap();
        let text = String::from_utf8(obj).unwrap();
        let faces: Vec<usize> =
            text.lines().filter(|l| l.starts_with("f ")).map(|l| l.split_whitespace().count() - 1).collect();
        assert_eq!(faces, vec![4, 4], "two quads, not four triangles");
    }

    #[test]
    fn closing_and_reopening_continues_the_same_piece() {
        let mut e = editor();
        first_quad(&mut e);
        e.finish_retopo();
        assert!(e.retopo.is_none());
        assert_eq!(e.scene.pieces.len(), 2);
        // Reopen with the sculpt active: the same Retopo piece continues.
        e.scene.set_active(0);
        e.start_retopo();
        let r = e.retopo.as_ref().unwrap();
        assert_eq!(r.cage_piece, Some(e.scene.pieces[1].id));
        // Or with the Retopo piece active: it continues over the sculpt.
        e.finish_retopo();
        e.scene.set_active(1);
        e.start_retopo();
        let r = e.retopo.as_ref().unwrap();
        assert_eq!(r.surface, e.scene.pieces[0].id);
        assert_eq!(r.cage_piece, Some(e.scene.pieces[1].id));
        // A brush that moved the Retopo piece's vertices is picked up.
        e.finish_retopo();
        e.scene.pieces[1].mesh.positions[0].x += 0.05;
        let moved = e.scene.pieces[1].mesh.positions[0];
        e.start_retopo();
        assert_eq!(cage(&e).positions[0], moved);
        // Rebuild a stale cage from the edited mesh on the same piece.
        e.finish_retopo();
        e.scene.pieces[1].mesh = oxy_mesh::primitives::cube(1, 0.2);
        e.scene.set_active(0);
        e.start_retopo();
        assert_eq!(e.retopo.as_ref().unwrap().cage_piece, Some(e.scene.pieces[1].id));
        assert!(cage(&e).is_linked_to(&e.scene.pieces[1].mesh));
    }

    #[test]
    fn retopo_edits_a_plain_quad_mesh_in_place() {
        let mut e = editor();
        e.scene.active_mut().mesh = oxy_mesh::primitives::cube(1, 1.0);
        let id = e.scene.active().id;
        let positions = e.scene.active().mesh.positions.clone();
        let tris = e.scene.active().mesh.triangle_count();
        e.start_retopo();
        assert!(e.retopo.as_ref().unwrap().cage_piece.is_none());
        e.retopo_edit_active();
        assert_eq!(e.retopo.as_ref().unwrap().cage_piece, Some(id));
        assert_eq!(e.retopo.as_ref().unwrap().surface, id);
        assert_eq!(cage(&e).quad_count(), 6);
        assert!(e.retopo_edit("Move point", |_, c| {
            c.positions[0].x += 0.01;
            true
        }));
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.active().id, id);
        assert_eq!(e.scene.active().mesh.triangle_count(), tris);
        assert_ne!(e.scene.active().mesh.positions, positions);
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, positions);
    }

    #[test]
    fn retopo_reopens_the_same_piece_after_poly_edit() {
        let mut e = editor();
        first_quad(&mut e);
        let id = e.retopo.as_ref().unwrap().cage_piece.unwrap();
        e.finish_retopo();
        let index = e.scene.index_of(id).unwrap();
        e.scene.set_active(index);
        e.start_poly_edit();
        let (_, before, old_cage) = e.poly_before().unwrap();
        let subdivided = oxy_mesh::catmull_clark::subdivide(e.poly_cage().unwrap());
        e.poly_commit("Test Poly Edit topology change", before, old_cage, subdivided);
        e.finish_poly_edit();
        e.start_retopo();
        assert_eq!(e.retopo.as_ref().unwrap().cage_piece, Some(id));
        assert_eq!(cage(&e).quad_count(), 4);
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn retopo_recovers_a_stored_ngon_boundary() {
        let mut e = editor();
        let mut pentagon = Cage::default();
        for i in 0..5 {
            let angle = i as f32 * std::f32::consts::TAU / 5.0;
            pentagon.positions.push(Vec3::new(angle.cos(), angle.sin(), 0.0));
        }
        pentagon.faces.push(oxy_mesh::retopo::Face::new(vec![0, 1, 2, 3, 4]));
        e.scene.active_mut().mesh = pentagon.build_mesh().unwrap();
        assert!(e.scene.active().cage.is_none());
        e.retopo_edit_active();
        assert_eq!(cage(&e).faces.len(), 1);
        assert_eq!(corners(&cage(&e).faces[0]).len(), 5);
    }

    #[test]
    fn faces_are_visible_as_soon_as_the_camera_returns_to_the_front() {
        let mut e = editor();
        first_quad(&mut e);
        e.retopo_refresh_view();
        let shown = |e: &Editor| e.retopo.as_ref().unwrap().screen.iter().filter(|s| s.is_some()).count();
        assert_eq!(shown(&e), 4);
        // Turn the camera half way round: the quad is behind the sphere.
        e.camera.yaw += std::f32::consts::PI;
        e.retopo_refresh_view();
        assert_eq!(shown(&e), 0, "facing away while orbiting");
        e.camera.yaw -= std::f32::consts::PI;
        e.retopo_refresh_view();
        assert_eq!(shown(&e), 4, "no hidden-point state carried from the previous view");
    }

    #[test]
    fn a_visible_piece_in_front_hides_cage_points_and_picks() {
        let mut e = editor();
        first_quad(&mut e);
        e.retopo_refresh_view();
        let point = e.retopo.as_ref().unwrap().screen[0].unwrap();
        assert!(matches!(e.retopo_hit(point), Some(Hit::Vertex(0))));

        let mut cube = oxy_mesh::primitives::cube(1, 0.8);
        let center = e.camera.eye().lerp(e.camera.target, 0.5);
        cube.replace_positions(cube.positions.iter().map(|&p| p + center).collect());
        e.scene.pieces.push(Piece::new("Occluder", cube));
        e.retopo_refresh_view();
        assert!(e.retopo.as_ref().unwrap().screen.iter().all(Option::is_none));
        assert!(e.retopo_hit(point).is_none());

        e.scene.pieces.last_mut().unwrap().visible = false;
        e.retopo_refresh_view();
        assert!(matches!(e.retopo_hit(point), Some(Hit::Vertex(0))));
    }

    #[test]
    fn partly_occluded_cage_keeps_its_visible_face_and_edges() {
        let mut e = editor();
        first_quad(&mut e);
        let left = Vec2::new(380.0, 300.0);
        let right = Vec2::new(420.0, 300.0);
        e.retopo_refresh_view();
        assert!(matches!(e.retopo_hit(left), Some(Hit::Face(0))));
        assert!(matches!(e.retopo_hit(right), Some(Hit::Face(0))));

        // Put a rectangular surface in front of the right half of the cage.
        let screen =
            [Vec2::new(400.0, 240.0), Vec2::new(480.0, 240.0), Vec2::new(480.0, 360.0), Vec2::new(400.0, 360.0)];
        let middle = e.camera.eye().lerp(e.camera.target, 0.5);
        let forward = e.camera.forward();
        let positions = screen
            .into_iter()
            .map(|p| {
                let (origin, ray) = e.camera.ray(p, e.canvas_size());
                origin + ray * (middle - origin).dot(forward) / ray.dot(forward)
            })
            .collect();
        e.scene.pieces.push(Piece::new("Occluder", Mesh::new(positions, vec![[0, 1, 2], [0, 2, 3]])));
        e.retopo_refresh_view();

        let view = e.retopo.as_ref().unwrap();
        assert_eq!(view.screen.iter().flatten().count(), 2);
        assert_eq!(view.visible_edges.len(), 3);
        assert!(view.visible_edges.iter().flat_map(|edge| edge.points).all(|p| p.x <= 400.5));
        assert!(matches!(e.retopo_hit(left), Some(Hit::Face(0))));
        for edge in view.visible_edges.iter().filter(|edge| edge.range != [0.0, 1.0]) {
            let [a, b] = edge.vertices;
            let [sa, sb] = [a, b].map(|v| e.retopo_project(cage(&e).positions[v as usize]).unwrap());
            let p = edge.points[0].midpoint(edge.points[1]);
            let expected = edge_fraction(sa, sb, p);
            let hit = e.retopo_hit(p);
            assert!(
                matches!(hit, Some(Hit::Edge(va, vb, t)) if [va, vb] == [a, b] && (t - expected).abs() < 1e-5),
                "{hit:?}"
            );
        }
        assert!(e.retopo_hit(right).is_none());
        assert!(e.retopo_hit(Vec2::new(420.0, 260.0)).is_none());

        e.scene.pieces.last_mut().unwrap().visible = false;
        e.retopo_refresh_view();
        assert!(matches!(e.retopo_hit(right), Some(Hit::Face(0))));
    }

    /// Every vertex has a partner at its mirrored position (or is on the plane).
    fn assert_symmetric(e: &Editor) {
        let m = e.retopo_mirror().expect("mirror on");
        let c = cage(e);
        for (v, p) in c.positions.iter().enumerate() {
            assert!(m.partner(c, v as u32).is_some(), "vertex {v} at {p} has no mirror image");
        }
        // And every face has its mirror image.
        let keys: Vec<Vec<u32>> = c.faces.iter().map(|f| face_key(corners(f))).collect();
        for f in &c.faces {
            let mk: Vec<u32> = corners(f).iter().map(|&v| m.partner(c, v).unwrap()).collect();
            assert!(keys.contains(&face_key(&mk)), "face {f:?} has no mirror image");
        }
    }

    #[test]
    fn mirror_mirrors_points_faces_moves_loops_and_deletes() {
        let mut e = editor();
        e.retopo.as_mut().unwrap().mirror = true;
        // Four points right of the centre: four more appear on the left.
        for p in [(440.0, 260.0), (480.0, 260.0), (480.0, 300.0), (440.0, 300.0)] {
            click(&mut e, Vec2::new(p.0, p.1));
        }
        assert_eq!(cage(&e).positions.len(), 8);
        assert_symmetric(&e);
        // Points near the plane snap onto it and aren't doubled.
        click(&mut e, Vec2::new(402.0, 260.0));
        click(&mut e, Vec2::new(398.0, 300.0));
        assert_eq!(cage(&e).positions.len(), 10);
        let m = e.retopo_mirror().unwrap();
        assert!(m.on_plane(cage(&e).positions[8]) && m.on_plane(cage(&e).positions[9]));
        // A quad on one side makes its mirror image, facing out too.
        with_keys(&mut e, true, false, |e| click(e, Vec2::new(460.0, 280.0)));
        assert_eq!(cage(&e).quad_count(), 2, "{}", e.status);
        // A quad touching the plane: its mirror image shares the plane's points.
        with_keys(&mut e, true, false, |e| click(e, Vec2::new(420.0, 280.0)));
        assert_eq!(cage(&e).quad_count(), 4, "{}", e.status);
        assert_symmetric(&e);
        let c = cage(&e);
        for f in 0..c.faces.len() {
            let pts: Vec<Vec3> = corners(&c.faces[f]).iter().map(|&v| c.positions[v as usize]).collect();
            let centre = pts.iter().sum::<Vec3>() / 4.0;
            assert!(oxy_mesh::retopo::polygon_normal(&pts).dot(centre) > 0.0, "face {f} faces in");
        }
        assert!(c.edge_faces().values().all(|f| f.len() <= 2));
        // One strip of four quads across the plane: a loop through it stays symmetric.
        e.retopo_refresh_view();
        with_keys(&mut e, false, true, |e| click(e, Vec2::new(480.0, 280.0)));
        assert_eq!(cage(&e).quad_count(), 8, "{}", e.status);
        assert_symmetric(&e);
        // Moving a corner moves its mirror image; a plane point slides on the plane.
        e.retopo_refresh_view();
        let corner = Vec2::new(480.0, 260.0);
        let Some(Hit::Vertex(v)) = e.retopo_hit(corner) else { panic!("corner") };
        drag(&mut e, corner, corner + Vec2::new(12.0, -10.0));
        assert_symmetric(&e);
        let _ = v;
        e.retopo_refresh_view();
        let plane_pt = Vec2::new(400.0, 260.0);
        if let Some(Hit::Vertex(_)) = e.retopo_hit(plane_pt) {
            drag(&mut e, plane_pt, plane_pt + Vec2::new(15.0, -8.0));
            assert_symmetric(&e);
        }
        // Deleting a face deletes its mirror image.
        e.retopo_refresh_view();
        let faces = cage(&e).faces.len();
        with_keys(&mut e, true, true, |e| click(e, Vec2::new(462.0, 270.0)));
        assert_eq!(cage(&e).faces.len(), faces - 2, "{}", e.status);
        assert_symmetric(&e);
        // All of it undoes.
        while e.history.can_undo() {
            e.undo();
        }
        e.retopo_sync();
        assert!(e.scene.pieces.len() == 1 || cage(&e).faces.is_empty());
    }

    #[test]
    fn subdivide_and_project_puts_the_sculpt_on_the_top_level() {
        let mut e = editor();
        first_quad(&mut e);
        // Two more quads to the right.
        e.retopo_refresh_view();
        hold_tab(&mut e, true);
        drag(&mut e, Vec2::new(440.0, 300.0), Vec2::new(500.0, 300.0));
        hold_tab(&mut e, false);
        let id = e.retopo.as_ref().unwrap().cage_piece.unwrap();
        let drawn = cage(&e).positions.clone();
        e.retopo_project_detail(2);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while e.job.is_some() && std::time::Instant::now() < deadline {
            e.poll_job();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(e.job.is_none(), "{}", e.status);
        let p = &e.scene.pieces[e.scene.index_of(id).unwrap()];
        let mr = p.multires.as_ref().expect("levels");
        assert_eq!(mr.level_count(), 3);
        assert_eq!(p.mesh.triangle_count(), 4 * 16, "two levels of a 4-triangle mesh");
        e.retopo_sync();
        assert_eq!(e.retopo.as_ref().unwrap().cage_piece, Some(id));
        assert_eq!(cage(&e).quad_count(), 32);
        assert!(!e.retopo_edit("Delete face", |_, c| {
            c.faces.pop();
            true
        }));
        assert!(e.scene.get(id).unwrap().multires.is_some());
        let p = e.scene.get(id).unwrap();
        let mr = p.multires.as_ref().unwrap();
        // The top level lies on the sphere, not on the flat quads under it.
        for v in &p.mesh.positions {
            assert!((v.length() - 1.0).abs() < 0.01, "{}", v.length());
        }
        // The base level is still exactly the quads that were drawn.
        let mut base = mr.base_positions().to_vec();
        let mut want = drawn[..base.len()].to_vec();
        base.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        want.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        assert_eq!(base, want);
        e.retopo_keep_level();
        assert!(e.scene.get(id).unwrap().multires.is_none());
        assert!(e.retopo_edit("Delete face", |_, c| c.faces.pop().is_some()));
        assert_eq!(cage(&e).quad_count(), 31);
        e.undo();
        e.undo();
        e.retopo_sync();
        assert_eq!(cage(&e).quad_count(), 32);
        assert!(e.scene.get(id).unwrap().multires.is_some());
        // Stepping down to level 1 shows the drawn quads.
        let idx = e.scene.index_of(id).unwrap();
        e.scene.set_active(idx);
        e.step_level(-2);
        let p = &e.scene.pieces[e.scene.index_of(id).unwrap()];
        let mut shown = p.mesh.positions.clone();
        shown.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
        let worst = shown.iter().zip(&want).map(|(a, b)| a.distance(*b)).fold(0.0f32, f32::max);
        assert!(worst < 1e-5, "level 1 moved off the drawn quads by {worst}");
        e.step_level(2);
        e.undo();
        e.undo();
        // One undo step back to the editable quads.
        e.undo();
        e.retopo_sync();
        assert!(e.scene.pieces[e.scene.index_of(id).unwrap()].multires.is_none());
        assert_eq!(cage(&e).quad_count(), 2);
    }

    #[test]
    fn clicks_never_sculpt_and_empty_space_orbits() {
        let mut e = editor();
        let before = e.scene.pieces[0].mesh.positions.clone();
        click(&mut e, Vec2::new(400.0, 300.0));
        assert_eq!(e.scene.pieces[0].mesh.positions, before);
        e.pointer = Some(Vec2::new(20.0, 20.0));
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Orbit));
        e.pointer_up();
        assert_eq!(cage(&e).positions.len(), 1, "no point placed off the surface");
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// `cargo test -p oxy-app --release retopo_view_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn retopo_view_timing() {
        let mut e = Editor::for_tests();
        e.scene.pieces[0].mesh = oxy_mesh::primitives::icosphere(7, 1.0);
        e.start_retopo();
        // A cage of 50×50 points over the front of the sphere.
        let c = e.retopo.as_mut().unwrap();
        for y in 0..50 {
            for x in 0..50 {
                let u = (x as f32 / 49.0 - 0.5) * 2.0;
                let v = (y as f32 / 49.0 - 0.5) * 2.0;
                c.draft.add_vertex(Vec3::new(u, v, 1.0).normalize());
            }
        }
        for y in 0..49 {
            for x in 0..49 {
                let v = y * 50 + x;
                c.draft.faces.push(oxy_mesh::retopo::Face::new(vec![v, v + 1, v + 51, v + 50]));
            }
        }
        let tris = e.scene.pieces[0].mesh.triangle_count();
        e.retopo_refresh_view();
        let n = 10;
        let t = std::time::Instant::now();
        for i in 0..n {
            e.camera.yaw = i as f32 * 0.01;
            e.retopo_refresh_view();
        }
        let orbit = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let t = std::time::Instant::now();
        for _ in 0..n {
            e.retopo.as_mut().unwrap().generation += 1;
            e.retopo_refresh_view();
        }
        let full = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!(
            "view refresh, 2500 points and 2401 quads on {tris} triangles: {orbit:.2} ms while orbiting, {full:.2} ms full"
        );
    }
}
