//! Editor state and pointer/keyboard interaction, independent of the GPU and
//! window so it can be unit-tested.

pub use crate::document::Document;

use crate::keymap::{self, CommandEffect, CommandId, NavAction, NavButton};
use crate::oxyspheres::SphereEdit;
use crate::pose::{self, GizmoMode, Handle};
use glam::{Mat3, Vec2, Vec3};
use oxy_doc::{Piece, Scene, autosave, format};
use oxy_history::Step;
use oxy_mesh::{
    Mesh, MeshData, primitives,
    screen_cut::{self, OutlineSplit},
    topo,
};
use oxy_render::{BackgroundStyle, Camera, MatcapPreset, ViewSettings, default_focal_mm, quantize_focal_mm};
use oxy_sculpt::{
    Alpha, AlphaStamp, Axis, BrushKind, BrushSettings, BuiltinAlpha, Falloff, StoredChange, Stroke, StrokeRecipe,
    StrokeSample, Symmetry,
};
use oxy_topo::RemeshOptions;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Hard limit for subdivision so a click can't exhaust memory.
#[allow(dead_code)]
pub const MAX_TRIANGLES: usize = 24_000_000;

/// A file type Export can write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExportFormat {
    #[default]
    Glb,
    Gltf,
    Obj,
    Stl,
    Ply,
    /// 3MF Core: separate pieces in millimetres for slicers.
    Threemf,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 6] = [Self::Glb, Self::Gltf, Self::Obj, Self::Stl, Self::Ply, Self::Threemf];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Glb => "glb",
            Self::Gltf => "gltf",
            Self::Obj => "obj",
            Self::Stl => "stl",
            Self::Ply => "ply",
            Self::Threemf => "3mf",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Glb => "glTF binary (games, engines, Blender)",
            Self::Gltf => "glTF (single text file)",
            Self::Obj => "Wavefront OBJ",
            Self::Stl => "STL (3D printing)",
            Self::Ply => "PLY",
            Self::Threemf => "3MF (slicers, millimetres)",
        }
    }

    /// The path with this type's extension when it has none.
    pub fn with_default_extension(self, path: &Path) -> PathBuf {
        if path.extension().is_none() { path.with_extension(self.extension()) } else { path.to_path_buf() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Primary,
    Middle,
    Secondary,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Dabs a stamp (Stamp stroke mode) stacks in place: as much as a
/// freehand stroke one brush-width long over the same spot (Draw at full
/// strength raises about half the radius either way; one dab, as stamps
/// used to be, raised a tenth).
pub const STAMP_REPEATS: u32 = 6;

mod scene_stamp;
use scene_stamp::SceneStamp;

/// How a primary-button drag on the model applies the brush.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StrokeMode {
    /// Dabs follow the pointer.
    #[default]
    Freehand,
    /// Drag a straight line; the stroke is applied on release.
    Line,
    /// Drag out one dab: distance sets the size, direction sets the alpha rotation.
    Stamp,
    /// Draw a stroke that stays editable: it becomes a curve with control
    /// points you can move, add or remove, with a live preview, and is
    /// applied when accepted (see [`CurveEdit`]).
    Curve,
}

impl StrokeMode {
    pub const ALL: [StrokeMode; 4] = [StrokeMode::Freehand, StrokeMode::Line, StrokeMode::Stamp, StrokeMode::Curve];

    /// Key used in brush presets.
    pub fn key(self) -> &'static str {
        match self {
            StrokeMode::Freehand => "freehand",
            StrokeMode::Line => "line",
            StrokeMode::Stamp => "stamp",
            StrokeMode::Curve => "curve",
        }
    }

    pub fn from_key(key: &str) -> Option<StrokeMode> {
        Self::ALL.into_iter().find(|m| m.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            StrokeMode::Freehand => "Freehand",
            StrokeMode::Line => "Line",
            StrokeMode::Stamp => "Stamp (drag to size)",
            StrokeMode::Curve => "Curve (adjust, then accept)",
        }
    }
}

/// How long the pointer must stay still during a freehand stroke before
/// the stroke turns into an editable curve.
pub const HOLD_TO_CURVE: std::time::Duration = std::time::Duration::from_millis(550);

/// A freehand stroke that may become a curve: its path so far (physical
/// px) and where and since when the pointer has been still.
#[derive(Debug, Clone)]
pub struct HoldWatch {
    pub kind: BrushKind,
    pub invert: bool,
    pub path: Vec<Vec2>,
    pub still_at: Vec2,
    pub still_since: std::time::Instant,
    paint_seed: u64,
    /// What was drawn, kept when the stroke is paused to ask whether to
    /// edit it as a curve, so answering "no" still records a recipe.
    recipe: Option<StrokeRecipe>,
}

/// The last freehand stroke, so it can be reopened as a curve, a Curve Move
/// curve or a tube path, or replayed in place (Edit > Last stroke): its path
/// in canvas pixels, the camera it was drawn with, the undo step it made,
/// and what was drawn (for Replay).
#[derive(Debug, Clone)]
pub struct LastStroke {
    pub piece: u64,
    /// The history revision right after the stroke: reopening it is only
    /// offered while nothing has changed since.
    pub revision: u64,
    /// Topology when the stroke was made: Replay is refused after a remesh
    /// or other rebuild that would make the stored samples miss.
    pub topology: u64,
    pub kind: BrushKind,
    pub invert: bool,
    pub path: Vec<Vec2>,
    pub size: Vec2,
    pub camera: Camera,
    paint_seed: u64,
    /// What was drawn, so Replay can stamp the same stroke again without
    /// undoing it. Absent when the stroke couldn't be recorded (for
    /// example dynamic detail was on).
    recipe: Option<StrokeRecipe>,
}

/// What to turn the last stroke into (Edit > Last stroke).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastStrokeAs {
    /// The same brush along an editable curve.
    Curve,
    /// A Curve Move curve along the stroke's path.
    CurveMove,
    /// A tube along the stroke's path.
    Tube,
}

/// A curve stroke being adjusted (see [`StrokeMode::Curve`]). The brush is
/// applied along a smooth curve through `points` to a copy of the piece,
/// drawn in its place; the piece itself and the undo history are only
/// changed on accept, by replaying the same stroke (strokes are
/// deterministic), so the result matches the preview exactly.
pub struct CurveEdit {
    pub piece: u64,
    pub kind: BrushKind,
    pub invert: bool,
    /// Control points on the surface: (position, normal).
    pub points: Vec<(Vec3, Vec3)>,
    /// Curve Move only: the control points as first drawn, which the mesh
    /// is tied to; `points` are where they have been dragged since. Empty
    /// for brush curves.
    pub rest: Vec<(Vec3, Vec3)>,
    /// Fraction of the curve's length over which the stroke fades in and
    /// out (0 = full strength from end to end).
    pub fade_in: f32,
    pub fade_out: f32,
    /// World units per logical point, fixed when the curve was drawn, so
    /// the brush size doesn't change as you zoom or orbit.
    world_per_pt: f32,
    pressure: f32,
    /// The piece's history revision and topology when the curve was drawn;
    /// if either changes, the preview no longer applies.
    revision: u64,
    topology: u64,
    /// Per control point: (size, strength) multipliers, blended along the
    /// curve between points.
    pub weights: Vec<(f32, f32)>,
    /// The curve is a loop (last point joins the first; no fades).
    pub closed: bool,
    /// The control point whose size and strength the window edits.
    pub selected: Option<usize>,
    /// Set by the UI while one of the curve's sliders is being dragged, so
    /// a whole drag becomes one undo step.
    pub ui_dragging: bool,
    /// Undo / redo of edits to the curve while it is open, and the last
    /// shape that was recorded.
    undo: Vec<CurveShape>,
    redo: Vec<CurveShape>,
    settled: CurveShape,
    /// The piece with the stroke applied, and the chunks it changed.
    pub preview: Mesh,
    touched: Vec<u32>,
    /// What the preview was built from.
    built: Option<CurveKey>,
    /// Samples with their (size, strength) modulation.
    pub samples: Vec<(StrokeSample, f32, f32)>,
    /// Curve Move: the mesh tied to the rest curve, and what it was tied
    /// with.
    binding: Option<(MoveBindKey, oxy_sculpt::wire::Binding, Vec<oxy_sculpt::wire::WireCurve>)>,
    /// Living strokes: stroke id if this curve is editing the path of an existing stroke.
    pub living_stroke: Option<u64>,
    paint_seed: u64,
}

/// What a Curve Move binding depends on.
#[derive(Clone, PartialEq)]
struct MoveBindKey {
    rest: Vec<(Vec3, Vec3)>,
    weights: Vec<(f32, f32)>,
    closed: bool,
    radius: f32,
    strength: f32,
    falloff: Falloff,
    symmetry: Symmetry,
    center: Vec3,
}

/// A light marker: the light itself, or where a spot aims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightHandle {
    Light(usize),
    Aim(usize),
}

/// Dynamic detail during one stroke.
pub struct DynStroke {
    piece: u64,
    label: String,
    /// The piece's mesh before the stroke, for undo once the topology has
    /// changed.
    before: Mesh,
    changed: bool,
    /// Where the brush is about to go (centre, world radius), not yet
    /// refined.
    spheres: Vec<(Vec3, f32)>,
    /// The last sample, to cover the path from it to the next one.
    last_pos: Option<Vec3>,
    last: Instant,
    /// How long the last refine took, to space them out on dense meshes.
    cost: Duration,
    capped: bool,
}

/// What the user edits on an open curve, and what curve undo restores.
#[derive(Debug, Clone, PartialEq)]
pub struct CurveShape {
    pub points: Vec<(Vec3, Vec3)>,
    pub rest: Vec<(Vec3, Vec3)>,
    pub weights: Vec<(f32, f32)>,
    pub closed: bool,
    pub fades: (f32, f32),
}

impl CurveEdit {
    fn shape(&self) -> CurveShape {
        CurveShape {
            points: self.points.clone(),
            rest: self.rest.clone(),
            weights: self.weights.clone(),
            closed: self.closed,
            fades: (self.fade_in, self.fade_out),
        }
    }

    fn set_shape(&mut self, s: CurveShape) {
        self.points = s.points;
        self.rest = s.rest;
        self.weights = s.weights;
        self.closed = s.closed;
        (self.fade_in, self.fade_out) = s.fades;
        if self.selected.is_some_and(|i| i >= self.points.len()) {
            self.selected = None;
        }
    }

    /// Size and strength at curve parameter `u` (segment index + fraction).
    fn weight_at(&self, u: f32) -> (f32, f32) {
        let n = self.weights.len();
        if n == 0 {
            return (1.0, 1.0);
        }
        let seg = (u.floor().max(0.0) as usize).min(n - 1);
        let f = (u - seg as f32).clamp(0.0, 1.0);
        let next = if self.closed { (seg + 1) % n } else { (seg + 1).min(n - 1) };
        let (a, b) = (self.weights[seg], self.weights[next]);
        let s = f * f * (3.0 - 2.0 * f);
        (a.0 + (b.0 - a.0) * s, a.1 + (b.1 - a.1) * s)
    }
}

#[derive(Clone)]
struct CurveKey {
    shape: CurveShape,
    settings: BrushSettings,
    paint: Option<(Vec3, oxy_sculpt::PaintJitter)>,
    alpha: Option<AlphaStamp>,
}

impl PartialEq for CurveKey {
    fn eq(&self, other: &Self) -> bool {
        self.shape == other.shape
            && self.settings == other.settings
            && self.paint == other.paint
            && match (&self.alpha, &other.alpha) {
                (Some(a), Some(b)) => a.same_layout(b),
                (None, None) => true,
                _ => false,
            }
    }
}

/// Catmull-Rom through `points` (positions and normals), sampled about
/// every `step` world units along the curve: (position, normal, arc-length
/// fraction 0..1, curve parameter = segment index + fraction). A closed
/// curve also joins the last point to the first.
pub fn curve_points(points: &[(Vec3, Vec3)], closed: bool, step: f32) -> Vec<(Vec3, Vec3, f32, f32)> {
    let n = points.len();
    if n < 2 {
        return Vec::new();
    }
    let closed = closed && n >= 3;
    let at = |i: isize| {
        if closed { points[i.rem_euclid(n as isize) as usize] } else { points[i.clamp(0, n as isize - 1) as usize] }
    };
    let segments = if closed { n } else { n - 1 };
    let mut out: Vec<(Vec3, Vec3, f32)> = Vec::new();
    for seg in 0..segments {
        let (p0, p1, p2, p3) = (at(seg as isize - 1), at(seg as isize), at(seg as isize + 1), at(seg as isize + 2));
        let len = p1.0.distance(p2.0);
        let k = ((len / step.max(1e-6)).ceil() as usize).clamp(1, 4096);
        for j in 0..k + usize::from(seg == segments - 1) {
            let t = j as f32 / k as f32;
            let (t2, t3) = (t * t, t * t * t);
            let pos = 0.5
                * ((2.0 * p1.0)
                    + (-p0.0 + p2.0) * t
                    + (2.0 * p0.0 - 5.0 * p1.0 + 4.0 * p2.0 - p3.0) * t2
                    + (-p0.0 + 3.0 * p1.0 - 3.0 * p2.0 + p3.0) * t3);
            let normal = p1.1.lerp(p2.1, t).normalize_or(p1.1);
            out.push((pos, normal, seg as f32 + t));
        }
    }
    // Arc-length parameter 0..1, for the fades.
    let mut acc = vec![0.0f32; out.len()];
    for i in 1..out.len() {
        acc[i] = acc[i - 1] + out[i].0.distance(out[i - 1].0);
    }
    let total = acc.last().copied().unwrap_or(0.0).max(1e-9);
    out.into_iter().zip(acc).map(|((p, nrm, u), a)| (p, nrm, a / total, u)).collect()
}

/// The point at curve parameter `u` (segment index + fraction) on the
/// Catmull-Rom curve through `points`, with its normal blended between the
/// two control points.
fn curve_point_at(points: &[(Vec3, Vec3)], closed: bool, u: f32) -> (Vec3, Vec3) {
    let n = points.len();
    if n == 0 {
        return (Vec3::ZERO, Vec3::Y);
    }
    let closed = closed && n >= 3;
    let segments = if closed { n } else { n - 1 };
    let seg = (u.floor().max(0.0) as usize).min(segments.saturating_sub(1));
    let t = (u - seg as f32).clamp(0.0, 1.0);
    let at = |i: isize| {
        if closed { points[i.rem_euclid(n as isize) as usize] } else { points[i.clamp(0, n as isize - 1) as usize] }
    };
    let (p0, p1, p2, p3) = (at(seg as isize - 1), at(seg as isize), at(seg as isize + 1), at(seg as isize + 2));
    let (t2, t3) = (t * t, t * t * t);
    let pos = 0.5
        * ((2.0 * p1.0)
            + (-p0.0 + p2.0) * t
            + (2.0 * p0.0 - 5.0 * p1.0 + 4.0 * p2.0 - p3.0) * t2
            + (-p0.0 + 3.0 * p1.0 - 3.0 * p2.0 + p3.0) * t3);
    (pos, p1.1.lerp(p2.1, t).normalize_or(p1.1))
}

/// Samples per curve segment for Curve Move: enough that the curve is
/// smooth at the scale of its reach, without making binding slow.
fn move_samples_per_segment(rest: &[(Vec3, Vec3)], radius: f32) -> usize {
    let longest = rest.windows(2).map(|w| w[0].0.distance(w[1].0)).fold(0.0f32, f32::max);
    ((longest / (radius * 0.15).max(1e-6)).ceil() as usize).clamp(4, 48)
}

/// Simplify a drawn screen path to a few control points (Ramer-Douglas-
/// Peucker with tolerance `tol` px), keeping at most `max` points.
pub(crate) fn simplify_path(path: &[Vec2], tol: f32, max: usize) -> Vec<Vec2> {
    if path.len() <= 2 {
        return path.to_vec();
    }
    let mut keep = vec![false; path.len()];
    keep[0] = true;
    *keep.last_mut().unwrap() = true;
    let mut stack = vec![(0usize, path.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = (path[a], path[b]);
        let ab = pb - pa;
        let mut best = (0.0f32, 0usize);
        for (i, &p) in path.iter().enumerate().take(b).skip(a + 1) {
            let d = if ab.length_squared() < 1e-6 { p.distance(pa) } else { (ab.perp_dot(p - pa)).abs() / ab.length() };
            if d > best.0 {
                best = (d, i);
            }
        }
        if best.0 > tol {
            keep[best.1] = true;
            stack.push((a, best.1));
            stack.push((best.1, b));
        }
    }
    let mut pts: Vec<Vec2> = path.iter().zip(&keep).filter(|(_, k)| **k).map(|(p, _)| *p).collect();
    // Too many: keep evenly spaced ones, always with both ends.
    if pts.len() > max {
        let last = pts.len() - 1;
        pts = (0..max).map(|i| pts[i * last / (max - 1)]).collect();
    }
    pts
}

/// Ramer-Douglas-Peucker simplification for 3D trajectory points (position and surface normal).
pub(crate) fn simplify_points_3d(points: &[(Vec3, Vec3)], tol: f32, max: usize) -> Vec<(Vec3, Vec3)> {
    if points.len() <= 2 {
        let mut pts = points.to_vec();
        if pts.len() == 2 {
            let mid_p = pts[0].0.lerp(pts[1].0, 0.5);
            let mid_n = pts[0].1.lerp(pts[1].1, 0.5).normalize_or_zero();
            pts.insert(1, (mid_p, mid_n));
        }
        return pts;
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    *keep.last_mut().unwrap() = true;
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = (points[a].0, points[b].0);
        let ab = pb - pa;
        let ab_len_sq = ab.length_squared();
        let mut best = (0.0f32, 0usize);
        for (i, p) in points.iter().enumerate().take(b).skip(a + 1) {
            let ap = p.0 - pa;
            let d = if ab_len_sq < 1e-8 { ap.length() } else { ap.cross(ab).length() / ab_len_sq.sqrt() };
            if d > best.0 {
                best = (d, i);
            }
        }
        if best.0 > tol {
            keep[best.1] = true;
            if best.1 > a + 1 {
                stack.push((a, best.1));
            }
            if b > best.1 + 1 {
                stack.push((best.1, b));
            }
        }
    }
    let mut pts: Vec<(Vec3, Vec3)> = points.iter().zip(&keep).filter(|(_, k)| **k).map(|(p, _)| *p).collect();
    if pts.len() > max && max >= 2 {
        let last = pts.len() - 1;
        pts = (0..max).map(|i| pts[i * last / (max - 1)]).collect();
    }
    if pts.len() == 2 {
        let mid_p = pts[0].0.lerp(pts[1].0, 0.5);
        let mid_n = pts[0].1.lerp(pts[1].1, 0.5).normalize_or_zero();
        pts.insert(1, (mid_p, mid_n));
    }
    pts
}

/// Extract surface sample positions and normals from a stroke's recipe.
pub(crate) fn stroke_path_points(recipe: &oxy_sculpt::StrokeRecipe) -> Vec<(Vec3, Vec3)> {
    let mut raw = Vec::new();
    for e in &recipe.events {
        match e {
            oxy_sculpt::RecipeEvent::Sample { sample, .. } => {
                if raw.last().is_none_or(|(p, _): &(Vec3, Vec3)| p.distance(sample.position) > 1e-5) {
                    raw.push((sample.position, sample.normal));
                }
            }
            oxy_sculpt::RecipeEvent::Stamp { sample, .. } => {
                if raw.last().is_none_or(|(p, _): &(Vec3, Vec3)| p.distance(sample.position) > 1e-5) {
                    raw.push((sample.position, sample.normal));
                }
            }
            oxy_sculpt::RecipeEvent::Modulation { .. } => {}
        }
    }
    raw
}

/// Fade factor at `t` (0..1 along the curve).
fn curve_fade(t: f32, fade_in: f32, fade_out: f32) -> f32 {
    let ramp = |x: f32, w: f32| if w <= 1e-4 { 1.0 } else { (x / w).clamp(0.0, 1.0) };
    let (a, b) = (ramp(t, fade_in), ramp(1.0 - t, fade_out));
    let s = |x: f32| x * x * (3.0 - 2.0 * x);
    s(a) * s(b)
}

/// A mask extract being previewed (see [`Editor::begin_extract`]).
pub struct ExtractPreview {
    /// Piece the mask belongs to.
    pub source: u64,
    pub mesh: Mesh,
    /// Settings and history revision the mesh was built with.
    thickness: f32,
    smooth: usize,
    revision: u64,
}

/// Name of OxyCharacter's body piece.
pub const LINK_BODY_NAME: &str = "OxyCharacter Body";

pub const LINK_TOPOLOGY_HINT: &str = "This body will return to OxyCharacter as a separate mesh, not a morph. \
     Use subdivision levels (Ctrl+D) to keep it a morph.";

/// A document opened from OxyCharacter. It is linked when a
/// `<file>.oxylink.json` sidecar sits next to it (OxyBrush rewrites `META`
/// on save, so the sidecar, not the file, marks the link). OxyCharacter
/// watches the original file and re-imports it when it changes; the
/// sidecar holds what it needs to do that, and OxyBrush never reads,
/// moves or deletes it.
#[derive(Debug, Clone)]
pub struct Link {
    /// The `.oxb` OxyCharacter wrote and is watching.
    pub path: PathBuf,
    /// Its `<path>.oxylink.json`.
    pub sidecar: PathBuf,
    /// The `OxyCharacter Body` piece and its size when loaded.
    pub body: Option<u64>,
    body_vertices: usize,
    body_triangles: usize,
    /// The "returns as a separate mesh" hint was shown for this document.
    pub hint_shown: bool,
}

impl Link {
    /// `<path>.oxylink.json`.
    pub fn sidecar_for(path: &Path) -> PathBuf {
        let mut s = path.as_os_str().to_owned();
        s.push(".oxylink.json");
        PathBuf::from(s)
    }

    /// The link of a document just opened from `path`, if it has a sidecar.
    pub fn detect(path: &Path, scene: &Scene) -> Option<Link> {
        let sidecar = Self::sidecar_for(path);
        if !sidecar.is_file() {
            return None;
        }
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let sidecar = std::path::absolute(&sidecar).unwrap_or(sidecar);
        let body = scene.pieces.iter().find(|p| p.name == LINK_BODY_NAME);
        Some(Link {
            path,
            sidecar,
            body: body.map(|p| p.id),
            body_vertices: body.map_or(0, |p| p.mesh.vertex_count()),
            body_triangles: body.map_or(0, |p| p.mesh.triangle_count()),
            hint_shown: false,
        })
    }

    /// Copy the sidecar, byte for byte, next to `target` (a Save As of the
    /// linked document), through a temporary file. Nothing to do when
    /// `target` is the original or already has an identical sidecar.
    pub fn copy_sidecar_to(&self, target: &Path) -> std::io::Result<()> {
        let dest = Self::sidecar_for(target);
        let dest_abs = std::path::absolute(&dest).unwrap_or_else(|_| dest.clone());
        if same_path(&dest_abs, &self.sidecar) {
            return Ok(());
        }
        let bytes = std::fs::read(&self.sidecar)?;
        if std::fs::read(&dest).is_ok_and(|b| b == bytes) {
            return Ok(());
        }
        let tmp = Self::sidecar_for(&target.with_extension("oxb.tmp-link"));
        std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &dest)).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }
}

/// A message shown briefly over the viewport.
#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub since: std::time::Instant,
    /// Hints stay up longer than confirmations.
    pub long: bool,
}

impl Toast {
    pub fn duration(&self) -> std::time::Duration {
        std::time::Duration::from_secs(if self.long { 9 } else { 4 })
    }
}

/// Category tabs in the unified Preferences / Settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    /// Pen pressure curve and tablet options.
    Pen,
    /// Appearance settings: theme, colors, layout presets, UI scaling, and shelf options.
    Interface,
    Plugins,
    Keymap,
    Agent,
    Updates,
}

/// Pen pressure after the user's curve. `raw` is the tablet's 0..1 value;
/// pressing to `full` already counts as full pressure, the lightest touch
/// gives `min`, and `gamma` bends the curve in between (1 is a straight
/// line, below 1 light touches go further, above 1 you press harder).
#[cfg(test)]
pub fn map_pressure(raw: f32, gamma: f32, min: f32, full: f32) -> f32 {
    map_pressure_shaped(raw, gamma, LINEAR_PRESSURE_SHAPE, min, full)
}

pub use oxy_sculpt::{LINEAR_PRESSURE_SHAPE, shape_pressure};

/// [`map_pressure`] with a two-point shape on top of the curve: a cubic
/// from (0, 0) to (1, 1) through the control points `shape` = [x1, y1, x2,
/// y2], all clamped to 0..1, so it never decreases. Two points allow an S
/// curve: fine control at both the lightest and the hardest presses.
pub fn map_pressure_shaped(raw: f32, gamma: f32, shape: [f32; 4], min: f32, full: f32) -> f32 {
    let x = (raw / full.clamp(0.3, 1.0)).clamp(0.0, 1.0);
    let min = min.clamp(0.0, 0.5);
    let bent = x.powf(gamma.clamp(0.2, 5.0));
    min + (1.0 - min) * shape_pressure(bent, shape)
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 7] = [
        SettingsTab::General,
        SettingsTab::Pen,
        SettingsTab::Interface,
        SettingsTab::Plugins,
        SettingsTab::Keymap,
        SettingsTab::Agent,
        SettingsTab::Updates,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::General => "General",
            SettingsTab::Pen => "Pen & tablet",
            SettingsTab::Interface => "Appearance",
            SettingsTab::Plugins => "Plugins",
            SettingsTab::Keymap => "Keymap",
            SettingsTab::Agent => "AI agent",
            SettingsTab::Updates => "Updates",
        }
    }
}

/// The tabs of the Appearance section in Preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeTab {
    /// The theme gallery and the looks (preset combinations).
    #[default]
    Themes,
    /// Accent color, UI tint/brightness, buttons, brush icons, and viewport background.
    Colors,
    /// Interface scale, layout presets, panel arrangement, brush shelf, corners, and slider thickness.
    LayoutScale,
}

impl ThemeTab {
    pub const ALL: [ThemeTab; 3] = [ThemeTab::Themes, ThemeTab::Colors, ThemeTab::LayoutScale];

    pub fn label(self) -> &'static str {
        match self {
            ThemeTab::Themes => "Themes",
            ThemeTab::Colors => "Colors",
            ThemeTab::LayoutScale => "Layout & Scale",
        }
    }
}

/// The shape box/lasso selections draw (masking and visibility).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectShape {
    #[default]
    Rectangle,
    Lasso,
    /// Dragged out from its centre.
    Circle,
    /// Filling the box dragged from corner to corner.
    Ellipse,
    /// An open line through clicked points: everything on one side of it.
    Curve,
}

impl SelectShape {
    pub const ALL: [SelectShape; 5] =
        [SelectShape::Rectangle, SelectShape::Lasso, SelectShape::Circle, SelectShape::Ellipse, SelectShape::Curve];

    pub fn label(self) -> &'static str {
        match self {
            SelectShape::Rectangle => "Rectangle",
            SelectShape::Lasso => "Lasso",
            SelectShape::Circle => "Circle",
            SelectShape::Ellipse => "Ellipse",
            SelectShape::Curve => "Curve",
        }
    }

    /// The next shape (the `L` key goes round them).
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|&x| x == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

/// The cutter also offers the original, straight plane-cut gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutterShape {
    Line,
    Shape(SelectShape),
}

impl CutterShape {
    fn label(self) -> &'static str {
        match self {
            Self::Line => "Line",
            Self::Shape(shape) => shape.label(),
        }
    }

    fn next(self) -> Self {
        match self {
            Self::Line => Self::Shape(SelectShape::Rectangle),
            Self::Shape(SelectShape::Curve) => Self::Line,
            Self::Shape(shape) => Self::Shape(shape.next()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveSelectionTarget {
    Selection(SelectAction),
    Cutter { kind: BrushKind, piece: u64 },
}

impl Default for CurveSelectionTarget {
    fn default() -> Self {
        Self::Selection(SelectAction::default())
    }
}

/// A curve selection being drawn: what it will do, and its points
/// (physical px), each smooth (the curve bends through it) or a sharp
/// corner. Drawn by dragging from the first point (released to apply) or
/// by clicking points (Enter applies); an Alt tap while drawing adds a
/// smooth point at the pointer, a second quick tap makes it sharp (#446).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SelectCurve {
    pub target: CurveSelectionTarget,
    pub points: Vec<Vec2>,
    /// Per point: smooth (true) or a sharp corner.
    pub smooth: Vec<bool>,
    /// The press that started it is still held (drawing by dragging).
    pub held: bool,
    /// When Alt went down while drawing, to tell a tap from a hold.
    pub alt_down: Option<std::time::Instant>,
    /// The last Alt tap and the point it added, for a double tap.
    pub last_tap: Option<(std::time::Instant, usize)>,
}

/// What a box/lasso selection does on release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectAction {
    /// Hide everything outside the selection.
    ShowOnly,
    /// Hide the selection.
    Hide,
    #[default]
    Mask,
    Unmask,
    /// Change face groups on the starting piece. Alt picks an existing group.
    PaintGroup {
        piece: u64,
        group: Option<u32>,
    },
}

pub enum Drag {
    None,
    OxyMorphPaint,
    ClothPull,
    FurComb(Box<crate::fur::CombStroke>),
    /// A Paint Groups stroke: painting face group `group` on `piece`, whose
    /// groups were `before` when it started (for undo or Escape). `last`
    /// is the previous dab, to fill the path between pointer events.
    GroupPaint {
        piece: u64,
        group: u32,
        before: Vec<u32>,
        last: Vec3,
        changed: bool,
        /// Shift: smooth group borders instead of painting (#303).
        relax: bool,
    },
    /// Drawing a tube's path (screen points), from `anchor` in the world.
    TubeDraw {
        points: Vec<Vec2>,
        anchor: Vec3,
    },
    /// OxySpheres, Add: pulling a new sphere out of `parent`, on the view
    /// plane through `at` (where the press hit it). `child` is None until
    /// the pointer has moved far enough.
    SphereAdd {
        parent: usize,
        at: Vec3,
        start: Vec2,
        child: Option<usize>,
    },
    /// OxySpheres, Move: `offset` from the pointer's point to the centre.
    SphereMove {
        index: usize,
        offset: Vec3,
    },
    /// OxySpheres, Rotate: a horizontal drag sets the angle from the original pose.
    SphereRotate {
        index: usize,
        start_x: f32,
        rotation: oxy_mesh::armature::BranchRotation,
    },
    /// OxySpheres, Size: dragging up or down from `start_y`.
    SphereSize {
        index: usize,
        start_y: f32,
        start: f32,
    },
    /// Moving one of the open tube's control points.
    TubePoint {
        index: usize,
    },
    /// Shift+drag on a tube point: changing its thickness.
    TubeRadius {
        index: usize,
        start_y: f32,
        start: f32,
    },
    Orbit,
    /// Pressed on empty space with "strokes from empty space" on: the
    /// stroke starts once the pointer reaches the model.
    PendingStroke,
    Pan,
    Stroke {
        stroke: Box<Stroke>,
        grab_plane: (Vec3, Vec3),
        /// Stabilizer: where the brush actually is (physical px), trailing the pointer.
        lazy: Option<Vec2>,
        /// Last pointer position queued for the next frame redraw if coalescing is on.
        queued: Option<Vec2>,
        /// Freehand strokes that may turn into a curve when the pointer is
        /// held still (see [`Editor::tick_hold`]).
        hold: Option<Box<HoldWatch>>,
        /// Dynamic detail for this stroke, when on.
        dyn_topo: Option<Box<DynStroke>>,
    },
    /// Drawing a curve stroke: the pointer path in physical px.
    CurveDraw {
        kind: BrushKind,
        invert: bool,
        points: Vec<Vec2>,
    },
    /// Moving control point `index` of the open curve stroke.
    CurveHandle {
        index: usize,
    },
    /// Dragging a light's marker (Lights window open).
    LightHandle(LightHandle),
    /// Line strokes and resizable Stamp previews.
    Deferred {
        mode: StrokeMode,
        kind: BrushKind,
        invert: bool,
        start: Vec2,
        scene_targets: Option<Arc<oxy_sculpt::SceneProjectTargets>>,
        scene_stamp: Option<Box<SceneStamp>>,
    },
    /// Dragging a transform gizmo handle.
    Gizmo(Box<GizmoDrag>),
    /// A drag in the retopology tool (RFC 0012).
    Retopo(Box<crate::retopo::RetopoDrag>),
    /// A drag in the Poly Edit tool (RFC 0018).
    PolyEdit(Box<crate::polyedit::PolyDrag>),
    PolyGroupPaint(crate::polyedit::PolyGroupStroke),
    /// Ctrl/Cmd+drag in Poly Edit: paint the pick (#442), adding what the
    /// pointer passes over (`adding`) or, when the press took its element
    /// out of the pick, taking it out.
    PolyPaintPick {
        adding: bool,
    },
    /// Box, lasso or ellipse area select in Poly Edit (RFC 0035). `points`
    /// are physical px (rect/ellipse use first and last; Shift on ellipse
    /// snaps to a circle); `add` / `subtract` come from Ctrl/Cmd and Alt at
    /// press time.
    PolyAreaSelect {
        shape: SelectShape,
        points: Vec<Vec2>,
        add: bool,
        subtract: bool,
    },
    /// The transform gizmo on Poly Edit's picked faces, edges or points.
    PolyGizmo(Box<crate::polyedit::PolyGizmoDrag>),
    /// The transform gizmo over several picked pieces (#274).
    MultiGizmo(Box<crate::pieces_ops::MultiGizmoDrag>),
    /// Box or lasso selection; `points` are physical px (rect uses first and last).
    Select {
        action: SelectAction,
        points: Vec<Vec2>,
        shape: SelectShape,
        click_group: Option<u32>,
        /// Where the pointer was while Space is held: the box or lasso
        /// moves with the pointer instead of growing (#329).
        pan_from: Option<Vec2>,
    },
    /// Drag up or down to zoom (a mouse-navigation binding).
    Zoom,
    /// Mask-key press on empty space when that gesture clears or inverts the mask.
    /// A click inverts it; a drag clears it.
    MaskGesture {
        start: Vec2,
    },
    /// Click with Ctrl on mesh while Gizmo is active snaps pivot and aligns to normal;
    /// dragging beyond threshold falls through to mask painting.
    GizmoSnapOrMask {
        start: Vec2,
        hit: oxy_mesh::RayHit,
        ray_dir: Vec3,
    },
    /// Click with the mask key on the model blurs the whole mask (with the
    /// invert key too: sharpens it, as in ZBrush); dragging beyond the
    /// threshold paints the mask (or unmasks) instead.
    MaskBlurOrPaint {
        start: Vec2,
        hit: oxy_mesh::RayHit,
        ray_dir: Vec3,
        sharpen: bool,
    },
    /// Click with Alt on mesh while Gizmo is active snaps pivot;
    /// dragging beyond threshold falls through to carve brush stroke.
    GizmoSnapOrCarve {
        start: Vec2,
        hit: oxy_mesh::RayHit,
        ray_dir: Vec3,
    },
    /// Dragging to scale and orient an inserted primitive on the surface.
    InsertPrimitive {
        start_pixel: Vec2,
        anchor: Vec3,
        normal: Vec3,
        scale: f32,
        shape: oxy_sculpt::InsertShape,
    },
    /// Screen curve cutting gesture (PlaneClip, LineSplit, CutAway).
    /// The straight Line cutter: a two-point line that
    /// defines a view-aligned cutting plane.
    CurveCut {
        kind: BrushKind,
        start: Vec2,
        current: Vec2,
        offset: Vec2,
        pan_origin: Option<(Vec2, Vec2)>,
    },
    /// Closed cutter shape (rectangle, lasso, circle, ellipse) for the
    /// same three cut brushes (#492). `points` are physical px (rect /
    /// circle / ellipse use first and last; lasso accumulates).
    ShapeCut {
        kind: BrushKind,
        shape: SelectShape,
        points: Vec<Vec2>,
        /// Where the pointer was while Space is held: the shape moves
        /// with the pointer instead of growing (#329).
        pan_from: Option<Vec2>,
    },
}

/// The quick menu: shown at `pos` (window physical px). `held`: it closes
/// when its key is released; otherwise on Esc or a click outside it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuickMenu {
    pub pos: Vec2,
    pub held: bool,
}

/// Which brush setting a pointer slider (S, U, I, O) changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliderKind {
    Size,
    Strength,
    PaintStrength,
    FocalShift,
}

impl SliderKind {
    pub fn command(self) -> CommandId {
        match self {
            SliderKind::Size => CommandId::SizeSlider,
            SliderKind::Strength => CommandId::StrengthSlider,
            SliderKind::PaintStrength => CommandId::PaintSlider,
            SliderKind::FocalShift => CommandId::FocalSlider,
        }
    }
}

/// A single slider shown under the pointer, so a brush setting changes
/// without moving to the side panel. Esc, a click outside it, or its key
/// again closes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerSlider {
    pub kind: SliderKind,
    /// Screen position in physical pixels, like `pointer`.
    pub pos: Vec2,
}

/// State of a gizmo drag: the mesh as it was, and how each vertex follows.
pub struct GizmoDrag {
    /// What the drag does (for the combined gizmo, the grabbed handle's
    /// own operation; see `pose::operation`).
    mode: GizmoMode,
    handle: Handle,
    start: Vec2,
    pivot: Vec3,
    rotation: Mat3,
    axis_dirs: [Vec3; 3],
    reposition_pivot: bool,
    original: Vec<Vec3>,
    original_normals: Vec<Vec3>,
    original_chunk_aabbs: Vec<oxy_mesh::Aabb>,
    affected_chunks: Vec<u32>,
    has_soft_weights: bool,
    weights: Vec<f32>,
    screen_axis: Option<Vec2>,
    screen_plane: Option<(Vec2, Vec2)>,
    length: f32,
    world_per_px: f32,
    /// Transform applied so far.
    current: pose::Transform,
    /// Last pointer position queued for frame redraw.
    queued_pos: Option<Vec2>,
    /// The mirror planes it follows (Mirror X/Y/Z).
    mirror: pose::GizmoMirror,
}

/// Something that needs a "discard unsaved changes?" confirmation first.
#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    Quit,
    New(&'static str),
    /// Close the project: back to the start screen over a fresh sphere.
    Close,
    /// Close a tab by index.
    CloseTab(usize),
    OpenProject(PathBuf),
    OpenLink(PathBuf),
    /// Reload the project from its file, dropping the changes since it was
    /// saved (File > Revert). Always asked first.
    Revert,
}

/// Long-running work on a background thread (remesh, a large import, …).
pub struct Job {
    pub label: String,
    pub started: Instant,
    pub doc_id: u64,
    /// Piece receiving the result. An import that only adds pieces leaves
    /// this unused, including when the scene is empty.
    target: u64,
    /// Other pieces consumed by the job (merged away on success).
    consumed: Vec<u64>,
    /// The job holds the target piece's subdivision levels (moved out of
    /// the piece while it runs), so saving must wait for it.
    pub(crate) holds_levels: bool,
    /// Prepended to undo labels this job records (an agent's "Agent: ").
    pub(crate) undo_prefix: String,
    pub(crate) splat_mesh: Option<crate::splat_ui::MeshTask>,
    rx: mpsc::Receiver<Result<JobResult, String>>,
}

/// Meshes read from files, ready to add as pieces.
struct LoadedImport {
    path: PathBuf,
    parts: Vec<ImportedPart>,
}

struct ImportedPart {
    name: String,
    mesh: Mesh,
    inspection: oxy_mesh::topo::ImportTopologyReport,
}

pub(crate) struct ImportFinding {
    /// The fit-to-scene undo step swaps the original and scaled pieces.
    original: u64,
    fitted: u64,
    report: topo::ImportTopologyReport,
    /// Results follow the mesh across topology Undo and Redo.
    repaired: Vec<(u64, topo::ImportTopologyReport)>,
}

impl ImportFinding {
    fn matches(&self, piece: u64) -> bool {
        self.original == piece || self.fitted == piece
    }
}

pub struct ImportRepairResult {
    piece: u64,
    source: [u64; 3],
    repair: topo::ImportRepair,
}

fn repair_source(mesh: &Mesh) -> [u64; 3] {
    [mesh.topology_version(), mesh.edit_version(), mesh.face_version()]
}

/// The outcome of reading a batch of mesh files. Failures are skipped;
/// they do not discard the files that read.
pub struct ImportRead {
    loaded: Vec<LoadedImport>,
    failed: Vec<(PathBuf, String)>,
}

/// What a background job produces for its target piece.
pub enum JobResult {
    RigPose {
        parts: Vec<crate::rig_pose::PosePart>,
        revision: u64,
    },
    MorphBind(crate::oxymorph::BindResult),
    SplatBind(Box<crate::splat_ui::BindResult>),
    SplatBake(Box<crate::splat_ui::BakeResult>),
    SplatMesh {
        scan: oxy_doc::splats::SplatReference,
        mesh: Mesh,
    },
    MorphExported(PathBuf),
    /// Surface instances made real (RFC 0022): the new piece's name, its
    /// mesh and how many copies it holds.
    MadeReal(String, Mesh, usize),
    Fur {
        coat: Arc<oxy_mesh::fur::Coat>,
        source: [u64; 3],
        rebind: Option<Arc<oxy_mesh::fur::Coat>>,
    },
    FurBake {
        bake: Box<oxy_topo::fur_bake::Bake>,
        coat: Arc<oxy_mesh::fur::Coat>,
        source: [u64; 3],
    },
    FurGuides {
        groom: oxy_mesh::fur::Groom,
        coat: Arc<oxy_mesh::fur::Coat>,
        source: [u64; 3],
    },
    /// A new mesh (remesh, merge, decimate); subdivision levels are dropped.
    Mesh(Mesh),
    Remeshed {
        mesh: Mesh,
        scan: Box<crate::splat_ui::RemeshRebind>,
    },
    ProjectedDetail {
        mesh: Mesh,
        source: [u64; 3],
        recolored: bool,
    },
    /// A shaped Line Split, checked against the mesh that was cut.
    OutlineSplit {
        cut: Option<OutlineSplit>,
        source: [u64; 3],
    },
    /// New pieces to add after the target (e.g. a LOD chain), as (name, mesh).
    NewPieces(Vec<(String, Mesh)>),
    /// A new primitive piece (Add > Cylinder, Cone), added and made active.
    Primitive(String, Mesh),
    /// A captured alpha (Capture from view), to add and select.
    Alpha(Alpha),
    /// A stroke re-sculpted with new settings (RFC 0025). `mesh` is the
    /// piece afterwards; the stroke `id` takes `change` as its stored change.
    Resculpt {
        id: u64,
        mesh: Mesh,
        change: StoredChange,
    },
    /// A WebAssembly plugin command finished (RFC 0011).
    Plugin(Box<crate::wasm_plugins::PluginJob>),
    /// A subdivision level change: the new active-level mesh, the stack,
    /// and the stack as it was before (for undo; None if there were no levels).
    Levels {
        mesh: Mesh,
        multires: Option<oxy_mesh::multires::Multires>,
        previous: Option<oxy_mesh::multires::Multires>,
        strokes: Option<(u64, u64, crate::living::LevelStrokeRecords)>,
    },
    /// Pixels read from a local plugin render and tied to its source view.
    ViewportImage(Box<crate::viewport_image::ViewportImage>),
    /// The sampled cross section of the retopology source.
    RetopoContour {
        surface: u64,
        generation: u64,
        revision: u64,
        ring: Option<Vec<Vec3>>,
    },
    /// A projected strip draft, ready for review.
    RetopoStrip(crate::retopo::strip::Built),
    /// A Scene Project stamp evaluated on a copy of the original mesh.
    SceneStamp {
        source: Box<SceneStamp>,
        result: Box<scene_stamp::StampResult>,
    },
    /// A recovered coarse level, ready to install if the source still matches.
    RebuiltLower {
        mesh: Mesh,
        multires: oxy_mesh::multires::Multires,
        revision: u64,
        source_topology: u64,
        source_edits: u64,
        source_faces: u64,
    },
    /// A lightened piece shown at its own level again (no undo step).
    Relevel {
        mesh: Mesh,
        multires: oxy_mesh::multires::Multires,
    },
    /// Files read for Import, applied on the UI thread as new pieces.
    Imported(ImportRead),
    /// An import repair and the report for its candidate geometry.
    ImportRepair(Box<ImportRepairResult>),
    /// An OxySpheres mesh (RFC 0034), to add as a new piece, with the
    /// OxySpheres piece `spheres` that made it, in place of the piece
    /// `replace` (or added).
    Skin {
        spheres: Box<Piece>,
        replace: Option<u64>,
        mesh: Mesh,
    },
    QuadSkinRetry(Box<SphereEdit>, String),
}

/// A change to the active piece's subdivision levels.
#[derive(Debug, Clone, Copy)]
enum LevelChange {
    /// Go to the top level (if needed) and add one above it, smoothed or
    /// split in place.
    Add {
        smooth: bool,
    },
    /// Switch to this level.
    Set(usize),
    DeleteHigher,
    DeleteLower,
    /// Keep only the active level, as a plain mesh (no levels left).
    KeepOnly,
}

/// Level changes that produce more triangles than this run on a worker
/// thread so the window stays responsive (smaller ones are instant).
const LEVEL_JOB_TRIANGLES: usize = 1_000_000;

/// One sample of the brush cursor's surface plane. The next sample eases
/// toward a new normal instead of snapping to it.
#[derive(Clone, Copy)]
struct CursorSmooth {
    piece: u64,
    point: Vec3,
    normal: Vec3,
}

/// Where the surface-aligned brush cursor sits, in world space.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CursorPlane {
    pub point: Vec3,
    pub normal: Vec3,
    /// World-space radius of the ring (the brush size at this depth).
    pub radius: f32,
}

/// A piece and the versions of its mesh: equal keys mean an unchanged mesh.
pub(crate) type MeshKey = (u64, u64, u64, u64);

/// Wheel steps one Zoom in / Zoom out key press is worth (each about 10%).
pub const KEY_ZOOM_STEPS: f32 = 2.0;

pub struct Editor {
    /// Open document sessions (tabs). Guaranteed non-empty.
    pub documents: Vec<Document>,
    /// Index into `documents` for the active tab.
    pub active_document: usize,
    /// Counter for generating unique session document IDs.
    #[allow(dead_code)]
    pub next_doc_id: u64,
    /// History of closed project file paths for reopening (Ctrl+Shift+T).
    pub closed_tab_history: Vec<PathBuf>,
    /// Reopen previously open saved project tabs on startup (RFC 0027).
    pub restore_session: bool,
    /// Preferences: use the system title bar at the next start (RFC 0028).
    pub system_title_bar: bool,
    /// This window has OxyBrush's own title bar (made without the
    /// system's): the menu bar then holds the title and window buttons,
    /// and the window edges resize it. Set by the app when it makes the
    /// window.
    pub own_title_bar: bool,
    /// Whether the window is maximized (for the maximize/restore button).
    pub window_maximized: bool,
    /// What the title bar asked the window to do this frame, for the app.
    pub window_request: Option<crate::title_bar::WindowRequest>,
    /// The menus are in the macOS menu bar, so the window has no menu row
    /// (RFC 0028). Set by the app when it installs them.
    pub native_menu_bar: bool,
    /// The material a new tab starts with (Preferences > General).
    pub new_tab_material: crate::settings::NewTabMaterial,
    /// For a chosen new-tab material: the built-in one, and a custom matcap
    /// by name ("" for none; a name that isn't loaded falls back to the
    /// built-in one).
    pub new_tab_matcap: MatcapPreset,
    pub new_tab_custom_matcap: String,
    /// Monotonic counter bumped when switching/creating tabs for LRU undo eviction.
    pub(crate) tab_use_clock: u64,
    /// Process-wide undo memory budget across all open tabs (4 GiB default).
    pub(crate) shared_undo_cap_bytes: usize,
    /// Pieces copied onto the cross-tab piece clipboard (RFC 0027).
    pub piece_clipboard: Vec<crate::pieces_ops::CopiedPiece>,

    /// Pressure response: effective = pressure ^ gamma (1 = linear, <1 soft, >1 firm).
    pub pressure_gamma: f32,
    /// Strength of the lightest touch (output floor, 0..0.5).
    pub pressure_min: f32,
    /// A pen (or other pressure source) has reported pressure this session.
    pub pen_seen: bool,
    /// A stamp drag moved since the last frame; `flush_stamp` redraws it once.
    pub(crate) viewport_image: Option<crate::viewport_image::ViewportImage>,
    pub(crate) shot_preview: crate::shot_preview::Preview,
    stamp_queued: bool,
    finishing_stamp: Option<scene_stamp::FinishingPreview>,
    /// Pen pressure that already counts as full (0.3..1).
    pub pressure_full: f32,
    /// Two-point shape of the pressure curve: the inner control points of
    /// a cubic from (0, 0) to (1, 1), as [x1, y1, x2, y2] (straight by default).
    pub pressure_shape: [f32; 4],
    /// The same for brush size, when pressure changes the size (#305).
    pub pressure_shape_size: [f32; 4],
    /// The shape masking and visibility selections draw.
    pub selection_shape: SelectShape,
    /// None uses the ordinary Paint Groups brush stroke.
    pub group_paint_shape: Option<SelectShape>,
    /// Cutter shape for Plane Clip / Line Split / Cut Away (#492). Defaults
    /// to Curve (the two-point cutting line); closed shapes flatten, group
    /// or trim the region they enclose.
    pub cut_shape: CutterShape,
    /// A curve selection being clicked out (`SelectShape::Curve`).
    pub select_curve: Option<SelectCurve>,
    /// Set by the UI to ask the platform layer for an alpha file dialog.
    pub request_load_alpha: bool,
    /// Ask the app for a file to export the selected alpha to.
    pub request_export_alpha: bool,
    pub(crate) screenshot_options: Option<crate::snapshot::Options>,
    pub view: ViewSettings,
    /// Keep the brush and its settings for the next session (Preferences).
    pub remember_brushes: bool,
    /// Each brush keeps its own settings (#305); see `brush_looks`.
    pub settings_per_brush: bool,
    /// Show inactive pieces with levels lighter (opt in), under this many
    /// triangles each.
    pub lighter_inactive: bool,
    /// ...including its size (off: one size for every brush).
    pub size_per_brush: bool,
    /// Stored brush looks, including any pressure overrides for the active brush.
    pub(crate) brush_looks: std::collections::HashMap<BrushKind, oxy_sculpt::BrushPreset>,
    /// The brush whose settings are the ones in effect.
    pub(crate) look_kind: Option<BrushKind>,
    /// Ctrl+Z (Undo and Redo) works on the active piece only, instead of
    /// the whole scene.
    pub undo_per_piece: bool,
    /// Closing the gizmo puts back changes not applied (Preferences).
    pub gizmo_done_reverts: bool,
    /// The gizmo's pivot moves to the mask edge / centre of what's unmasked
    /// after every change (on by default). Off, it is found once per piece
    /// and then stays where it is.
    pub gizmo_pivot_follows: bool,
    /// What orbiting turns around: the surface under the pointer (the
    /// default), where the last stroke ended, or the middle of the view.
    pub orbit_around: crate::settings::OrbitAround,
    /// How lengths are shown (Preferences > Units).
    pub units: crate::settings::Units,
    /// The temporary orbit pivot: where the last stroke ended, or the
    /// surface picked under the pointer when an orbit started. Cleared by
    /// framing the view.
    pub orbit_pivot: Option<Vec3>,
    /// This press's orbit has already picked its pivot (Cursor mode).
    orbit_picked: bool,
    /// In-app plugins' remembered panel settings (see `Settings`).
    pub plugin_params: std::collections::BTreeMap<String, Vec<f32>>,
    /// The main window's size, position and state, kept up to date by the
    /// app and saved with the settings (issue #95).
    pub window_geometry: Option<crate::settings::WindowGeometry>,
    /// Brush names in the brush shelf (Preferences > Interface).
    pub show_brush_names: bool,
    /// A side brush shelf as one narrow column (Preferences > Interface).
    pub narrow_shelf: bool,
    /// When dragging empty panel space scrolls it (Preferences > Pen & tablet).
    pub panel_drag_scroll: crate::settings::PanelDragScroll,
    pub decimate_percent: f32,
    /// Opt in to color transfer for both Project Detail commands this session.
    pub project_detail_color: bool,
    pub ui_scale: f32,
    /// The interface scale before it was last changed, until the
    /// Preferences window has been moved back to the same screen position.
    pub ui_scale_from: Option<f32>,
    /// Why the last save failed, shown in a dialog until dismissed (a line
    /// in the status bar was easy to miss, issue #117).
    pub save_error: Option<String>,
    pub show_panels: bool,
    /// The settings panel on its own (Shift+Tab, the view strip's button,
    /// #260). Tab still hides every panel at once.
    pub show_inspector: bool,
    /// Remembered settings-panel width (0 = use the layout default).
    pub inspector_width: f32,
    pub show_shortcuts: bool,
    pub show_about: bool,
    pub show_theme: bool,
    /// The Deform window (RFC 0016), its settings, the deformer being
    /// dragged and the last one applied (for Repeat).
    pub show_deform: bool,
    pub(crate) cloth: Option<crate::cloth_ui::Session>,
    pub(crate) cloth_brush: bool,
    pub deform: crate::deform_ui::DeformSettings,
    /// The Color Filter window: whole-piece vertex color adjustments.
    pub show_color_filter: bool,
    /// When true, Color Filter leaves masked vertices alone.
    pub color_filter_use_mask: bool,
    /// The Surface Noise window (RFC 0045): whole-piece procedural displace.
    pub show_surface_noise: bool,
    pub surface_noise: crate::surface_noise_ui::SurfaceNoiseSettings,
    /// Scale cover window (RFC 0046 / “Dino mode”).
    pub show_scale_cover: bool,
    pub scale_cover: crate::scale_cover_ui::ScaleCoverSettings,
    /// Pieces with more points than this are previewed in the background
    /// while a deformer is dragged (lowered in tests).
    pub deform_background_above: usize,
    pub theme_tab: ThemeTab,
    /// Wireframe settings window (opacity, color picker, presets).
    pub show_wireframe: bool,
    /// The Lights window is open (its markers show in the viewport).
    pub show_lights: bool,
    /// Preferences / Settings window system (replaces the bloated settings dropdown).
    pub show_settings: bool,
    pub settings_tab: SettingsTab,
    /// Welcome window with starter shapes and the basics (shown at startup).
    pub show_welcome: bool,
    /// Interface layout (Standard / Compact / Touch).
    pub layout: crate::settings::UiLayout,
    pub workspace: crate::workspace::WorkspaceSettings,
    /// Show the welcome window at every start (remembered setting).
    pub welcome_at_startup: bool,
    /// On-screen Smooth / Mask / Invert toggles (touch layout); combined
    /// with the keyboard modifiers.
    pub touch_modifiers: Modifiers,
    pub(crate) level_job_triangles: usize,
    /// Opt-in update checks (off unless the user turns them on).
    pub updater: crate::updates::Updater,
    /// The user's saved brush presets (loaded from the library folder).
    pub presets: Vec<oxy_sculpt::BrushPreset>,
    /// Where presets are saved; None in automated runs and tests (nothing is written).
    pub preset_dir: Option<std::path::PathBuf>,
    pub alpha_dir: Option<PathBuf>,
    alpha_library: Vec<Arc<Alpha>>,
    /// Set by the UI: export this preset to a file (platform layer opens a dialog).
    pub request_export_preset: Option<oxy_sculpt::BrushPreset>,
    /// Set by the UI: import a preset file.
    pub request_import_preset: bool,
    /// The user's Recipe Box library (RFC 0026).
    pub parts_library: crate::parts::PartsLibrary,
    /// Where parts are saved; None in automated runs and tests.
    pub parts_dir: Option<std::path::PathBuf>,
    /// Show the movable Recipe Box window (View > Recipe Box).
    pub show_parts_bin: bool,
    /// The Shading window: ambient occlusion, cavity, hard edges and the
    /// inactive pieces look, for the macOS menu bar, which can't hold
    /// sliders (RFC 0028).
    pub show_shading: bool,
    pub show_references: bool,
    pub reference_alignment: Option<crate::references::Alignment>,
    reference_pick_pressed: bool,
    /// Set by the UI: export this part to a file.
    #[allow(dead_code)]
    pub request_export_part: Option<oxy_sculpt::PartDetail>,
    /// Set by the UI: import a part file.
    #[allow(dead_code)]
    pub request_import_part: bool,
    /// Where the brush shelf, the settings panel and the size/strength bar go.
    pub shelf: crate::settings::ShelfPosition,
    pub panels: crate::settings::PanelSide,
    pub menu_docks: crate::menu_dock::MenuDocks,
    pub quick_bar: crate::settings::QuickBar,
    /// Brush order in the shelf (user-arranged); number keys follow it.
    pub brush_order: Vec<BrushKind>,
    /// Favourite brush kinds for the Favorites strip (RFC 0049).
    pub favorite_brushes: Vec<BrushKind>,
    /// Favourite preset names (starred in Presets…); order is display order.
    pub favorite_presets: Vec<String>,
    /// Shading strengths to restore when the shading toggle turns it back on.
    shading_restore: (f32, f32),
    pub high_contrast: bool,
    pub pixels_per_point: f32,
    /// Canvas rectangle in physical pixels: x, y, w, h.
    /// When split view is on, this is the **active** pane only.
    pub canvas: [f32; 4],
    /// Full sculpt canvas (union of panes) in physical pixels.
    pub canvas_full: [f32; 4],
    /// Split view layout ([RFC 0054](../../../docs/rfcs/0054-split-view.md)).
    pub split: crate::split_view::SplitLayout,
    /// Active pane index (0 = left/top, 1 = right/bottom).
    pub active_pane: u8,
    /// Fraction of the split axis given to pane 0 (0.15..=0.85).
    pub split_ratio: f32,
    /// Dragging the split divider.
    pub(crate) split_dragging: bool,
    /// Pointer position in physical pixels.
    pub pointer: Option<Vec2>,
    pub modifiers: Modifiers,
    pub space_held: bool,
    /// Keyboard and mouse bindings. Defaults to the original OxyBrush layout.
    pub keymap: keymap::Keymap,
    /// Waiting for a key: the command, and which of its chords to replace (`None` adds one).
    pub keymap_capture: Option<(CommandId, Option<usize>)>,
    /// Waiting for the key to give this brush (shelf right-click, #259).
    pub brush_key_capture: Option<BrushKind>,
    pub show_keymap: bool,
    /// Set by the keymap window; the platform layer opens the file dialog.
    pub request_import_keymap: bool,
    pub request_export_keymap: bool,
    pub pressure: f32,
    pub drag: Drag,
    pub status: String,
    /// A short message shown over the viewport for a few seconds.
    pub toast: Option<Toast>,
    pub autosaver: autosave::Autosaver,
    pub recoverable: Vec<autosave::Recoverable>,
    pub pending: Option<Pending>,
    pub frame_ms: f32,
    pub quit_now: bool,
    /// Grab captures everything under the brush circle, through the whole
    /// depth of the model.
    pub grab_through: bool,
    /// Size/strength menu at the cursor (right click, or hold Q).
    /// The quick menu's Size or Focal shift slider is under the pointer
    /// or being dragged: the brush ring shows where the menu was opened (#433).
    pub quick_menu_ring: bool,
    pub quick_menu: Option<QuickMenu>,
    /// Key that opened a held quick menu. Releasing that key closes it.
    pub quick_menu_key: Option<keymap::KeyId>,
    /// The S/U/I/O slider under the pointer, if one is open.
    pub pointer_slider: Option<PointerSlider>,
    /// Where the right button went down, to tell a click from a pan.
    rmb_press: Option<Vec2>,
    /// Let a drag on empty space start a stroke when it reaches the model
    /// (orbit with the middle mouse button instead).
    pub stroke_from_empty: bool,
    /// Holding the pointer still during a freehand stroke turns it into an
    /// editable curve.
    pub hold_to_curve: bool,
    /// Ask before turning a held stroke into a curve.
    pub hold_to_curve_ask: bool,
    /// Draw the brush cursor in the tangent plane of the surface under it.
    /// Off (the default): the ring lies flat on the screen.
    pub surface_cursor: bool,
    /// Draw a grid on the floor under the model.
    pub floor_grid: bool,
    /// Draw a remesh density preview grid on the active piece (#552).
    pub show_remesh_density: bool,
    /// Hide the circular brush outline while actively sculpting, keeping only the crosshair.
    pub hide_cursor_during_stroke: bool,
    /// Tab is held (retopology: Tab+drag extends a border edge).
    pub tab_held: bool,
    /// Previous cursor normal, eased toward the latest sample.
    cursor_smooth: Option<CursorSmooth>,
    /// User matcaps (from the library folder), and which one is in use
    /// instead of the built-in `matcap`.
    pub custom_matcaps: Vec<crate::matcaps::CustomMatcap>,
    /// Live matcap preview while hovering a material tile or menu item; None when not hovering.
    pub preview_matcap: Option<(MatcapPreset, Option<usize>)>,
    /// A material being hovered in a picker for the active piece (its key,
    /// see [`Editor::material_key_preset`]); reset every frame.
    pub preview_piece_material: Option<String>,
    /// Library folder for custom matcaps; None in automated runs.
    pub matcap_dir: Option<PathBuf>,
    /// Set by the UI to ask the platform layer for a matcap file dialog.
    pub request_load_matcap: bool,
    /// Snap gizmo drags to steps (also while Shift is held).
    pub gizmo_snap: bool,
    pub gizmo_snap_steps: pose::Snap,
    /// Maximum visible height of the scrollable Pieces outliner box in the inspector.
    pub pieces_box_height: f32,
    /// Command palette / brush picker, while open.
    pub palette: Option<crate::palette::Palette>,
    /// Built-in guide window.
    pub guide: crate::guide::GuideState,
    /// Recently opened or saved files, most recent first (remembered).
    pub recent_files: Vec<PathBuf>,
    /// Perspective lens, 35mm-equivalent millimeters. The camera's field
    /// of view is derived from this; orthographic view does not use it.
    pub focal_mm: f32,
    /// Focal-length window, opened from the view strip, View menu or palette.
    pub show_focal_length: bool,
    /// Opt-in local agent (MCP). Off unless the user turns them on.
    pub agent_enabled: bool,
    /// `http://127.0.0.1:<port>/mcp` while the listener is up.
    pub agent_endpoint: String,
    /// Per-launch token. Not written to settings.
    pub agent_token: String,
    /// An authenticated agent has spoken in the last few seconds.
    pub agent_connected: bool,
    /// The prefix for the undo steps of the MCP call being applied: "Agent: ",
    /// or "Plugin: <name>: " for a Python plugin (set by its listener).
    pub agent_label: String,
    pub(crate) agent_origin: u64,
    /// How glTF/GLB exports are compressed (File menu, Preferences > General).
    pub gltf_compression: oxy_io::GltfCompression,
    /// File type Export proposes. Native macOS save panels (as rfd opens
    /// them) have no file type list, so the type is chosen here.
    pub export_format: ExportFormat,
    /// The Python plugin running now, by name, for the status bar.
    pub plugin_running: Option<String>,
    /// Document session id that the running Python plugin latched onto.
    pub plugin_running_doc: Option<u64>,
    /// Set by the Disconnect button; the app rotates the token and clears it.
    pub agent_disconnect: bool,
    /// Discovered Python plugins.
    pub plugins: Vec<crate::plugins::PluginInfo>,
    /// Set by the UI to ask the platform layer for a Python script file dialog.
    pub request_run_script: bool,
    /// Set by the UI to ask for an `.oxyaddon` file to install.
    pub request_install_addon: bool,
    /// A plugin whose Remove was clicked once (click again to confirm).
    pub confirm_remove_plugin: Option<PathBuf>,
    /// Set by the UI to run a specific discovered plugin script.
    pub request_run_plugin: Option<PathBuf>,
    /// Set by the UI to open the user's plugins folder.
    pub request_open_plugins_dir: bool,
    /// Set by the UI to reload discovered plugins.
    pub request_reload_plugins: bool,
    /// In-app WebAssembly plugins (RFC 0011), loaded on first use.
    pub wasm_plugins: Vec<crate::wasm_plugins::WasmPlugin>,
    /// Why plugin folders didn't load.
    pub wasm_plugin_errors: Vec<String>,
    pub wasm_loaded: bool,
    pub(crate) pending_draft_navigation: Option<crate::wasm_plugins::DraftNavigation>,
    /// Files opened, imported or saved this session. Export will not overwrite them.
    pub(crate) agent_sources: Vec<PathBuf>,
    /// Machine details for bug reports (filled in by the app layer).
    pub system_info: crate::support::SystemInfo,
    /// When true, mouse moves while stroking only queue the latest position;
    /// [`flush_stroke`](Self::flush_stroke) applies it once per frame before drawing.
    pub coalesce_strokes: bool,
    /// Dab time budget in milliseconds (0.0 = unlimited).
    pub dab_budget_ms: f32,
    /// Visual theme preset.
    pub theme: crate::settings::ThemePreset,
    /// Colors, controls or shadows taken from other themes (Theme > Mix).
    pub theme_mix: crate::settings::ThemeMix,
    /// Accent color preset.
    pub accent: crate::settings::AccentPreset,
    /// Custom accent RGB when `accent == AccentPreset::Custom`.
    pub custom_accent: [u8; 3],
    /// Window and button corner rounding style.
    pub corner_style: crate::settings::CornerStyle,
    /// How thick slider bars are (Theme window > Size & shape).
    pub slider_size: crate::settings::SliderSize,
    /// Fill of buttons and other controls; `None` keeps the theme's.
    pub button_color: Option<[u8; 3]>,
    /// Tint color for UI panels and chrome; `None` keeps the base theme neutral.
    pub ui_tint_color: Option<[u8; 3]>,
    /// Strength of the UI tint color in `0.0..=1.0`.
    pub ui_tint_intensity: f32,
    /// UI brightness / intensity offset in `-1.0..=1.0`.
    pub ui_brightness: f32,
    /// Current hue angle in degrees (0..=360) for the UI color slider.
    pub ui_tint_hue: f32,
    /// What color the brush icons' clay is, and the custom one.
    pub brush_icon_color: crate::settings::BrushIconColor,
    pub brush_icon_custom: [u8; 3],
    /// Maximum triangles allowed during subdivision (0 = unlimited).
    pub max_triangles: usize,
    /// Default extrusion thickness for Mask Extract (in scene units).
    pub extract_thickness: f32,
    /// Number of Laplacian boundary smoothing iterations for Mask Extract.
    pub extract_smooth: usize,
    /// How far a Boolean rounds its seam, in voxels (0: sharp) (#285).
    pub boolean_blend: f32,
    /// 3D Print tools dialog visibility.
    pub show_print_dialog: bool,
    /// Mesh topology diagnostics dialog visibility.
    pub show_diagnostics: bool,
    /// Edge loop at mask border: a loop on both sides, how far from the
    /// border (share of the neighbouring faces), and whether the masked
    /// area gets a face group of its own. Kept for the session, like the
    /// other two.
    pub edge_loop_both_sides: bool,
    pub edge_loop_width: f32,
    pub edge_loop_group_masked: bool,
    /// The diagnostics window's last report, for (piece, topology version):
    /// checking a large mesh on every frame was slow, and the report only
    /// changes with the triangles.
    diagnostics_cache: Option<((u64, u64), oxy_mesh::topo::ManifoldReport)>,
    /// Unit scale: millimeters per world unit.
    pub print_scale_mm_per_unit: f32,
    /// The thinnest wall the 3D print check accepts, in millimeters.
    pub print_wall_thickness_mm: f32,
    /// The wall Hollow leaves, in millimeters. Separate from the check's
    /// threshold: they used to share one value, so setting one silently
    /// changed the other.
    pub print_hollow_thickness_mm: f32,
    /// Radius of drain holes in millimeters.
    pub print_drain_hole_radius_mm: f32,
    /// Number of bottom drain holes.
    pub print_drain_hole_count: usize,
    /// Coordinate axis for keyed parts splitting.
    pub print_split_axis: oxy_topo::SplitAxis,
    /// Offset along split axis in world units.
    pub print_split_offset: f32,
    /// Registration pin radius in millimeters.
    pub print_pin_radius_mm: f32,
    /// Registration pin height in millimeters.
    pub print_pin_height_mm: f32,
    /// Clearance tolerance in millimeters for 3D printed pin socket.
    pub print_clearance_mm: f32,
    /// Cached physical print dimensions and material estimates.
    pub print_dimensions_cache: Option<oxy_topo::PrintDimensions>,
    /// Report of local wall thickness across the mesh.
    pub wall_thickness_report: Option<oxy_topo::WallThicknessReport>,
}

impl std::ops::Deref for Editor {
    type Target = Document;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.documents[self.active_document]
    }
}

impl std::ops::DerefMut for Editor {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.documents[self.active_document]
    }
}

impl Editor {
    /// Active document tab.
    #[inline]
    #[allow(dead_code)]
    pub fn active_doc(&self) -> &Document {
        &self.documents[self.active_document]
    }

    /// Mutable active document tab.
    #[inline]
    #[allow(dead_code)]
    pub fn active_doc_mut(&mut self) -> &mut Document {
        &mut self.documents[self.active_document]
    }
}

impl Default for Editor {
    fn default() -> Self {
        let scene = Scene::new(Piece::new("Sphere", primitives::icosphere(6, 1.0)));
        let mut camera = Camera { yaw: 0.0, pitch: 0.15, ..Default::default() };
        camera.frame(scene.bounds());
        let mut doc = Document::new(1, scene, camera);
        doc.last_used = 1;
        Self {
            documents: vec![doc],
            active_document: 0,
            next_doc_id: 2,
            closed_tab_history: Vec::new(),
            restore_session: true,
            system_title_bar: false,
            own_title_bar: false,
            window_maximized: false,
            window_request: None,
            native_menu_bar: false,
            new_tab_material: crate::settings::NewTabMaterial::Current,
            new_tab_matcap: MatcapPreset::Terracotta,
            new_tab_custom_matcap: String::new(),
            tab_use_clock: 1,
            shared_undo_cap_bytes: 4usize << 30,
            piece_clipboard: Vec::new(),
            pressure_gamma: 1.0,
            pressure_min: 0.0,
            pen_seen: false,
            viewport_image: None,
            shot_preview: Default::default(),
            stamp_queued: false,
            finishing_stamp: None,
            pressure_full: 1.0,
            pressure_shape: LINEAR_PRESSURE_SHAPE,
            pressure_shape_size: LINEAR_PRESSURE_SHAPE,
            selection_shape: SelectShape::Rectangle,
            group_paint_shape: None,
            cut_shape: CutterShape::Line,
            select_curve: None,
            request_load_alpha: false,
            request_export_alpha: false,
            screenshot_options: None,
            view: ViewSettings::default(),
            remember_brushes: false,
            settings_per_brush: true,
            lighter_inactive: false,
            size_per_brush: false,
            brush_looks: Default::default(),
            look_kind: None,
            undo_per_piece: false,
            gizmo_done_reverts: false,
            gizmo_pivot_follows: true,
            orbit_around: crate::settings::OrbitAround::Cursor,
            units: crate::settings::Units::Metric,
            orbit_pivot: None,
            orbit_picked: false,
            plugin_params: Default::default(),
            window_geometry: None,
            show_brush_names: true,
            narrow_shelf: false,
            panel_drag_scroll: crate::settings::PanelDragScroll::Pen,
            decimate_percent: 25.0,
            project_detail_color: false,
            ui_scale: 1.0,
            ui_scale_from: None,
            save_error: None,
            show_panels: true,
            show_inspector: true,
            inspector_width: 0.0,
            show_shortcuts: false,
            show_about: false,
            show_theme: false,
            show_deform: false,
            cloth: None,
            cloth_brush: false,
            deform: Default::default(),
            show_color_filter: false,
            color_filter_use_mask: true,
            show_surface_noise: false,
            surface_noise: Default::default(),
            show_scale_cover: false,
            scale_cover: Default::default(),
            deform_background_above: crate::deform_ui::BACKGROUND_ABOVE,
            theme_tab: ThemeTab::Themes,
            show_wireframe: false,
            show_lights: false,
            show_settings: false,
            settings_tab: SettingsTab::default(),
            show_welcome: true,
            layout: crate::settings::UiLayout::Standard,
            workspace: Default::default(),
            welcome_at_startup: false,
            touch_modifiers: Modifiers::default(),
            level_job_triangles: LEVEL_JOB_TRIANGLES,
            updater: Default::default(),
            presets: Vec::new(),
            preset_dir: None,
            alpha_dir: None,
            alpha_library: Vec::new(),
            request_export_preset: None,
            request_import_preset: false,
            parts_library: crate::parts::PartsLibrary::default(),
            parts_dir: None,
            show_parts_bin: false, // remembered in settings as `recipe_box`; open from View > Recipe Box
            show_shading: false,
            show_references: false,
            reference_alignment: None,
            reference_pick_pressed: false,
            request_export_part: None,
            request_import_part: false,
            shelf: Default::default(),
            panels: Default::default(),
            menu_docks: Default::default(),
            quick_bar: Default::default(),
            brush_order: BrushKind::ALL.to_vec(),
            favorite_brushes: Vec::new(),
            favorite_presets: Vec::new(),
            shading_restore: (0.7, 0.6),
            high_contrast: false,
            pixels_per_point: 1.0,
            canvas: [0.0, 0.0, 1.0, 1.0],
            canvas_full: [0.0, 0.0, 1.0, 1.0],
            split: crate::split_view::SplitLayout::Off,
            active_pane: 0,
            split_ratio: 0.5,
            split_dragging: false,
            pointer: None,
            modifiers: Modifiers::default(),
            space_held: false,
            keymap: keymap::Keymap::default(),
            keymap_capture: None,
            brush_key_capture: None,
            show_keymap: false,
            request_import_keymap: false,
            request_export_keymap: false,
            pressure: 1.0,
            drag: Drag::None,
            status: "Welcome to OxyBrush. Drag on the model to sculpt, drag on empty space to orbit. Press F1 for shortcuts.".into(),
            toast: None,
            autosaver: autosave::Autosaver::new(None, Duration::from_secs(120)),
            recoverable: Vec::new(),
            pending: None,
            frame_ms: 0.0,
            grab_through: false,
            quick_menu_ring: false,
            quick_menu: None,
            quick_menu_key: None,
            pointer_slider: None,
            rmb_press: None,
            stroke_from_empty: false,
            hold_to_curve: true,
            hold_to_curve_ask: false,
            surface_cursor: false,
            floor_grid: true,
            show_remesh_density: false,
            hide_cursor_during_stroke: true,
            tab_held: false,
            cursor_smooth: None,
            custom_matcaps: Vec::new(),
            preview_matcap: None,
            preview_piece_material: None,
            matcap_dir: None,
            request_load_matcap: false,
            gizmo_snap: false,
            gizmo_snap_steps: pose::Snap::DEFAULT,
            pieces_box_height: 240.0,
            palette: None,
            guide: Default::default(),
            recent_files: Vec::new(),
            focal_mm: default_focal_mm(),
            show_focal_length: false,
            agent_enabled: false,
            agent_endpoint: String::new(),
            agent_token: String::new(),
            agent_connected: false,
            agent_label: oxy_mcp::AGENT_LABEL.to_owned(),
            agent_origin: 0,
            gltf_compression: oxy_io::GltfCompression::None,
            export_format: ExportFormat::default(),
            plugin_running: None,
            plugin_running_doc: None,
            agent_disconnect: false,
            plugins: crate::plugins::discover_plugins(),
            request_run_script: false,
            request_install_addon: false,
            confirm_remove_plugin: None,
            request_run_plugin: None,
            request_open_plugins_dir: false,
            request_reload_plugins: false,
            wasm_plugins: Vec::new(),
            wasm_plugin_errors: Vec::new(),
            wasm_loaded: false,
            pending_draft_navigation: None,
            agent_sources: Vec::new(),
            quit_now: false,
            system_info: Default::default(),
            coalesce_strokes: false,
            dab_budget_ms: 0.0,
            theme: crate::settings::ThemePreset::Graphite,
            theme_mix: Default::default(),
            accent: crate::settings::AccentPreset::Terracotta,
            custom_accent: [0xE0, 0x7A, 0x4F],
            corner_style: crate::settings::CornerStyle::Rounded,
            slider_size: crate::settings::SliderSize::Normal,
            button_color: None,
            ui_tint_color: None,
            ui_tint_intensity: 0.0,
            ui_brightness: 0.0,
            ui_tint_hue: 210.0,
            brush_icon_color: crate::settings::BrushIconColor::Clay,
            brush_icon_custom: crate::settings::DEFAULT_BRUSH_ICON_RGB,
            max_triangles: crate::settings::default_max_triangles(),
            extract_thickness: 0.02,
            extract_smooth: 2,
            boolean_blend: oxy_topo::DEFAULT_BOOLEAN_BLEND,
            show_print_dialog: false,
            show_diagnostics: false,
            edge_loop_both_sides: true,
            edge_loop_width: 0.25,
            edge_loop_group_masked: true,
            diagnostics_cache: None,
            print_scale_mm_per_unit: 10.0,
            print_wall_thickness_mm: 2.0,
            print_hollow_thickness_mm: 2.0,
            print_drain_hole_radius_mm: 2.5,
            print_drain_hole_count: 1,
            print_split_axis: oxy_topo::SplitAxis::Y,
            print_split_offset: 0.0,
            print_pin_radius_mm: 3.0,
            print_pin_height_mm: 6.0,
            print_clearance_mm: 0.2,
            print_dimensions_cache: None,
            wall_thickness_report: None,
        }
    }
}

fn kind_index(k: BrushKind) -> usize {
    BrushKind::ALL.iter().position(|&x| x == k).unwrap_or(0)
}

/// Even-odd point-in-polygon test.
pub(crate) fn point_in_polygon(p: Vec2, poly: &[Vec2]) -> bool {
    let mut inside = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Normal facing the viewer.
fn facing(normal: Vec3, ray_dir: Vec3) -> Vec3 {
    if normal.dot(ray_dir) > 0.0 { -normal } else { normal }
}

/// Ease a cursor normal toward a new sample.
///
/// `raw` is already a distance-weighted average, so a one-pixel step on a
/// dense mesh barely changes it. The ease covers what that average cannot:
/// a hard edge, where the average turns quickly, and a stroke that reshapes
/// the surface under a pointer that is hardly moving. Travel of about one
/// brush radius catches up. A resting pointer takes a tenth of the new
/// normal per sample, little enough that one noisy sample cannot twitch
/// the plane. A normal that has flipped (the other side of a thin part)
/// snaps, because blending through zero would collapse the plane.
fn ease_cursor_normal(prev: Vec3, prev_point: Vec3, raw: Vec3, point: Vec3, radius: f32) -> Vec3 {
    let raw = raw.normalize_or_zero();
    if raw == Vec3::ZERO {
        return prev.normalize_or(Vec3::Y);
    }
    // Only a reversal (the other side of a thin part) snaps. A right-angle
    // turn, like a cube edge, still eases; blending that does not pass
    // through zero.
    if prev.dot(raw) < 0.0 {
        return raw;
    }
    let travel = prev_point.distance(point);
    let follow = 1.0 - (-travel / radius.max(1e-5) * 8.0).exp();
    let alpha = follow.max(0.1);
    prev.lerp(raw, alpha).normalize_or(raw)
}

fn same_path(a: &Path, b: &Path) -> bool {
    let (a, b) = (
        std::path::absolute(a).unwrap_or_else(|_| a.to_path_buf()),
        std::path::absolute(b).unwrap_or_else(|_| b.to_path_buf()),
    );
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

impl Editor {
    /// Enable autosave into the platform data directory and look for
    /// work left behind by crashed sessions.
    pub fn enable_autosave(&mut self) {
        let dir = autosave::autosave_dir();
        if let Some(d) = &dir {
            self.recoverable = autosave::find_recoverable(d);
        }
        self.autosaver = autosave::Autosaver::new(dir, Duration::from_secs(120));
    }

    pub fn is_modified(&self) -> bool {
        self.documents[self.active_document].is_dirty()
    }

    pub(crate) fn mark_morph_changed(&mut self) {
        self.morph_unsaved = true;
        self.morph_autosave_pending = true;
    }

    pub fn title(&self) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or("Untitled".into(), |n| n.to_string_lossy().into_owned());
        format!("{}{name} — OxyBrush", if self.is_modified() { "• " } else { "" })
    }

    pub fn strength(&self, k: BrushKind) -> f32 {
        self.strengths[kind_index(k)]
    }

    pub fn strength_mut(&mut self, k: BrushKind) -> &mut f32 {
        &mut self.strengths[kind_index(k)]
    }

    /// Gravity of brush `k` (each brush keeps its own).
    pub fn gravity(&self, k: BrushKind) -> f32 {
        self.gravities[kind_index(k)]
    }

    pub fn gravity_mut(&mut self, k: BrushKind) -> &mut f32 {
        &mut self.gravities[kind_index(k)]
    }

    pub fn canvas_size(&self) -> Vec2 {
        Vec2::new(self.canvas[2].max(1.0), self.canvas[3].max(1.0))
    }

    pub fn canvas_local(&self, p: Vec2) -> Vec2 {
        p - Vec2::new(self.canvas[0], self.canvas[1])
    }

    /// Cameras for pane 0 and pane 1 in layout order (left/top, right/bottom).
    pub fn pane_cameras(&self) -> [&Camera; 2] {
        if self.active_pane == 0 { [&self.camera, &self.camera_other] } else { [&self.camera_other, &self.camera] }
    }

    /// Apply a split layout. Enabling split seeds the other pane from the
    /// current camera when it still matches (first time).
    pub fn set_split(&mut self, layout: crate::split_view::SplitLayout) {
        self.oxymorph_set_compare(false);
        if layout.is_split() && !self.split.is_split() {
            // Fresh split: other pane starts as a useful orthographic front.
            let doc = &mut self.documents[self.active_document];
            let mut other = doc.camera;
            other.orthographic = true;
            other.snap(0.0, 0.0);
            doc.camera_other = other;
            doc.snap_orbit_other = None;
            self.active_pane = 0;
        }
        if !layout.is_split() {
            self.active_pane = 0;
            self.split_dragging = false;
        }
        self.split = layout;
        self.apply_pane_canvas();
        self.status = format!("Split view: {}", layout.label());
    }

    /// Keep [`Self::canvas`] equal to the active pane inside [`Self::canvas_full`].
    pub fn apply_pane_canvas(&mut self) {
        if let Some((pane, _)) = self.oxymorph_comparison() {
            self.canvas = pane.rect(self.canvas_full);
            return;
        }
        if !self.split.is_split() {
            self.canvas = self.canvas_full;
            return;
        }
        let panes = crate::split_view::pane_rects(self.split, self.canvas_full, self.split_ratio);
        self.canvas = panes[self.active_pane as usize];
    }

    /// Make `pane` active, swapping cameras so `self.camera` is that pane's.
    pub fn activate_pane(&mut self, pane: u8) {
        let pane = if self.split.is_split() { pane.min(1) } else { 0 };
        if pane == self.active_pane {
            self.apply_pane_canvas();
            return;
        }
        let doc = &mut self.documents[self.active_document];
        std::mem::swap(&mut doc.camera, &mut doc.camera_other);
        std::mem::swap(&mut doc.snap_orbit, &mut doc.snap_orbit_other);
        self.active_pane = pane;
        self.apply_pane_canvas();
    }

    /// Pick the pane under `pos` (and activate it) before a press begins.
    pub fn activate_pane_at(&mut self, pos: Vec2) {
        if let Some(pane) = crate::split_view::pane_at(self.split, self.canvas_full, self.split_ratio, pos) {
            self.activate_pane(pane);
        }
    }

    /// Surface raycast hit on the active mesh under a physical pixel position.
    pub fn surface_hit_at(&self, pixel: Vec2) -> Option<oxy_mesh::RayHit> {
        let (o, d) = self.camera.ray(self.canvas_local(pixel), self.canvas_size());
        self.scene.try_active()?.mesh.raycast(o, d)
    }

    /// Presses can start in either pane or on the divider.
    pub fn pointer_in_full_canvas(&self) -> bool {
        let [x, y, width, height] = self.canvas_full;
        self.pointer.is_some_and(|p| p.x >= x && p.y >= y && p.x < x + width && p.y < y + height)
    }

    pub fn pointer_in_canvas(&self) -> bool {
        self.pointer.is_some_and(|p| {
            let l = self.canvas_local(p);
            l.x >= 0.0 && l.y >= 0.0 && l.x < self.canvas[2] && l.y < self.canvas[3]
        })
    }

    /// A box or lasso (or cut line) is being drawn, which Space moves:
    /// the key's own command waits.
    pub fn space_moves_drag(&self) -> bool {
        matches!(self.drag, Drag::Select { .. } | Drag::CurveCut { .. } | Drag::ShapeCut { .. })
    }

    pub fn is_stroking(&self) -> bool {
        matches!(
            self.drag,
            Drag::Stroke { .. }
                | Drag::InsertPrimitive { .. }
                | Drag::CurveCut { .. }
                | Drag::ShapeCut { .. }
                | Drag::GroupPaint { .. }
                | Drag::OxyMorphPaint
                | Drag::ClothPull
                | Drag::FurComb(_)
        )
    }

    /// The user is mid-edit. An agent waits rather than applying a change
    /// under a stroke, gizmo drag or selection.
    pub fn agent_input_busy(&self) -> bool {
        matches!(
            self.drag,
            Drag::Stroke { .. }
                | Drag::InsertPrimitive { .. }
                | Drag::CurveCut { .. }
                | Drag::ShapeCut { .. }
                | Drag::GroupPaint { .. }
                | Drag::OxyMorphPaint
                | Drag::ClothPull
                | Drag::FurComb(_)
                | Drag::Gizmo(_)
                | Drag::Deferred { .. }
                | Drag::CurveDraw { .. }
                | Drag::CurveHandle { .. }
                | Drag::Select { .. }
                | Drag::PendingStroke
                | Drag::GizmoSnapOrMask { .. }
                | Drag::MaskBlurOrPaint { .. }
                | Drag::GizmoSnapOrCarve { .. }
        )
    }

    /// Remember a file this session read or wrote, so an agent export cannot replace it.
    pub(crate) fn protect_path(&mut self, path: &Path) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        if !self.agent_sources.iter().any(|p| same_path(p, &path)) {
            self.agent_sources.push(path);
        }
    }

    /// True when `path` is the open project or a file this session already touched.
    pub(crate) fn protected_path(&self, path: &Path) -> bool {
        self.path.as_ref().is_some_and(|p| same_path(p, path)) || self.agent_sources.iter().any(|p| same_path(p, path))
    }

    /// Keyboard modifiers combined with the on-screen touch toggles, as raw keys.
    /// Mouse navigation matches these. Brush behavior uses [`brush_roles`](Self::brush_roles).
    pub fn active_modifiers(&self) -> Modifiers {
        let (k, t) = (self.modifiers, self.touch_modifiers);
        Modifiers { shift: k.shift || t.shift, ctrl: k.ctrl || t.ctrl, alt: k.alt || t.alt }
    }

    /// What the held keys mean for sculpting. `shift` is smooth, `ctrl` is mask
    /// and `alt` is invert, after the keymap's role assignment. The touch
    /// layout's Smooth / Mask / Invert buttons always mean those roles, even
    /// when the keyboard keys have been moved.
    pub fn brush_roles(&self) -> Modifiers {
        let keys = self.modifiers;
        let touch = self.touch_modifiers;
        Modifiers {
            shift: touch.shift || self.keymap.smooth.held(keys),
            ctrl: touch.ctrl || self.keymap.mask.held(keys),
            alt: touch.alt || self.keymap.invert.held(keys),
        }
    }

    /// The 45° snap key is down. Touch toggles do not snap the view; they sculpt.
    pub fn snap_modifier_held(&self) -> bool {
        self.keymap.snap.is_some_and(|k| k.held(self.modifiers))
    }

    /// Return the active theme accent color.
    pub fn accent_color(&self) -> egui::Color32 {
        let rgb = self.accent.rgb(self.custom_accent);
        egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])
    }

    /// Current preferences, for saving.
    pub fn settings(&self) -> crate::settings::Settings {
        let (session_files, session_active) = if self.restore_session {
            let mut files = Vec::new();
            let mut active = 0;
            for (i, d) in self.documents.iter().enumerate() {
                if let Some(p) = &d.path
                    && d.bridge.is_none()
                {
                    if i == self.active_document {
                        active = files.len();
                    }
                    files.push(p.clone());
                }
            }
            (files, active)
        } else {
            (Vec::new(), 0)
        };
        crate::settings::Settings {
            layout: self.layout,
            workspace: self.workspace.clone(),
            ui_scale: self.ui_scale,
            high_contrast: self.high_contrast,
            welcome_at_startup: self.welcome_at_startup,
            autosave_minutes: if self.autosaver.enabled { self.autosaver.interval.as_secs_f32() / 60.0 } else { 0.0 },
            matcap: self.matcap,
            shelf: self.shelf,
            panels: self.panels,
            menu_docks: self.menu_docks,
            quick_bar: self.quick_bar,
            brush_order: self.brush_order.clone(),
            favorite_brushes: self.favorite_brushes.clone(),
            favorite_presets: self.favorite_presets.clone(),
            ambient_occlusion: self.view.ambient_occlusion,
            cavity: self.view.cavity,
            anti_aliasing: self.view.anti_aliasing,
            updates: self.updater.mode,
            update_channel: self.updater.channel,
            update_last_check: self.updater.last_check,
            update_skip: self.updater.skip.clone(),
            update_beta_skip: self.updater.beta_skip.clone(),
            flat_shading: self.view.flat_shading,
            hard_edge_angle: self.view.hard_edge_angle,
            show_vertex_color: self.view.show_vertex_color,
            inactive_look: self.view.inactive_look,
            inactive_strength: self.view.inactive_strength,
            inactive_color: self.view.inactive_color,
            xray_scope: self.view.xray_scope,
            wireframe: self.view.wireframe,
            wireframe_opacity: self.view.wireframe_opacity,
            wireframe_color: self.view.wireframe_color,
            stroke_from_empty: self.stroke_from_empty,
            hold_to_curve: self.hold_to_curve,
            hold_to_curve_ask: self.hold_to_curve_ask,
            lighting: self.view.lighting,
            curve_move_centred: self.curve_move_centred,
            dyntopo: self.dyntopo,
            dyntopo_detail: self.dyntopo_detail,
            pressure_gamma: self.pressure_gamma,
            pressure_min: self.pressure_min,
            pressure_full: self.pressure_full,
            pressure_shape: self.pressure_shape,
            pressure_shape_size: self.pressure_shape_size,
            surface_cursor: self.surface_cursor,
            floor_grid: self.floor_grid,
            hide_cursor_during_stroke: self.hide_cursor_during_stroke,
            agent_mcp: self.agent_enabled,
            split_view: self.split.key().into(),
            split_ratio: self.split_ratio,
            custom_matcap: self
                .custom_matcap
                .and_then(|i| self.custom_matcaps.get(i))
                .map_or(String::new(), |m| m.name.clone()),
            background_style: self.view.background_style,
            background: self.view.background,
            background_center: self.view.background_center,
            focal_mm: self.focal_mm,
            recent_files: self.recent_files.clone(),
            theme: self.theme,
            theme_mix: self.theme_mix,
            accent: self.accent,
            custom_accent: self.custom_accent,
            corner_style: self.corner_style,
            slider_size: self.slider_size,
            button_color: self.button_color,
            ui_tint_color: self.ui_tint_color,
            ui_tint_intensity: self.ui_tint_intensity,
            ui_brightness: self.ui_brightness,
            brush_icon_color: self.brush_icon_color,
            brush_icon_custom: self.brush_icon_custom,
            max_triangles: self.max_triangles,
            extract_thickness: self.extract_thickness,
            extract_smooth: self.extract_smooth,
            remesh_engine: self.remesh_engine,
            boolean_blend: self.boolean_blend,
            brush: self.remember_brushes.then(|| self.capture_preset("Last brush")),
            brush_strengths: if self.remember_brushes {
                BrushKind::ALL.iter().map(|&k| (k, self.strength(k))).collect()
            } else {
                Vec::new()
            },
            brush_gravity: if self.remember_brushes {
                BrushKind::ALL.iter().map(|&k| (k, self.gravity(k))).filter(|&(_, g)| g > 0.0).collect()
            } else {
                Vec::new()
            },
            remember_brushes: self.remember_brushes,
            settings_per_brush: self.settings_per_brush,
            lighter_inactive: self.lighter_inactive,
            size_per_brush: self.size_per_brush,
            brush_looks: if self.remember_brushes { self.brush_looks_to_save() } else { Vec::new() },
            undo_per_piece: self.undo_per_piece,
            gizmo_done_reverts: self.gizmo_done_reverts,
            gizmo_pivot_follows: self.gizmo_pivot_follows,
            orbit_around: self.orbit_around,
            units: self.units,
            scene_unit_mm: self.print_scale_mm_per_unit,
            subdivision_quads: self.subdivision_scheme == oxy_mesh::multires::Scheme::CatmullClark,
            subdivision_smooth: self.subdivision_smooth,
            radius_on_model: self.radius_on_model,
            living_strokes: self.living.enabled,
            living_save: self.living.save,
            living_budget_mb: self.living.budget_mb,
            gltf_compression: self.gltf_compression,
            brush_radius_world: if self.radius_on_model && self.remember_brushes {
                self.brush_radius_world
            } else {
                0.0
            },
            plugin_params: self.plugin_params.clone(),
            window: self.window_geometry,
            show_brush_names: self.show_brush_names,
            narrow_shelf: self.narrow_shelf,
            recipe_box: self.show_parts_bin,
            settings_panel: self.show_inspector,
            inspector_width: self.inspector_width,
            panel_drag_scroll: self.panel_drag_scroll,
            alpha_capture_size: self.capture_alpha_size,
            pieces_box_height: self.pieces_box_height,
            restore_session: self.restore_session,
            system_title_bar: self.system_title_bar,
            session_files,
            session_active,
            new_tab_material: self.new_tab_material,
            new_tab_matcap: self.new_tab_matcap,
            new_tab_custom_matcap: self.new_tab_custom_matcap.clone(),
        }
    }

    /// Gradient or flat viewport backdrop.
    pub fn set_background_style(&mut self, style: BackgroundStyle) {
        self.view.background_style = style;
        self.status = format!("Viewport background: {}", style.label().to_lowercase());
    }

    /// Built-in gradient and its colors.
    pub fn reset_background(&mut self) {
        self.view.reset_background();
        self.status = "Viewport background reset to the default gradient".into();
    }

    /// Apply a focal length. `announce` updates the status bar; loading
    /// settings stays quiet so the welcome text is not replaced.
    fn apply_focal_mm(&mut self, mm: f32, announce: bool) {
        let mm = quantize_focal_mm(mm);
        if (mm - self.focal_mm).abs() < 1e-4 {
            return;
        }
        // Keep the framing at the surface in view, not at a target deep
        // inside the model (a long lens then a short one used to put the
        // camera inside it, #419).
        let mut next = self.camera;
        next.set_focal_length_mm(mm);
        self.anchor_view_to_surface(next.distance);
        self.camera.set_focal_length_mm(mm);
        self.focal_mm = mm;
        if announce {
            let deg = self.camera.fov_y.to_degrees();
            self.status = if self.camera.orthographic {
                format!("Focal length {mm:.2} mm ({deg:.1}°). Orthographic view is unchanged.")
            } else {
                format!("Focal length {mm:.2} mm, {deg:.1}° vertical field of view")
            };
        }
    }

    /// Set the perspective lens. The subject at the orbit target keeps its
    /// size; zoom (the camera distance the wheel changes) is left as it was.
    pub fn set_focal_mm(&mut self, mm: f32) {
        self.apply_focal_mm(mm, true);
    }

    /// Back to the lens the viewport shipped with (35° vertical).
    pub fn reset_focal_length(&mut self) {
        self.apply_focal_mm(default_focal_mm(), true);
    }

    /// Whether viewport shading (ambient occlusion or cavity) is on.
    pub fn shading_on(&self) -> bool {
        self.view.ambient_occlusion > 0.0 || self.view.cavity > 0.0
    }

    /// Open the unified Preferences / Settings window at the given tab.
    /// The color brush icons are drawn in, or `None` for the original clay.
    pub fn brush_icon_rgb(&self) -> Option<[u8; 3]> {
        match self.brush_icon_color {
            crate::settings::BrushIconColor::Clay => {
                if self.theme_mix.controls(self.theme) == crate::settings::ControlStyle::SculptorClay {
                    Some(crate::settings::SILVER_CLAY_RGB)
                } else {
                    None
                }
            }
            crate::settings::BrushIconColor::Silver => Some(crate::settings::SILVER_CLAY_RGB),
            crate::settings::BrushIconColor::Accent => Some(self.accent.rgb(self.custom_accent)),
            crate::settings::BrushIconColor::Custom => Some(self.brush_icon_custom),
        }
    }

    /// Open Preferences on the Appearance tab with `tab` selected.
    pub fn open_theme(&mut self, tab: ThemeTab) {
        self.show_settings = true;
        self.show_theme = true;
        self.settings_tab = SettingsTab::Interface;
        self.theme_tab = tab;
    }

    /// Put every theme setting back to the default look: Graphite, the
    /// terracotta accent, rounded corners, normal sliders, theme button and clay brush icon colors, 100% interface
    /// scale and the default viewport background.
    pub fn reset_theme(&mut self) {
        self.theme = crate::settings::ThemePreset::default();
        self.theme_mix = Default::default();
        self.high_contrast = false;
        self.accent = crate::settings::AccentPreset::default();
        self.corner_style = crate::settings::CornerStyle::default();
        self.slider_size = crate::settings::SliderSize::default();
        self.button_color = None;
        self.ui_tint_color = None;
        self.ui_tint_intensity = 0.0;
        self.ui_brightness = 0.0;
        self.brush_icon_color = crate::settings::BrushIconColor::Clay;
        if self.ui_scale != 1.0 {
            self.ui_scale_from = Some(self.ui_scale);
            self.ui_scale = 1.0;
        }
        self.view.reset_background();
        self.status = "Theme reset to the default look".into();
    }

    /// Whether pen panel gestures are on (RFC 0015): with a pen once its
    /// pressure has been seen, always, or never.
    pub fn pen_panels_active(&self) -> bool {
        match self.panel_drag_scroll {
            crate::settings::PanelDragScroll::Always => true,
            crate::settings::PanelDragScroll::Off => false,
            crate::settings::PanelDragScroll::Pen => self.pen_seen,
        }
    }

    /// Whether a press on a panel should count as a touch for egui (RFC 0015),
    /// so dragging empty panel space scrolls it and holding still shows a
    /// control's tooltip or opens its menu, as on a touch screen. A pen is
    /// recognised by its pressure: `since_pressure` is how long ago the last
    /// pressure reading arrived.
    pub fn press_counts_as_touch(&self, since_pressure: Option<std::time::Duration>) -> bool {
        match self.panel_drag_scroll {
            crate::settings::PanelDragScroll::Always => true,
            crate::settings::PanelDragScroll::Off => false,
            crate::settings::PanelDragScroll::Pen => since_pressure.is_some_and(|d| d.as_secs_f32() < 1.5),
        }
    }

    pub fn open_settings(&mut self, tab: SettingsTab) {
        self.show_settings = true;
        self.settings_tab = tab;
        self.show_theme = tab == SettingsTab::Interface;
    }

    /// Turn viewport shading off, or back on at the strengths it had.
    pub fn toggle_shading(&mut self) {
        if self.shading_on() {
            self.shading_restore = (self.view.ambient_occlusion, self.view.cavity);
            (self.view.ambient_occlusion, self.view.cavity) = (0.0, 0.0);
            self.status = "Shading off: plain material".into();
        } else {
            let (ao, cavity) = self.shading_restore;
            (self.view.ambient_occlusion, self.view.cavity) =
                if ao > 0.0 || cavity > 0.0 { (ao, cavity) } else { (0.7, 0.6) };
            self.status = "Shading on: ambient occlusion and cavity".into();
        }
    }

    /// Move the brush at shelf position `from` to position `to`.
    pub fn move_brush(&mut self, from: usize, to: usize) {
        if from < self.brush_order.len() && to < self.brush_order.len() && from != to {
            let k = self.brush_order.remove(from);
            self.brush_order.insert(to, k);
        }
    }

    /// Brush for number key `n` (1–9, then 0 for the tenth), in shelf order.
    /// Reorder the brush list by name (the number keys follow the new order).
    pub fn sort_brushes_alphabetically(&mut self) {
        self.brush_order.sort_by_key(|k| k.label().to_lowercase());
        self.status = "Brushes sorted A–Z".into();
    }

    pub fn brush_for_number_key(&self, n: u32) -> Option<BrushKind> {
        let i = if n == 0 { 9 } else { n as usize - 1 };
        self.brush_order.get(i).copied()
    }

    /// Key shown next to a brush in the shelf: the binding for its slot, if it has one.
    pub fn number_key(&self, k: BrushKind) -> Option<String> {
        // A key given to the brush itself comes first (#259).
        if let Some(chord) = self.keymap.brush_key(k) {
            return Some(chord.label());
        }
        let slot = self.brush_order.iter().position(|b| *b == k)?;
        let id = CommandId::from_brush_slot(slot)?;
        let label = self.keymap.primary(id);
        if label.is_empty() { None } else { Some(label) }
    }

    /// Pick brush `k` from its own key (#259).
    pub fn pick_brush_from_key(&mut self, k: BrushKind) {
        self.brush_kind = k;
        self.status = format!("{} brush", k.label());
    }

    /// Give brush `k` the key `chord` (#259) and say what that changed: the
    /// brush that had the key loses it, and a command on the same key now
    /// needs another (the brush wins).
    pub fn give_brush_key(&mut self, k: BrushKind, chord: crate::keymap::Chord) {
        let previous = self.keymap.set_brush_key(k, chord);
        let mut msg = format!("{} brush: {}", k.label(), chord.label());
        if let Some(p) = previous {
            msg += &format!(" (taken from {})", p.label());
        }
        if let Some(id) = self.keymap.command_for(chord) {
            msg += &format!(". It no longer does {}", crate::keymap::command_name(id));
        }
        self.status = msg;
    }

    /// Apply saved preferences.
    pub fn apply_settings(&mut self, s: &crate::settings::Settings) {
        self.layout = s.layout;
        self.workspace = s.workspace.clone();
        self.ui_scale = s.ui_scale;
        self.high_contrast = s.high_contrast;
        self.welcome_at_startup = s.welcome_at_startup;
        self.autosaver.enabled = s.autosave_minutes > 0.0;
        if s.autosave_minutes > 0.0 {
            self.autosaver.interval = Duration::from_secs_f32(s.autosave_minutes * 60.0);
        }
        self.matcap = s.matcap;
        self.shelf = s.shelf;
        self.panels = s.panels;
        self.menu_docks = s.menu_docks;
        self.quick_bar = s.quick_bar;
        self.brush_order = s.brush_order.clone();
        self.favorite_brushes = s.favorite_brushes.clone();
        self.favorite_presets = s.favorite_presets.clone();
        self.view.ambient_occlusion = s.ambient_occlusion;
        self.view.cavity = s.cavity;
        self.view.anti_aliasing = s.anti_aliasing;
        self.updater.mode = s.updates;
        self.updater.channel = s.update_channel;
        self.updater.last_check = s.update_last_check;
        self.updater.skip = s.update_skip.clone();
        self.updater.beta_skip = s.update_beta_skip.clone();
        self.view.flat_shading = s.flat_shading;
        self.view.hard_edge_angle = s.hard_edge_angle;
        self.view.show_vertex_color = s.show_vertex_color;
        self.view.inactive_look = s.inactive_look;
        self.view.inactive_strength = s.inactive_strength;
        self.view.inactive_color = s.inactive_color;
        self.view.xray_scope = s.xray_scope;
        self.view.wireframe = s.wireframe;
        self.view.wireframe_opacity = s.wireframe_opacity;
        self.view.wireframe_color = s.wireframe_color;
        self.view.background_style = s.background_style;
        self.view.background = s.background;
        self.view.background_center = s.background_center;
        self.stroke_from_empty = s.stroke_from_empty;
        self.hold_to_curve = s.hold_to_curve;
        self.hold_to_curve_ask = s.hold_to_curve_ask;
        self.view.lighting = s.lighting;
        self.curve_move_centred = s.curve_move_centred;
        self.dyntopo = s.dyntopo;
        self.dyntopo_detail = s.dyntopo_detail;
        self.pressure_gamma = s.pressure_gamma;
        self.pressure_min = s.pressure_min;
        self.pressure_full = s.pressure_full;
        self.pressure_shape = s.pressure_shape;
        self.pressure_shape_size = s.pressure_shape_size;
        self.apply_focal_mm(s.focal_mm, false);
        self.surface_cursor = s.surface_cursor;
        self.floor_grid = s.floor_grid;
        self.hide_cursor_during_stroke = s.hide_cursor_during_stroke;
        self.agent_enabled = s.agent_mcp;
        self.split_ratio = s.split_ratio.clamp(0.15, 0.85);
        if let Some(layout) = crate::split_view::SplitLayout::parse(&s.split_view) {
            if layout.is_split() && !self.split.is_split() {
                let mut other = self.camera;
                other.orthographic = true;
                other.snap(0.0, 0.0);
                self.camera_other = other;
                self.snap_orbit_other = None;
            }
            if !layout.is_split() {
                self.active_pane = 0;
                self.split_dragging = false;
            }
            self.split = layout;
            self.apply_pane_canvas();
        }
        // The library is loaded first, so the remembered matcap can be found by name.
        self.custom_matcap =
            self.custom_matcaps.iter().position(|m| !s.custom_matcap.is_empty() && m.name == s.custom_matcap);
        self.recent_files = s.recent_files.clone();
        self.theme = s.theme;
        self.theme_mix = s.theme_mix;
        self.accent = s.accent;
        self.custom_accent = s.custom_accent;
        self.corner_style = s.corner_style;
        self.slider_size = s.slider_size;
        self.button_color = s.button_color;
        self.ui_tint_color = s.ui_tint_color;
        self.ui_tint_intensity = s.ui_tint_intensity;
        self.ui_brightness = s.ui_brightness;
        if let Some(rgb) = s.ui_tint_color {
            self.ui_tint_hue = crate::ui::rgb_to_hue(rgb);
        }
        self.brush_icon_color = s.brush_icon_color;
        self.brush_icon_custom = s.brush_icon_custom;
        self.max_triangles = s.max_triangles;
        self.extract_thickness = s.extract_thickness;
        self.extract_smooth = s.extract_smooth;
        self.remesh_engine = s.remesh_engine;
        self.boolean_blend = s.boolean_blend;
        self.remember_brushes = s.remember_brushes;
        self.undo_per_piece = s.undo_per_piece;
        self.gizmo_done_reverts = s.gizmo_done_reverts;
        self.gizmo_pivot_follows = s.gizmo_pivot_follows;
        self.orbit_around = s.orbit_around;
        self.units = s.units;
        self.print_scale_mm_per_unit = s.scene_unit_mm;
        self.subdivision_smooth = s.subdivision_smooth;
        self.subdivision_scheme = if s.subdivision_quads {
            oxy_mesh::multires::Scheme::CatmullClark
        } else {
            oxy_mesh::multires::Scheme::Loop
        };
        self.radius_on_model = s.radius_on_model;
        self.living.enabled = s.living_strokes;
        self.living.save = s.living_save;
        self.living.budget_mb = s.living_budget_mb;
        self.gltf_compression = s.gltf_compression;
        // A remembered size on the model; otherwise the first frame measures
        // one from the on-screen size.
        self.brush_radius_world = s.brush_radius_world;
        self.radius_pt_derived = -1.0;
        self.plugin_params = s.plugin_params.clone();
        self.window_geometry = s.window;
        self.show_brush_names = s.show_brush_names;
        self.narrow_shelf = s.narrow_shelf;
        self.show_parts_bin = s.recipe_box;
        self.show_inspector = s.settings_panel;
        self.inspector_width = s.inspector_width;
        self.panel_drag_scroll = s.panel_drag_scroll;
        self.capture_alpha_size = s.alpha_capture_size;
        self.pieces_box_height = s.pieces_box_height;
        self.restore_session = s.restore_session;
        self.system_title_bar = s.system_title_bar;
        self.new_tab_material = s.new_tab_material;
        self.new_tab_matcap = s.new_tab_matcap;
        self.new_tab_custom_matcap = s.new_tab_custom_matcap.clone();
        if !s.remember_brushes {
            return;
        }
        // Restore the last brush without replacing the saved tablet calibration
        // with the calibration carried by the preset.
        if let Some(b) = &s.brush {
            let (status, gamma) = (std::mem::take(&mut self.status), self.pressure_gamma);
            self.apply_preset(b);
            self.status = status;
            self.pressure_gamma = gamma;
        }
        // Fall back to stored looks when an older or partial preferences file
        // lacks the separate strength for a brush. Explicit strengths win below.
        if s.settings_per_brush {
            let current = self.brush_kind;
            for look in s.brush_looks.iter().filter(|look| look.kind != current) {
                *self.strength_mut(look.kind) = look.strength;
            }
        }
        for &(k, v) in &s.brush_strengths {
            *self.strength_mut(k) = v;
        }
        for &(k, v) in &s.brush_gravity {
            *self.gravity_mut(k) = v;
        }
        self.settings_per_brush = s.settings_per_brush;
        self.lighter_inactive = s.lighter_inactive;
        self.size_per_brush = s.size_per_brush;
        self.brush_looks =
            s.brush_looks.iter().filter(|l| l.kind != self.brush_kind).map(|l| (l.kind, l.clone())).collect();
        if let Some(brush) = &s.brush {
            self.brush_looks.insert(brush.kind, brush.clone());
        }
        self.look_kind = Some(self.brush_kind);
    }

    /// Install an `.oxyaddon` into the plugins folder and reload plugins.
    pub fn install_addon(&mut self, path: &Path) {
        let Some(dir) = crate::plugins::plugins_dir() else {
            self.status = "No plugins folder on this system".into();
            return;
        };
        self.install_addon_into(path, &dir);
    }

    pub(crate) fn install_addon_into(&mut self, path: &Path, dir: &Path) {
        if self.wasm_plugins.iter().any(|p| p.plugin.is_none()) {
            self.status = "Wait for the running plugin to finish before installing an add-on".into();
            return;
        }
        let result = std::fs::read(path)
            .map_err(|e| format!("{}: {e}", path.display()))
            .and_then(|bytes| oxy_plugin::addon::install(&bytes, dir));
        match result {
            Ok((info, _)) => {
                self.plugins = crate::plugins::discover_plugins_in(&[dir.to_path_buf()]);
                self.load_wasm_plugins_from(dir);
                let kind = match info.kind {
                    oxy_plugin::addon::AddonKind::Wasm => "in-app plugin",
                    oxy_plugin::addon::AddonKind::Python => "Python plugin",
                };
                let installed =
                    if info.version.is_empty() { info.name.clone() } else { format!("{} {}", info.name, info.version) };
                self.status = format!("Installed {installed} ({kind}); see Settings > Plugins");
                if info.kind == oxy_plugin::addon::AddonKind::Wasm
                    && let Some((slot, label)) = self
                        .wasm_plugins
                        .iter()
                        .enumerate()
                        .find(|(_, p)| p.key == info.id)
                        .and_then(|(slot, p)| Some((slot, p.workspace.clone()?)))
                {
                    if self.layout == crate::settings::UiLayout::Workspaces {
                        self.open_addon_workspace(slot);
                        self.status = format!("Installed {installed} and opened the {label} workspace");
                    } else {
                        self.status = format!("Installed {installed}; use Plugins > {} > Open workspace", info.name);
                    }
                }
            }
            Err(e) => self.status = format!("Could not install the add-on: {e}"),
        }
    }

    /// Rescan user and workspace plugin directories for Python plugins.
    pub fn reload_plugins(&mut self) {
        self.plugins = crate::plugins::discover_plugins();
        self.load_wasm_plugins();
    }

    pub fn effective_brush(&self) -> (BrushKind, bool) {
        let m = self.brush_roles();
        if m.ctrl {
            (BrushKind::Mask, m.alt)
        } else if m.shift {
            if self.brush_kind == BrushKind::Paint { (BrushKind::Paint, false) } else { (BrushKind::Smooth, false) }
        } else {
            (self.brush_kind, m.alt != self.carve)
        }
    }

    /// Snap the camera to look at the scene from the side `axis` points to
    /// (e.g. +X: view from the right). Used by the orientation gizmo.
    pub fn view_from_axis(&mut self, axis: Vec3) {
        use std::f32::consts::{FRAC_PI_2, PI};
        let candidates = [(0.0, 0.0), (FRAC_PI_2, 0.0), (PI, 0.0), (-FRAC_PI_2, 0.0), (0.0, 1.55), (0.0, -1.55)];
        let mut best = (f32::MIN, (0.0, 0.0));
        for (yaw, pitch) in candidates {
            self.camera.snap(yaw, pitch);
            // The camera looks along `forward`, so it sits on the -forward side.
            let score = (-self.camera.forward()).dot(axis.normalize_or_zero());
            if score > best.0 {
                best = (score, (yaw, pitch));
            }
        }
        self.camera.snap(best.1.0, best.1.1);
    }

    /// The point to orbit around for a press at `pixel` (Orbit around:
    /// Cursor): the visible surface under it, or, from empty space, the
    /// visible point nearest to it on screen, if one is within a quarter of
    /// the view's height. None leaves the pivot as it was.
    pub(crate) fn orbit_point_under(&self, pixel: Vec2) -> Option<Vec3> {
        let size = self.canvas_size();
        let (o, d) = self.camera.ray(self.canvas_local(pixel), size);
        if self.oxymorph_comparison().is_some() {
            return self.oxymorph_compare_hit(o, d).map(|hit| hit.point);
        }
        if let Some((_, hit)) = self.pick_piece(o, d) {
            return Some(o + d * hit.t);
        }
        // Nearest on screen: distance from the ray over depth (in
        // perspective, so near and far points count alike), within a
        // quarter of the view's height.
        let ortho = self.camera.orthographic;
        let limit = if ortho {
            self.camera.distance * (self.camera.fov_y * 0.5).tan() * 0.5
        } else {
            (self.camera.fov_y * 0.25).tan()
        };
        let mut best: Option<(f32, Vec3)> = None;
        for piece in self.scene.pieces.iter().filter(|p| p.visible) {
            let m = &piece.mesh;
            for (v, &p) in m.positions.iter().enumerate() {
                let rel = p - o;
                let along = rel.dot(d);
                if (!ortho && along <= 0.0) || m.is_vertex_hidden(v as u32) {
                    continue;
                }
                let off = (rel - d * along).length() / if ortho { 1.0 } else { along };
                if off <= limit && best.is_none_or(|(b, _)| off < b) {
                    best = Some((off, p));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// Nearest visible piece under a ray: (index, hit).
    pub(crate) fn pick_piece(&self, o: Vec3, d: Vec3) -> Option<(usize, oxy_mesh::RayHit)> {
        if let Some((pane, pair)) = self.oxymorph_comparison() {
            let index = self.scene.index_of(pane.source(pair)?)?;
            return self.scene.pieces[index].mesh.raycast(o, d).map(|hit| (index, hit));
        }
        self.scene
            .pieces
            .iter()
            .enumerate()
            .filter(|(_, p)| p.visible)
            .filter_map(|(i, p)| p.mesh.raycast(o, d).map(|h| (i, h)))
            .min_by(|a, b| a.1.t.total_cmp(&b.1.t))
    }

    pub(crate) fn drag_for_nav(&self, action: Option<NavAction>, button: PointerButton) -> Drag {
        match action {
            Some(NavAction::Orbit) => Drag::Orbit,
            Some(NavAction::Zoom) => Drag::Zoom,
            Some(NavAction::Pan) => Drag::Pan,
            // An unmatched middle button orbits and an unmatched right button pans,
            // so a half-edited keymap never leaves a button doing nothing.
            None if button == PointerButton::Middle => Drag::Orbit,
            None => Drag::Pan,
        }
    }

    pub fn pointer_down(&mut self, button: PointerButton) {
        let Some(p) = self.pointer else { return };
        if self.viewing_shot().is_some() {
            if button == PointerButton::Primary && self.shot_focus_pick {
                self.pick_shot_focus(p);
            } else if self.shot_unlocked {
                let nav_button = match button {
                    PointerButton::Primary => NavButton::Left,
                    PointerButton::Secondary => NavButton::Right,
                    PointerButton::Middle => NavButton::Middle,
                };
                let action = self
                    .keymap
                    .nav_action(nav_button, self.active_modifiers())
                    .or_else(|| (button == PointerButton::Primary).then_some(NavAction::Orbit));
                self.drag = self.drag_for_nav(action, button);
            }
            return;
        }
        if matches!(self.drag, Drag::OxyMorphPaint | Drag::FurComb(_)) {
            self.pointer_up();
        }
        let comparison = self.oxymorph_comparison().is_some();
        if comparison {
            let Some(pane) = crate::oxymorph::ComparePane::at(self.canvas_full, p) else { return };
            // Finish any old stroke before a press can select a different piece.
            if !matches!(self.drag, Drag::None) {
                self.pointer_up();
            }
            self.oxymorph_focus(pane);
        } else if self.split.is_split() {
            if button == PointerButton::Primary
                && crate::split_view::on_divider(self.split, self.canvas_full, self.split_ratio, p)
            {
                self.split_dragging = true;
                self.drag = Drag::None;
                return;
            }
            self.activate_pane_at(p);
        }
        self.reference_pick_pressed = button == PointerButton::Primary && crate::references::pick_alignment(self, p);
        if self.reference_pick_pressed {
            return;
        }
        self.sync_brush_look();
        self.orbit_picked = false;
        // The size on the model, measured where this press lands.
        self.sync_model_radius();
        // A pending recipe takes the viewport click before the brush or gizmo.
        if self.part_placement.is_some() {
            return;
        }
        if button != PointerButton::Primary {
            // A right click (without dragging) opens the quick menu.
            self.rmb_press = (button == PointerButton::Secondary).then_some(p);
            let nav_button = if button == PointerButton::Middle { NavButton::Middle } else { NavButton::Right };
            self.drag = self.drag_for_nav(self.keymap.nav_action(nav_button, self.active_modifiers()), button);
            return;
        }
        if self.oxymorph_mix_focused() {
            let action = self.keymap.nav_action(NavButton::Left, self.active_modifiers());
            self.drag = if action.is_none() && self.oxymorph_paint_start(p) {
                Drag::OxyMorphPaint
            } else {
                self.drag_for_nav(Some(action.unwrap_or(NavAction::Orbit)), button)
            };
            return;
        }
        let cloth_modifiers = self.active_modifiers();
        if self.cloth_brush
            && !cloth_modifiers.ctrl
            && !cloth_modifiers.shift
            && !cloth_modifiers.alt
            && self.keymap.nav_action(NavButton::Left, cloth_modifiers).is_none()
            && self.cloth_brush_down(p)
        {
            return;
        }
        if self.cloth.is_some() {
            self.cloth_cancel();
        }
        // A curve selection being clicked out takes every click.
        if self.select_curve_click(p) {
            return;
        }
        // An open armature takes every click in the viewport.
        if self.spheres_pointer_down(p) {
            return;
        }
        // In Poly Edit the gizmo works on the picked elements, and comes
        // before the tool's own clicks.
        if self.poly_edit.is_some() && self.gizmo.is_some() && self.poly_gizmo_down(p) {
            return;
        }
        if self.retopo_pointer_down(p) || self.poly_pointer_down(p) {
            return;
        }
        if self.gizmo.is_some() && self.poly_edit.is_none() && self.gizmo_pieces().len() > 1 && self.multi_gizmo_down(p)
        {
            return;
        }
        if self.gizmo.is_some() && self.start_gizmo_drag(p) {
            return;
        }
        // A new press means "no" to an unanswered curve question.
        self.answer_hold_offer(false);
        if self.curve.is_some() && self.curve_pointer_down(p) {
            return;
        }
        if let Some(h) = self.light_handle_at(p) {
            self.drag = Drag::LightHandle(h);
            return;
        }
        if !comparison && self.tube_pointer_down(p) {
            return;
        }
        if self.fur_comb_active() {
            let action = self.keymap.nav_action(NavButton::Left, self.active_modifiers());
            self.drag = if action.is_none()
                && let Some(stroke) = self.start_fur_comb(p)
            {
                Drag::FurComb(Box::new(stroke))
            } else {
                self.drag_for_nav(Some(action.unwrap_or(NavAction::Orbit)), button)
            };
            return;
        }
        // Nothing to sculpt: a press orbits (or pans, if the keymap says so).
        if self.scene.pieces.is_empty() {
            if let Some(action) = self.keymap.nav_action(NavButton::Left, self.active_modifiers()) {
                self.drag = self.drag_for_nav(Some(action), PointerButton::Primary);
            } else {
                self.drag = Drag::Orbit;
            }
            return;
        }
        let (kind, invert) = self.effective_brush();
        if comparison
            && (kind.is_curve_cut()
                || (kind == BrushKind::PaintGroups && self.group_paint_shape.is_some())
                || matches!(kind, BrushKind::InsertPrimitive | BrushKind::Tube | BrushKind::CurveMove))
        {
            self.status = "Turn off OxyMorph comparison to use this tool".into();
            self.drag = self.drag_for_nav(
                Some(self.keymap.nav_action(NavButton::Left, self.active_modifiers()).unwrap_or(NavAction::Orbit)),
                button,
            );
            return;
        }
        if kind.is_curve_cut() {
            if self.job_blocks_active() {
                let label = self.job.as_ref().map_or(String::new(), |j| j.label.clone());
                self.status = format!("Wait for \"{label}\" to finish before editing this piece");
                self.drag = Drag::Orbit;
                return;
            }
            if self.scene.active().visible {
                if let Some(action) = self.keymap.nav_action(NavButton::Left, self.active_modifiers()) {
                    self.drag = self.drag_for_nav(Some(action), PointerButton::Primary);
                } else {
                    self.start_cut_gesture(kind, p);
                }
                return;
            }
        }
        let (o, d) = self.camera.ray(self.canvas_local(p), self.canvas_size());
        // Roles, not raw keys: Ctrl masks only while that key is still the mask key.
        let m = self.brush_roles();

        let active = self.scene.active_index();
        let active_visible = comparison || self.scene.active().visible;
        let active_hit = active_visible.then(|| self.scene.active().mesh.raycast(o, d)).flatten();

        // When Gizmo is active, Ctrl+click on the active mesh snaps the gizmo pivot
        // to the hit point and aligns its primary axis to the surface normal.
        // Dragging beyond the threshold falls through to mask painting.
        if self.gizmo.is_some()
            && (m.ctrl || self.modifiers.ctrl)
            && let Some(hit) = active_hit
        {
            self.drag = Drag::GizmoSnapOrMask { start: p, hit, ray_dir: d };
            return;
        }

        // When Gizmo is active, Alt+click on the active mesh snaps the gizmo pivot.
        // Dragging beyond the threshold falls through to carve brush stroke.
        if self.gizmo.is_some()
            && (m.alt || self.modifiers.alt)
            && let Some(hit) = active_hit
        {
            self.drag = Drag::GizmoSnapOrCarve { start: p, hit, ray_dir: d };
            return;
        }

        // A curve selection starts with a click (see `select_curve_click`).
        if m.ctrl && self.selection_shape == SelectShape::Curve {
            if comparison {
                self.status = "Choose a different selection shape or turn off OxyMorph comparison".into();
                return;
            }
            let action = match (m.shift, m.alt) {
                (true, false) => SelectAction::ShowOnly,
                (true, true) => SelectAction::Hide,
                (false, false) => SelectAction::Mask,
                (false, true) => SelectAction::Unmask,
            };
            self.start_select_curve(CurveSelectionTarget::Selection(action), p);
            return;
        }
        // These shapes can start on the surface. Rectangle retains the
        // freehand mask brush on the model and draws a box from empty space.
        if m.ctrl
            && !m.shift
            && matches!(self.selection_shape, SelectShape::Lasso | SelectShape::Circle | SelectShape::Ellipse)
            && self.keymap.mask_empty != keymap::MaskEmpty::Clear
        {
            let action = if m.alt { SelectAction::Unmask } else { SelectAction::Mask };
            self.drag = Drag::Select {
                action,
                points: vec![p],
                shape: self.selection_shape,
                click_group: None,
                pan_from: None,
            };
            return;
        }
        // Mask+Smooth drag: box/lasso visibility (Invert hides the selection).
        // A click without dragging isolates the group under the cursor, or
        // shows everything on empty space.
        if m.ctrl && m.shift {
            let click_group = self
                .pick_piece(o, d)
                .filter(|(i, _)| *i == active)
                .map(|(_, hit)| self.scene.active().mesh.groups()[hit.triangle as usize]);
            let action = if m.alt { SelectAction::Hide } else { SelectAction::ShowOnly };
            self.drag =
                Drag::Select { action, points: vec![p], shape: self.selection_shape, click_group, pan_from: None };
            return;
        }
        // Mask key on the model, with something masked: a click blurs the
        // mask (invert key too: sharpens it), a drag paints it. With nothing
        // masked a click still paints a dab, as it always did.
        if m.ctrl
            && let Some(hit) = active_hit
            && !self.job_blocks_active()
            && self.scene.active().mesh.mask.iter().any(|&v| v > 0.0)
        {
            self.drag = Drag::MaskBlurOrPaint { start: p, hit, ray_dir: d, sharpen: m.alt };
            return;
        }
        // Mask key on empty space. The box gesture blurs on a click; the clear
        // gesture inverts on a click and clears on a drag.
        if m.ctrl && active_hit.is_none() {
            if self.keymap.mask_empty == keymap::MaskEmpty::Clear {
                self.drag = Drag::MaskGesture { start: p };
            } else {
                let action = if m.alt { SelectAction::Unmask } else { SelectAction::Mask };
                self.drag = Drag::Select {
                    action,
                    points: vec![p],
                    shape: self.selection_shape,
                    click_group: None,
                    pan_from: None,
                };
            }
            return;
        }

        // An invert-key click selects the foreground piece on this ray, even
        // when the ray also hits the active piece farther back.
        if m.alt
            && let Some((i, hit)) = self.pick_piece(o, d)
            && i != active
            && active_hit.is_none_or(|active_hit| hit.t < active_hit.t)
        {
            self.scene.set_active(i);
            self.status = format!("Active piece: {}", self.scene.active().name);
            return;
        }

        let group_shape = self.group_paint_shape.filter(|_| kind == BrushKind::PaintGroups);
        let draw_group_shape = group_shape.filter(|_| {
            active_visible
                && (active_hit.is_some()
                    || (!invert && self.keymap.nav_action(NavButton::Left, self.active_modifiers()).is_none()))
        });
        if (active_hit.is_some() || draw_group_shape.is_some()) && self.job_blocks_active() {
            let label = self.job.as_ref().map_or(String::new(), |j| j.label.clone());
            self.status = format!("Wait for \"{label}\" to finish before editing this piece");
            self.drag = Drag::Orbit;
            return;
        }
        if let Some(shape) = draw_group_shape {
            let group =
                active_hit.filter(|_| invert).map(|hit| self.scene.active().mesh.groups()[hit.triangle as usize]);
            self.start_group_selection(p, shape, group);
            return;
        }
        if let Some(hit) = active_hit {
            self.start_stroke_at(p, hit, d);
        } else if let Some(action) = self.keymap.nav_action(NavButton::Left, self.active_modifiers()) {
            self.drag = self.drag_for_nav(Some(action), PointerButton::Primary);
        } else if self.keymap.mask_empty == keymap::MaskEmpty::Box && m.alt {
            self.drag = Drag::Pan;
        } else if self.stroke_from_empty && group_shape.is_none() && active_visible && !self.job_blocks_active() {
            // The stroke starts once the pointer reaches the model.
            self.drag = Drag::PendingStroke;
        } else {
            self.drag = Drag::Orbit;
        }
    }

    /// Start a stroke (or a line/stamp) at `hit`, under window pixel `p`
    /// along ray direction `d`.
    fn start_stroke_at(&mut self, p: Vec2, hit: oxy_mesh::RayHit, d: Vec3) {
        // A linked copy takes its shape from its original (#327).
        if let Some(original) = self.active_link_source() {
            self.status = format!("This is a linked copy of {original}: sculpt {original}, or Unlink this copy first");
            self.drag = Drag::Orbit;
            return;
        }
        let (kind, invert) = self.effective_brush();
        if kind.is_curve_cut() {
            self.start_cut_gesture(kind, p);
            return;
        }
        // Shift with Paint Groups smooths group borders (Shift otherwise
        // makes any brush Smooth, which doesn't touch groups) (#303).
        if self.brush_kind == BrushKind::PaintGroups && kind == BrushKind::Smooth {
            self.start_group_relax(hit, d);
            return;
        }
        if kind == BrushKind::PaintGroups {
            self.start_group_paint(hit, d, invert);
            return;
        }
        if kind == BrushKind::InsertPrimitive {
            let normal = facing(hit.normal, d);
            self.drag = Drag::InsertPrimitive {
                start_pixel: p,
                anchor: hit.point,
                normal,
                scale: 0.0,
                shape: self.insert_shape,
            };
            return;
        }
        let mode = if kind == BrushKind::CurveMove {
            StrokeMode::Curve
        } else if kind.is_grab_like()
            || kind == BrushKind::SnakeHook
            || kind == BrushKind::Smooth
            || (kind == BrushKind::Paint && self.brush_roles().shift)
            || self.brush_roles().ctrl
        {
            // Moving brushes, and the Shift/Ctrl stand-ins, always work freehand.
            StrokeMode::Freehand
        } else {
            self.stroke_mode
        };
        let comparison = self.oxymorph_comparison().is_some();
        if mode == StrokeMode::Curve {
            if comparison {
                self.status = "Choose Freehand, Line or Stamp to sculpt in OxyMorph comparison".into();
                self.drag = Drag::Orbit;
            } else {
                self.drag = Drag::CurveDraw { kind, invert, points: vec![p] };
            }
            return;
        }
        if mode != StrokeMode::Freehand {
            // The same read-only target geometry serves every preview and the final stamp.
            let scene_targets =
                (mode == StrokeMode::Stamp && kind == BrushKind::SceneProject).then(|| self.scene_project_targets());
            let scene_stamp = scene_targets.as_ref().and_then(|targets| {
                let piece = self.scene.active();
                let dense = piece.mesh.triangle_count() >= scene_stamp::BACKGROUND_TRIANGLES
                    || self.scene.pieces.iter().any(|p| {
                        p.id != piece.id && p.visible && p.mesh.triangle_count() >= scene_stamp::BACKGROUND_TRIANGLES
                    });
                (!targets.is_empty() && dense)
                    .then(|| Box::new(SceneStamp::new(piece.id, &piece.mesh, self.history.revision())))
            });
            self.drag = Drag::Deferred { mode, kind, invert, start: p, scene_targets, scene_stamp };
            return;
        }
        let radius = self.world_radius(hit.point, self.brush_radius_pt);
        let mut stroke = self.new_stroke(kind, invert, radius, 0.0);
        let sample =
            StrokeSample { position: hit.point, normal: facing(hit.normal, d), pressure: self.stroke_pressure() };
        let dyn_topo = self.dyntopo_for(kind).then(|| {
            let piece = self.scene.active();
            Box::new(DynStroke {
                piece: piece.id,
                label: kind.label().to_string(),
                before: piece.mesh.clone(),
                changed: false,
                spheres: Vec::new(),
                last_pos: None,
                last: Instant::now(),
                cost: Duration::ZERO,
                capped: false,
            })
        });
        // Dynamic detail may rebuild the triangles under the stroke, so its
        // inputs no longer say what it did. Leave the recipe off even when
        // this particular stroke doesn't happen to rebuild the mesh: the
        // exclusion is "dynamic detail was on", not "the mesh changed".
        if dyn_topo.is_some() {
            stroke.discard_recipe();
        }
        let stroke = Box::new(stroke);
        let lazy = (self.stabilizer_pt > 0.0 && !kind.is_grab_like()).then_some(p);
        // Brushes that could be drawn as a curve may turn into one if the
        // pointer is held still. (Not with dynamic detail: the stroke can't
        // be taken back once the mesh has been rebuilt under it.)
        let curve_capable = self.stroke_mode == StrokeMode::Freehand
            && !comparison
            && !(kind.is_grab_like()
                || kind == BrushKind::SnakeHook
                || kind == BrushKind::Smooth
                || self.brush_roles().ctrl);
        // The path is kept for every such stroke: holding still turns it into a
        // curve (with the setting on), and Edit > Last stroke can reopen it.
        let hold = (curve_capable && dyn_topo.is_none()).then(|| {
            Box::new(HoldWatch {
                kind,
                invert,
                path: vec![p],
                still_at: p,
                still_since: std::time::Instant::now(),
                paint_seed: stroke.paint_seed(),
                recipe: None,
            })
        });
        self.drag =
            Drag::Stroke { stroke, grab_plane: (hit.point, self.camera.forward()), lazy, queued: None, hold, dyn_topo };
        // Detail first, then the dab, so the dab shapes the new triangles.
        self.dyntopo_step(Some(sample.position), true);
        let changed = matches!(&self.drag, Drag::Stroke { dyn_topo: Some(d), .. } if d.changed);
        let paints = kind == BrushKind::Paint || (kind.supports_also_paint() && self.brush_also_paints(kind));
        if paints {
            self.reveal_vertex_color();
        }
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        if !changed {
            doc.history.begin_with(kind.label(), piece.id, &piece.mesh, paints || piece.mesh.is_painted());
        }
        let history = &mut doc.history;
        if let Drag::Stroke { stroke, .. } = &mut self.drag {
            stroke.add_sample(&mut piece.mesh, sample, &mut |m, c| history.touch(m, c));
        }
    }

    /// Whether a stroke with `kind` refines the mesh as it goes.
    fn dyntopo_for(&mut self, kind: BrushKind) -> bool {
        if !self.dyntopo {
            return false;
        }
        let sculpts = !(kind.is_grab_like()
            || kind.is_curve_cut()
            || matches!(kind, BrushKind::Mask | BrushKind::Paint | BrushKind::InsertPrimitive | BrushKind::CurveMove));
        if !sculpts {
            return false;
        }
        if self.oxymorph_comparison().is_some() {
            self.status = "Dynamic detail is paused in OxyMorph comparison to keep the variants matched".into();
            return false;
        }
        let piece = self.scene.active();
        if piece.multires.as_ref().is_some_and(|m| m.is_bound_to(&piece.mesh)) {
            self.status = "Dynamic detail is off on pieces with subdivision levels (it would remove them): use Keep this level only in Topology".into();
            return false;
        }
        true
    }

    /// Target edge length for dynamic detail with a brush of world `radius`:
    /// detail 0 makes edges half the brush radius, 1 a twentieth.
    pub fn dyntopo_edge(&self, radius: f32) -> f32 {
        radius * 0.5 * (0.1f32).powf(self.dyntopo_detail.clamp(0.0, 1.0))
    }

    /// Refine the mesh where the brush is about to go: along the path from
    /// the last sample to `ahead`. Call before applying the dab there, so
    /// the dab shapes the new triangles. Throttled by how long refining
    /// takes, so a dense mesh still gets dabs in between; `force` refines
    /// now.
    fn dyntopo_step(&mut self, ahead: Option<Vec3>, force: bool) {
        // Most pointer-ups are not a dynamic-detail stroke. Check that
        // before asking for the active piece: an empty scene has none,
        // and Redo of an import into one still runs pointer_up.
        if !matches!(self.drag, Drag::Stroke { dyn_topo: Some(_), .. }) {
            return;
        }
        let center = self.symmetry_center();
        let transforms = self.symmetry.transforms();
        let max_triangles = self.max_triangles;
        let Drag::Stroke { stroke, dyn_topo: Some(_), .. } = &self.drag else { return };
        let edge = self.dyntopo_edge(stroke.settings().radius);
        let Drag::Stroke { stroke, dyn_topo: Some(d), .. } = &mut self.drag else { return };
        if let Some(to) = ahead {
            // A little wider than the brush, every half radius along the way.
            let r = stroke.settings().radius;
            let from = d.last_pos.unwrap_or(to);
            let steps = (from.distance(to) / (r * 0.5).max(1e-6)).ceil().clamp(1.0, 64.0) as usize;
            d.spheres.extend((0..=steps).map(|k| (from.lerp(to, k as f32 / steps as f32), r * 1.15)));
            d.last_pos = Some(to);
        }
        if d.spheres.is_empty() {
            return;
        }
        if !force && d.last.elapsed() < d.cost.mul_f32(1.5) {
            return;
        }
        let doc = &mut self.documents[self.active_document];
        let Some(piece) = doc.scene.pieces.iter_mut().find(|p| p.id == d.piece) else { return };
        let t0 = Instant::now();
        let spheres: Vec<(Vec3, f32)> = d
            .spheres
            .drain(..)
            .flat_map(|(c, r)| transforms.iter().map(move |m| (center + *m * (c - center), r)))
            .collect();
        let detail = oxy_mesh::dyntopo::Detail { edge, max_triangles: triangle_cap(max_triangles), collapse: true };
        if let Some(r) = oxy_mesh::dyntopo::refine(&piece.mesh, &spheres, detail) {
            if !d.changed {
                // From here on the stroke is one topology step (the mesh
                // before it is in `before`), not chunk snapshots.
                doc.history.cancel();
                d.changed = true;
            }
            let old = piece.mesh.vertex_count();
            stroke.remap_vertices(r.mesh.source_vertices(), old);
            piece.mesh = r.mesh;
            if r.capped && !d.capped {
                d.capped = true;
                self.status = format!("Dynamic detail stopped at the triangle limit ({max_triangles})");
            }
        }
        d.cost = t0.elapsed();
        d.last = Instant::now();
    }

    /// End a stroke: one undo step, either the usual chunk snapshots or,
    /// when dynamic detail changed the mesh, the whole mesh before it.
    fn finish_stroke_dab(&mut self, stroke: &mut Stroke) {
        let doc = &mut self.documents[self.active_document];
        if let Some(piece) = doc.scene.try_active_mut() {
            stroke.finish(&mut piece.mesh, &mut |mesh, chunk| doc.history.touch(mesh, chunk));
        }
    }

    fn finish_stroke(
        &mut self,
        kind: BrushKind,
        end: Option<Vec3>,
        dyn_topo: Option<Box<DynStroke>>,
        hold: Option<Box<HoldWatch>>,
        recipe: Option<oxy_sculpt::StrokeRecipe>,
    ) {
        let before = self.history.revision();
        // Keep a copy for Edit > Last stroke > Replay; living_record takes
        // ownership of the other.
        let for_last = hold.is_some().then(|| recipe.clone()).flatten();
        match dyn_topo {
            Some(d) if d.changed => {
                if let Some(piece) = self.scene.get_mut(d.piece) {
                    piece.preserve_fur_source(&d.before);
                }
                self.history.record_topology(d.label, d.piece, d.before, None);
            }
            _ => {
                self.history.commit();
                if self.history.revision() != before {
                    self.living_record(kind, recipe);
                }
            }
        }
        // Orbit around where the stroke ended, if it changed anything.
        if self.history.revision() != before && end.is_some() {
            self.orbit_pivot = end;
        }
        // Remember the stroke's path and recipe, so Edit > Last stroke can
        // reopen or replay it.
        self.last_stroke = hold.filter(|_| self.history.revision() != before).map(|h| LastStroke {
            piece: self.scene.active().id,
            revision: self.history.revision(),
            topology: self.scene.active().mesh.topology_version(),
            kind: h.kind,
            invert: h.invert,
            path: h.path.iter().map(|&p| self.canvas_local(p)).collect(),
            size: self.canvas_size(),
            camera: self.camera,
            paint_seed: h.paint_seed,
            recipe: for_last,
        });
    }

    /// A pen is drawing right now, so its pressure is live.
    pub fn pen_active(&self) -> bool {
        self.pen_seen && self.is_stroking()
    }

    /// Pen pressure after the pressure curve.
    pub fn pressure(&self) -> f32 {
        map_pressure_shaped(
            self.pressure,
            self.pressure_gamma,
            self.pressure_shape,
            self.pressure_min,
            self.pressure_full,
        )
    }

    /// The pen's pressure for a stroke sample: calibrated (response,
    /// lightest touch, full press) but not yet shaped. Each dab shapes it
    /// with the strength and size curves the stroke carries (#305).
    pub fn stroke_pressure(&self) -> f32 {
        map_pressure_shaped(
            self.pressure,
            self.pressure_gamma,
            LINEAR_PRESSURE_SHAPE,
            self.pressure_min,
            self.pressure_full,
        )
    }

    pub fn global_pressure_curves(&self) -> [[f32; 4]; 2] {
        [self.pressure_shape, self.pressure_shape_size]
    }

    /// The curves a stroke of this kind uses, in strength and size order.
    pub fn pressure_curves(&self, kind: BrushKind) -> [[f32; 4]; 2] {
        let [strength, size] = self.global_pressure_curves();
        if self.settings_per_brush {
            let [strength_override, size_override] = self.brush_pressure_overrides(kind);
            [strength_override.unwrap_or(strength), size_override.unwrap_or(size)]
        } else {
            [strength, size]
        }
    }

    /// World units per logical point where the brush size is measured:
    /// the surface under the pointer, else where it was last measured, else
    /// the middle of the active piece.
    fn radius_world_per_pt(&mut self) -> f32 {
        if let Some(p) = self.pointer
            && self.pointer_in_canvas()
        {
            let (o, d) = self.camera.ray(self.canvas_local(p), self.canvas_size());
            if let Some((_, hit)) = self.pick_piece(o, d) {
                self.radius_depth = Some(hit.point);
            }
        }
        let at = self
            .radius_depth
            .or_else(|| self.scene.try_active().map(|p| p.mesh.bounds().center()))
            .unwrap_or(Vec3::ZERO);
        self.world_radius(at, 1.0).max(1e-9)
    }

    /// With the brush size on the model, work out the on-screen size for
    /// the current view (call every frame). A size changed on screen (the
    /// [ and ] keys, the S slider) since the last call changes the size on
    /// the model too. Left alone during a drag and while a curve or tube is
    /// open, whose sizes were fixed when they started.
    pub fn sync_model_radius(&mut self) {
        if !self.radius_on_model
            || !matches!(self.drag, Drag::None)
            || self.curve.is_some()
            || self.tube.is_some()
            || self.spheres.is_some()
        {
            return;
        }
        let per_pt = self.radius_world_per_pt();
        // A negative `radius_pt_derived` means "not worked out yet" (a size
        // on the model was just loaded): keep that size.
        if self.brush_radius_world <= 0.0
            || (self.radius_pt_derived >= 0.0 && self.brush_radius_pt != self.radius_pt_derived)
        {
            self.brush_radius_world = self.brush_radius_pt * per_pt;
        }
        self.brush_radius_pt = (self.brush_radius_world / per_pt).clamp(0.5, 5000.0);
        self.radius_pt_derived = self.brush_radius_pt;
    }

    /// Switch the brush size between on screen and on the model, keeping
    /// the circle the size it is now.
    pub fn set_radius_on_model(&mut self, on: bool) {
        if on == self.radius_on_model {
            return;
        }
        self.radius_on_model = on;
        if on {
            self.brush_radius_world = 0.0;
            self.sync_model_radius();
            self.status = "Brush size is now on the model: zoom in and the brush grows with it".into();
        } else {
            self.brush_radius_pt = self.brush_radius_pt.clamp(2.0, 1000.0);
            self.status = "Brush size is now on screen: it stays the same size as you zoom".into();
        }
    }

    /// A range for the Size slider in world units, from the scene's size.
    pub fn world_radius_range(&self) -> std::ops::RangeInclusive<f32> {
        let bounds = self.scene.bounds();
        // With nothing visible (an empty scene) the size comes from the view,
        // or the range collapses to a sliver and the brush is stuck at it.
        let size = if bounds.is_empty() { self.camera.distance } else { bounds.extent().length() };
        let s = size.max(1e-3);
        (s * 0.0005)..=(s * 0.5)
    }

    /// Screen-space radius (logical points) to world units at `at`.
    pub(crate) fn world_radius(&self, at: Vec3, radius_pt: f32) -> f32 {
        radius_pt * self.pixels_per_point * self.camera.world_per_pixel(at, self.canvas_size().y)
    }

    /// Surface under a viewport pixel for the brush cursor.
    ///
    /// `None` when the ring should stay flat to the screen: the option is
    /// off, or the ray misses every visible piece. The normal is the
    /// distance-weighted average under the brush, then eased so it does not
    /// twitch from frame to frame.
    pub(crate) fn cursor_plane(&mut self, pixel: Vec2, radius_pt: f32) -> Option<CursorPlane> {
        if !self.surface_cursor {
            self.cursor_smooth = None;
            return None;
        }
        let (origin, dir) = self.camera.ray(self.canvas_local(pixel), self.canvas_size());
        let Some((index, hit)) = self.pick_piece(origin, dir) else {
            self.cursor_smooth = None;
            return None;
        };
        let id = self.scene.pieces[index].id;
        let radius = self.world_radius(hit.point, radius_pt.max(1.0)).max(1e-5);
        let raw = facing(self.scene.pieces[index].mesh.averaged_normal(hit.triangle, hit.point, radius, -dir), dir);
        let normal = match self.cursor_smooth {
            Some(prev) if prev.piece == id => ease_cursor_normal(prev.normal, prev.point, raw, hit.point, radius),
            _ => raw,
        };
        self.cursor_smooth = Some(CursorSmooth { piece: id, point: hit.point, normal });
        Some(CursorPlane { point: hit.point, normal, radius })
    }

    /// Drop the eased cursor normal (the option was turned off, or the
    /// pointer left the model and the next hit should start fresh).
    pub(crate) fn forget_cursor_plane(&mut self) {
        self.cursor_smooth = None;
    }

    /// View / Settings / command palette: toggle the surface-aligned cursor.
    pub fn toggle_surface_cursor(&mut self) {
        self.surface_cursor = !self.surface_cursor;
        if !self.surface_cursor {
            self.cursor_smooth = None;
        }
        self.status = if self.surface_cursor {
            "Brush cursor follows the surface".into()
        } else {
            "Brush cursor stays flat to the screen".into()
        };
    }

    fn new_stroke(&self, kind: BrushKind, invert: bool, radius: f32, extra_rotation: f32) -> Stroke {
        self.new_stroke_seeded(kind, invert, radius, extra_rotation, None, None)
    }

    fn scene_project_targets(&self) -> Arc<oxy_sculpt::SceneProjectTargets> {
        let active = self.scene.active_index();
        let meshes: Vec<_> = self
            .scene
            .pieces
            .iter()
            .enumerate()
            .filter(|(i, p)| *i != active && p.visible && p.mesh.triangle_count() > 0)
            .map(|(_, p)| p.mesh.clone())
            .collect();
        Arc::new(oxy_sculpt::SceneProjectTargets::new(meshes))
    }

    fn new_stroke_seeded(
        &self,
        kind: BrushKind,
        invert: bool,
        radius: f32,
        extra_rotation: f32,
        paint_seed: Option<u64>,
        scene_targets: Option<Arc<oxy_sculpt::SceneProjectTargets>>,
    ) -> Stroke {
        let settings = BrushSettings {
            kind,
            radius,
            strength: self.strength(kind),
            falloff: self.falloff,
            focal_shift: self.focal_shift,
            spacing: self.spacing,
            pressure_strength: self.pressure_strength,
            pressure_radius: self.pressure_radius,
            front_faces_only: self.front_faces_only,
            accumulate: self.brush_accumulates(kind),
            kelvin_grab_mode: self.kelvin_grab_mode(kind),
            smooth_paint: kind == BrushKind::Paint && self.brush_roles().shift,
            also_paint: self.brush_also_paints(kind),
            rgb_strength: self.brush_rgb_override(kind).filter(|_| self.brush_also_paints(kind)),
            auto_smooth: self.auto_smooth,
            legacy_triangle_smooth: false,
            gravity: self.gravity(kind),
            spray: self.spray,
            noise_scale: self.noise_scale,
            crease_pinch: self.crease_pinch,
            insert_shape: self.insert_shape,
            pressure_curves: self.pressure_curves(kind),
        };
        // Shift/Ctrl stand-ins (Smooth, Mask) don't use the alpha.
        let stamp =
            self.alpha.filter(|_| kind == self.brush_kind).and_then(|i| self.alphas.get(i)).map(|a| AlphaStamp {
                rotation: self.alpha_rotation_deg.to_radians() + extra_rotation,
                follow_stroke: self.alpha_follow_stroke,
                invert: self.alpha_invert,
                up: self.camera.up(),
                tile: self.alpha_tile,
                tile_repeats: self.alpha_tile_repeats,
                roll: self.alpha_roll,
                roll_distance: self.alpha_roll_distance,
                rotate_jitter: self.alpha_rotate_jitter_deg.to_radians(),
                rotate_jitter_per_dab: self.alpha_rotate_jitter_per_dab,
                ..AlphaStamp::new(a.clone())
            });
        let rotate_seed = if self.alpha_rotate_jitter_deg > 0.0 { oxy_sculpt::PaintJitter::fresh_seed() } else { 0 };
        let stroke = Stroke::new(settings, self.symmetry, invert)
            .with_symmetry_center(self.symmetry_center())
            .with_alpha(stamp)
            .with_rotate_jitter_seed(rotate_seed)
            .with_view(self.camera.forward())
            .with_grab_through(self.grab_through && (kind == BrushKind::Grab || kind == BrushKind::KelvinGrab))
            .with_paint_color(self.paint_color)
            .with_budget(self.dab_budget_ms);
        let stroke = if kind == BrushKind::SceneProject {
            stroke.with_shared_scene_targets(scene_targets.unwrap_or_else(|| self.scene_project_targets()))
        } else {
            stroke
        };
        let jitter = self.paint_jitter(kind);
        let stroke = if jitter.enabled() {
            stroke.with_paint_jitter(jitter, paint_seed.unwrap_or_else(oxy_sculpt::PaintJitter::fresh_seed))
        } else {
            stroke
        };
        // Record what was drawn for living-stroke edits (RFC 0025) and for
        // Edit > Last stroke > Replay (even when Living strokes is off).
        stroke.with_recording()
    }

    /// Where the active piece's mirror planes and radial axis cross: its own
    /// symmetry centre, or the world origin for pieces that have none (older
    /// files, pieces modelled around the origin).
    pub fn symmetry_center(&self) -> Vec3 {
        self.scene.try_active().and_then(|p| p.symmetry_center).unwrap_or(Vec3::ZERO)
    }

    /// Move the active piece's symmetry centre to the middle of its shape
    /// (`world` = false) or back to the world origin.
    pub fn recenter_symmetry(&mut self, world: bool) {
        if !self.need_piece() {
            return;
        }
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        let c = if world { Vec3::ZERO } else { piece.mesh.bounds().center() };
        piece.symmetry_center = Some(c);
        doc.symmetry_flash = Some(Instant::now());
        self.status = if world {
            "Symmetry centre: world origin".into()
        } else {
            format!("Symmetry centre: middle of {} ({:.3}, {:.3}, {:.3})", piece.name, c.x, c.y, c.z)
        };
    }

    /// How strongly to draw the mirror planes now (1 fading to 0 over a
    /// moment after a plane is turned on or the centre moves). Call once per
    /// frame.
    pub fn symmetry_flash(&mut self) -> f32 {
        const SHOW: f32 = 1.4;
        let s = self.symmetry;
        let was = self.symmetry_seen;
        if (s.x && !was.x) || (s.y && !was.y) || (s.z && !was.z) {
            self.symmetry_flash = Some(Instant::now());
        }
        self.symmetry_seen = s;
        let Some(t) = self.symmetry_flash else { return 0.0 };
        let age = t.elapsed().as_secs_f32();
        if age >= SHOW {
            self.symmetry_flash = None;
            return 0.0;
        }
        // Hold, then fade.
        (1.0 - (age - 0.5).max(0.0) / (SHOW - 0.5)).clamp(0.0, 1.0)
    }

    /// The current brush as a preset named `name`.
    pub fn capture_preset(&self, name: &str) -> oxy_sculpt::BrushPreset {
        let k = self.brush_kind;
        oxy_sculpt::BrushPreset {
            name: name.trim().to_owned(),
            kind: k,
            radius_pt: self.brush_radius_pt,
            strength: self.strength(k),
            falloff: self.falloff,
            focal_shift: self.focal_shift,
            spacing: self.spacing,
            pressure_strength: self.pressure_strength,
            pressure_radius: self.pressure_radius,
            pressure_curves: self.brush_pressure_overrides(k),
            front_faces_only: self.front_faces_only,
            accumulate: self.brush_accumulates(k),
            kelvin_grab_mode: self.kelvin_grab_mode(k),
            also_paint: self.brush_also_paints(k),
            rgb_strength: self.brush_rgb_override(k),
            paint_jitter: self.paint_jitter(k),
            auto_smooth: self.auto_smooth,
            gravity: self.gravity(k),
            spray: self.spray,
            noise_scale: self.noise_scale,
            crease_pinch: self.crease_pinch,
            stroke_mode: self.stroke_mode.key().into(),
            stabilizer_pt: self.stabilizer_pt,
            pressure_gamma: self.pressure_gamma,
            alpha: self.alpha.and_then(|i| self.alphas.get(i)).map(|a| a.name.clone()),
            alpha_rotation_deg: self.alpha_rotation_deg,
            alpha_follow_stroke: self.alpha_follow_stroke,
            alpha_invert: self.alpha_invert,
            alpha_tile: self.alpha_tile,
            alpha_tile_repeats: self.alpha_tile_repeats,
            alpha_roll: self.alpha_roll,
            alpha_roll_distance: self.alpha_roll_distance,
            alpha_rotate_jitter_deg: self.alpha_rotate_jitter_deg,
            alpha_rotate_jitter_per_dab: self.alpha_rotate_jitter_per_dab,
            insert_shape: self.insert_shape,
        }
    }

    /// Switch to a preset's brush and settings.
    pub fn apply_preset(&mut self, p: &oxy_sculpt::BrushPreset) {
        // The brush in use keeps its settings; the preset's become its brush's.
        self.sync_brush_look();
        self.put_away_look(self.brush_kind);
        self.look_kind = Some(p.kind);
        self.brush_kind = p.kind;
        self.brush_looks.insert(p.kind, p.clone());
        self.brush_radius_pt = p.radius_pt;
        *self.strength_mut(p.kind) = p.strength;
        self.falloff = p.falloff;
        self.focal_shift = p.focal_shift;
        self.spacing = p.spacing;
        self.pressure_strength = p.pressure_strength;
        self.pressure_radius = p.pressure_radius;
        self.front_faces_only = p.front_faces_only;
        self.auto_smooth = p.auto_smooth;
        *self.gravity_mut(p.kind) = p.gravity;
        self.spray = p.spray;
        self.noise_scale = p.noise_scale;
        self.crease_pinch = p.crease_pinch;
        self.insert_shape = p.insert_shape;
        self.stroke_mode = StrokeMode::from_key(&p.stroke_mode).unwrap_or_default();
        self.stabilizer_pt = p.stabilizer_pt;
        self.pressure_gamma = p.pressure_gamma;
        self.alpha_rotation_deg = p.alpha_rotation_deg;
        self.alpha_follow_stroke = p.alpha_follow_stroke;
        self.alpha_invert = p.alpha_invert;
        self.alpha_tile = p.alpha_tile;
        self.alpha_tile_repeats = p.alpha_tile_repeats;
        self.alpha_roll = p.alpha_roll;
        self.alpha_roll_distance = p.alpha_roll_distance;
        self.alpha_rotate_jitter_deg = p.alpha_rotate_jitter_deg;
        self.alpha_rotate_jitter_per_dab = p.alpha_rotate_jitter_per_dab;
        self.status = format!("Brush preset: {}", p.name);
        self.alpha = match &p.alpha {
            None => None,
            Some(name) => {
                // Prefer a project's embedded alpha when its name also exists in the library.
                let found = self
                    .alphas
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| a.name.eq_ignore_ascii_case(name))
                    .min_by_key(|(i, _)| self.library_only_alphas.contains(i))
                    .map(|(i, _)| i);
                if found.is_none() {
                    self.status = format!(
                        "Brush preset: {} (its alpha \"{name}\" isn't loaded; load that image to use it)",
                        p.name
                    );
                }
                found
            }
        };
    }

    /// Save the current brush as a user preset (replacing one of the same name).
    pub fn save_preset(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.status = "Give the preset a name first".into();
            return;
        }
        let preset = self.capture_preset(name);
        self.add_preset(preset);
    }

    /// Add a preset (from a code or file) to the library.
    pub fn add_preset(&mut self, preset: oxy_sculpt::BrushPreset) {
        if let Some(dir) = &self.preset_dir
            && let Err(e) = crate::presets::save(dir, &preset)
        {
            self.status = format!("Could not save the preset: {e}");
            return;
        }
        self.status = format!("Saved brush preset \"{}\"", preset.name);
        self.presets.retain(|p| p.name != preset.name);
        self.presets.push(preset);
        self.presets.sort_by_key(|p| p.name.to_lowercase());
    }

    pub fn delete_preset(&mut self, name: &str) {
        if let Some(dir) = &self.preset_dir
            && let Err(e) = crate::presets::delete(dir, name)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            self.status = format!("Could not delete the preset: {e}");
            return;
        }
        self.presets.retain(|p| p.name != name);
        self.favorite_presets.retain(|n| n != name);
        self.status = format!("Deleted brush preset \"{name}\"");
    }

    /// Rename a user preset (file + library entry + favorite list).
    pub fn rename_preset(&mut self, old: &str, new: &str) {
        let new = new.trim();
        if new.is_empty() {
            self.status = "Give the preset a name first".into();
            return;
        }
        if old == new {
            return;
        }
        if self.presets.iter().any(|p| p.name == new) {
            self.status = format!("A preset named \"{new}\" already exists");
            return;
        }
        let Some(i) = self.presets.iter().position(|p| p.name == old) else {
            self.status = format!("No preset named \"{old}\"");
            return;
        };
        if let Some(dir) = &self.preset_dir
            && let Err(e) = crate::presets::rename(dir, old, new)
        {
            self.status = format!("Could not rename the preset: {e}");
            return;
        }
        self.presets[i].name = new.to_string();
        for n in &mut self.favorite_presets {
            if n == old {
                *n = new.to_string();
            }
        }
        self.presets.sort_by_key(|p| p.name.to_lowercase());
        self.status = format!("Renamed brush preset to \"{new}\"");
    }

    /// Duplicate a user preset under a new name.
    pub fn duplicate_preset(&mut self, name: &str, new_name: &str) {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            self.status = "Give the copy a name first".into();
            return;
        }
        let Some(p) = self.presets.iter().find(|p| p.name == name).cloned() else {
            self.status = format!("No preset named \"{name}\"");
            return;
        };
        let mut copy = p;
        copy.name = new_name.to_string();
        self.add_preset(copy);
    }

    pub fn toggle_favorite_brush(&mut self, k: BrushKind) {
        if let Some(i) = self.favorite_brushes.iter().position(|b| *b == k) {
            self.favorite_brushes.remove(i);
            self.status = format!("{} removed from Favorites", k.label());
        } else {
            self.favorite_brushes.push(k);
            self.status = format!("{} added to Favorites", k.label());
        }
    }

    pub fn is_favorite_brush(&self, k: BrushKind) -> bool {
        self.favorite_brushes.contains(&k)
    }

    pub fn toggle_favorite_preset(&mut self, name: &str) {
        if let Some(i) = self.favorite_presets.iter().position(|n| n == name) {
            self.favorite_presets.remove(i);
            self.status = format!("Preset \"{name}\" removed from Favorites");
        } else {
            self.favorite_presets.push(name.to_string());
            self.status = format!("Preset \"{name}\" added to Favorites");
        }
    }

    pub fn is_favorite_preset(&self, name: &str) -> bool {
        self.favorite_presets.iter().any(|n| n == name)
    }

    /// Add a preset from a pasted brush code.
    pub fn paste_preset_code(&mut self, code: &str) -> bool {
        match oxy_sculpt::BrushPreset::from_code(code) {
            Ok(p) => {
                self.apply_preset(&p);
                self.add_preset(p);
                true
            }
            Err(e) => {
                self.status = e;
                false
            }
        }
    }

    /// Make an alpha from what the viewport shows: a depth image of the
    /// visible pieces inside the largest square centred in the viewport,
    /// nearest surface white, empty space black, `capture_alpha_size` pixels
    /// square. It is added to the alpha list and selected, so a stamp of it
    /// reproduces the shape seen.
    ///
    /// A coarse pass finds the model here. The worker rasterizes the full
    /// image over copies of the meshes and refines its silhouette with
    /// subpixel rays.
    pub fn capture_alpha(&mut self) {
        if self.job.is_some() {
            self.status = "Another operation is still running".into();
            return;
        }
        let res = self.capture_alpha_size.clamp(CAPTURE_SIZES[0], CAPTURE_SIZES[CAPTURE_SIZES.len() - 1]);
        let size = self.canvas_size();
        let camera = self.camera;
        let meshes: Vec<Mesh> = self.scene.pieces.iter().filter(|p| p.visible).map(|p| p.mesh.clone()).collect();
        // A quick coarse pass over the largest centred square finds where the
        // model is; the capture then fills a square around just that.
        const COARSE: u32 = 48;
        let side = size.x.min(size.y);
        let corner = (size - Vec2::splat(side)) * 0.5;
        let coarse = capture_depth(&meshes, &camera, size, corner, side, COARSE);
        let cell = side / COARSE as f32;
        let (mut lo, mut hi) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for (k, z) in coarse.iter().enumerate() {
            if z.is_some() {
                let c = corner + Vec2::new((k as u32 % COARSE) as f32, (k as u32 / COARSE) as f32) * cell;
                lo = lo.min(c);
                hi = hi.max(c + Vec2::splat(cell));
            }
        }
        if lo.x > hi.x {
            self.status = "Nothing to capture: no model in the middle of the view".into();
            return;
        }
        let tight = (hi - lo).max_element() * 1.06;
        let corner = (lo + hi) * 0.5 - Vec2::splat(tight * 0.5);
        self.captures += 1;
        let name = format!("Capture {}", self.captures);
        self.start_job(format!("Capture alpha ({res}×{res})"), Vec::new(), move || {
            let data = capture_alpha_values(&meshes, &camera, size, corner, tight, res)
                .ok_or("Nothing to capture: no model in the middle of the view")?;
            Ok(JobResult::Alpha(Alpha { name, size: res, data }))
        });
    }

    /// The selected alpha as a 16-bit grayscale PNG, for editing in a 2D
    /// app (white is raised, as OxyBrush reads it back). Written atomically.
    pub fn export_alpha(&mut self, path: &Path) {
        let Some(alpha) = self.alpha.and_then(|i| self.alphas.get(i)).cloned() else {
            self.status = "Select an alpha to export first".into();
            return;
        };
        let path = if path.extension().is_none() { path.with_extension("png") } else { path.to_path_buf() };
        self.status = match crate::support::write_alpha_png(&alpha, &path) {
            Ok(()) => format!("Exported {} ({}×{}) to {}", alpha.name, alpha.size, alpha.size, path.display()),
            Err(e) => format!("Could not export the alpha: {e}"),
        };
    }

    pub fn open_alpha_library(&mut self, dir: PathBuf) {
        for alpha in crate::alpha_library::load_all(&dir) {
            let alpha = Arc::new(alpha);
            for doc in &mut self.documents {
                doc.add_library_alpha(alpha.clone());
            }
            self.alpha_library.push(alpha);
        }
        self.alpha_dir = Some(dir);
    }

    pub fn finish_alpha_import(&mut self, doc_id: u64, imported: crate::alpha_library::Imported) {
        let crate::alpha_library::Imported { alpha, library_error } = imported;
        let name = alpha.name.clone();
        let alpha = Arc::new(alpha);
        let target = self.documents.iter().position(|doc| doc.id == doc_id);
        if library_error.is_none() {
            self.alpha_library.push(alpha.clone());
            for (idx, doc) in self.documents.iter_mut().enumerate() {
                if Some(idx) == target {
                    doc.add_project_alpha(alpha.clone());
                } else {
                    doc.add_library_alpha(alpha.clone());
                }
            }
            self.status = format!("Added {name} to the alpha library");
        } else if let Some(err) = library_error {
            self.status = if let Some(idx) = target {
                self.documents[idx].add_project_alpha(alpha);
                format!("Loaded {name} for this project. Could not save it to the alpha library: {err}")
            } else {
                format!("Could not save {name} to the alpha library: {err}")
            };
        }
    }

    /// Add the alphas a project was saved with, skipping any already in the
    /// list (same name and pixels), so opening a project again doesn't
    /// duplicate them. Later captures are numbered after its captures.
    pub(crate) fn adopt_alphas(&mut self, saved: Vec<oxy_doc::AlphaData>) {
        for a in saved {
            let n = (a.size as usize).pow(2);
            if a.size == 0 || a.data.len() != n {
                continue;
            }
            let same = |b: &Alpha| {
                b.name == a.name
                    && b.size == a.size
                    && b.data.iter().zip(&a.data).all(|(&live, &saved)| Alpha::quantize_u16(live) == saved)
            };
            if let Some(k) = a.name.strip_prefix("Capture ").and_then(|k| k.parse::<u32>().ok()) {
                self.captures = self.captures.max(k);
            }
            if let Some(index) = self.alphas.iter().position(|b| same(b)) {
                self.library_only_alphas.remove(&index);
            } else {
                let data = a.data.into_iter().map(|v| v as f32 / 65535.0).collect();
                self.alphas.push(Arc::new(Alpha { name: a.name, size: a.size, data }));
            }
        }
    }

    /// Orbit the view by a pointer movement of `delta` physical pixels, as
    /// dragging empty space does: the snap key (Shift, unless the keymap
    /// says otherwise) steps it by 45°. Also used by dragging the axis gizmo.
    pub fn orbit_by(&mut self, delta: Vec2) {
        if self.viewing_shot().is_some() {
            return;
        }
        let pivot = self.orbit_pivot.filter(|_| self.orbit_around != crate::settings::OrbitAround::Centre);
        let turn = |camera: &mut Camera, snap: &mut Option<(f32, f32)>, snapping: bool| {
            if snapping {
                let free = snap.get_or_insert((camera.yaw, camera.pitch));
                camera.orbit_snapped(free, delta, std::f32::consts::FRAC_PI_4);
            } else {
                *snap = None;
                camera.orbit(delta);
            }
        };
        let snapping = self.snap_modifier_held();
        let doc = &mut self.documents[self.active_document];
        let snap = &mut doc.snap_orbit;
        match pivot {
            // Around the pivot, which stays put on screen.
            Some(p) => doc.camera.orbit_about(p, |c| turn(c, snap, snapping)),
            None => turn(&mut doc.camera, snap, snapping),
        }
    }

    /// Returns true if anything changed that needs a redraw.
    pub fn pointer_moved(&mut self, pos: Vec2) -> bool {
        let prev = self.pointer.replace(pos);
        if self.viewing_shot().is_some() {
            let delta = pos - prev.unwrap_or(pos);
            return self.move_shot_camera(delta);
        }
        if self.split_dragging {
            self.split_ratio = crate::split_view::drag_ratio(self.split, self.canvas_full, pos);
            self.apply_pane_canvas();
            return true;
        }
        if let Some(placement) = &self.part_placement
            && !placement.choice_open
            && placement.moving.is_none()
        {
            // Viewport-local, like every other pick (a raw window position
            // put the drop off by the width of the panels).
            if let Some(hit) = self.surface_hit_at(pos) {
                let pid = self.scene.active().id;
                self.update_part_placement(hit.point, hit.normal, pid);
                return true;
            }
        }
        if self.spheres_pointer_moved(pos)
            || self.tube_pointer_moved(pos)
            || self.retopo_pointer_moved(pos)
            || self.poly_pointer_moved(pos)
        {
            return true;
        }
        if let Drag::Stroke { hold: Some(h), .. } = &mut self.drag {
            if h.path.last().is_none_or(|l| l.distance(pos) > 2.0) {
                h.path.push(pos);
            }
            if pos.distance(h.still_at) > 4.0 * self.pixels_per_point.max(0.5) {
                h.still_at = pos;
                h.still_since = std::time::Instant::now();
            }
        }
        let delta = prev.map_or(Vec2::ZERO, |p| pos - p);
        let size = self.canvas_size();
        match &mut self.drag {
            Drag::None => false,
            // Handled by `tube_pointer_moved` / `retopo_pointer_moved` above.
            Drag::TubeDraw { .. }
            | Drag::TubePoint { .. }
            | Drag::TubeRadius { .. }
            | Drag::SphereAdd { .. }
            | Drag::SphereMove { .. }
            | Drag::SphereRotate { .. }
            | Drag::SphereSize { .. }
            | Drag::Retopo(_)
            | Drag::PolyEdit(_)
            | Drag::PolyGroupPaint(_)
            | Drag::PolyPaintPick { .. }
            | Drag::PolyGizmo(_) => true,
            Drag::FurComb(_) => {
                self.move_fur_comb(pos);
                true
            }
            Drag::ClothPull => {
                self.cloth_brush_move(pos);
                true
            }
            Drag::OxyMorphPaint => {
                self.oxymorph_paint_move(pos);
                true
            }
            Drag::Orbit => {
                // Orbit around the cursor: the pivot is picked where the
                // press was, on the drag's first move.
                if self.orbit_around == crate::settings::OrbitAround::Cursor && !self.orbit_picked {
                    self.orbit_picked = true;
                    if let Some(at) = prev.and_then(|p| self.orbit_point_under(p)) {
                        self.orbit_pivot = Some(at);
                    }
                }
                self.orbit_by(delta);
                true
            }
            Drag::Zoom => {
                // Drag up zooms in (the same direction as the view strip),
                // unless the keymap says drag down, as in ZBrush.
                let sign = if self.keymap.zoom_drag_down_in { 1.0 } else { -1.0 };
                let ppp = self.pixels_per_point.max(0.1);
                self.zoom_camera(sign * delta.y / ppp * 0.05);
                true
            }
            Drag::MaskGesture { .. } => true,
            Drag::PendingStroke => {
                let (o, d) = self.camera.ray(self.canvas_local(pos), size);
                if let Some(hit) = self.scene.try_active().and_then(|piece| piece.mesh.raycast(o, d)) {
                    self.start_stroke_at(pos, hit, d);
                }
                true
            }
            Drag::Pan => {
                self.camera.pan(delta, size.y);
                true
            }
            Drag::GroupPaint { .. } => {
                let (o, d) = self.camera.ray(self.canvas_local(pos), size);
                if let Some(hit) = self.scene.try_active().and_then(|piece| piece.mesh.raycast(o, d)) {
                    self.group_paint_to(hit.point, d);
                }
                true
            }
            Drag::InsertPrimitive { start_pixel, anchor, normal, scale, shape } => {
                let d = pos.distance(*start_pixel);
                let world_per_pixel = self.documents[self.active_document].camera.world_per_pixel(*anchor, size.y);
                *scale = d * world_per_pixel;
                let (anchor, normal, scale, shape) = (*anchor, *normal, *scale, *shape);
                self.insert_preview = (scale > 1e-4).then(|| self.primitive_geometry(anchor, normal, scale, shape));
                true
            }
            Drag::CurveCut { current, offset, pan_origin, .. } => {
                if self.space_held {
                    let (p0, o0) = *pan_origin.get_or_insert_with(|| (prev.unwrap_or(pos), *offset));
                    *offset = o0 + (pos - p0);
                } else {
                    *pan_origin = None;
                    *current = pos - *offset;
                }
                true
            }
            Drag::ShapeCut { points, pan_from, .. } if self.space_held => {
                let from = pan_from.or(prev).unwrap_or(pos);
                points.iter_mut().for_each(|p| *p += pos - from);
                *pan_from = Some(pos);
                true
            }
            Drag::ShapeCut { points, shape, pan_from, .. } => {
                *pan_from = None;
                if *shape == SelectShape::Lasso {
                    if points.last().is_none_or(|l| l.distance(pos) > 3.0) {
                        points.push(pos);
                    }
                } else if points.len() < 2 {
                    points.push(pos);
                } else {
                    points[1] = pos;
                }
                true
            }
            Drag::Deferred { mode: StrokeMode::Stamp, .. } => {
                self.stamp_queued = true;
                true
            }
            Drag::Deferred { .. } => true,
            Drag::CurveDraw { points, .. } => {
                if points.last().is_none_or(|l| l.distance(pos) > 2.0) {
                    points.push(pos);
                }
                true
            }
            Drag::LightHandle(h) => {
                let h = *h;
                self.drag_light_handle(h, pos);
                true
            }
            Drag::CurveHandle { index } => {
                let index = *index;
                let local = self.canvas_local(pos);
                let doc = &mut self.documents[self.active_document];
                let (o, d) = doc.camera.ray(local, size);
                let forward = doc.camera.forward();
                if let Some(c) = &mut doc.curve
                    && c.kind == BrushKind::CurveMove
                    && let Some(p) = c.points.get_mut(index)
                {
                    // Curve Move points move freely, in the view plane
                    // through where they are.
                    let denom = d.dot(forward);
                    if denom.abs() > 1e-6 {
                        let t = (p.0 - o).dot(forward) / denom;
                        if t > 0.0 {
                            p.0 = o + d * t;
                        }
                    }
                } else if let Some(c) = &mut doc.curve
                    && let Some(hit) = doc.scene.active().mesh.raycast(o, d)
                    && let Some(p) = c.points.get_mut(index)
                {
                    *p = (hit.point, facing(hit.normal, d));
                }
                true
            }
            Drag::Gizmo(g) if self.coalesce_strokes => {
                g.queued_pos = Some(pos);
                true
            }
            Drag::Gizmo(_) => self.gizmo_to(pos),
            Drag::MultiGizmo(_) => {
                self.multi_gizmo_moved(pos);
                true
            }
            Drag::Select { points, pan_from, .. } if self.space_held => {
                // Space held: move the whole box or lasso with the pointer.
                let from = pan_from.or(prev).unwrap_or(pos);
                points.iter_mut().for_each(|p| *p += pos - from);
                *pan_from = Some(pos);
                true
            }
            Drag::Select { points, shape, pan_from, .. } => {
                *pan_from = None;
                if *shape == SelectShape::Lasso {
                    if points.last().is_none_or(|l| l.distance(pos) > 3.0) {
                        points.push(pos);
                    }
                } else if points.len() < 2 {
                    points.push(pos);
                } else {
                    points[1] = pos;
                }
                true
            }
            Drag::PolyAreaSelect { points, shape, .. } => {
                if *shape == SelectShape::Lasso {
                    if points.last().is_none_or(|l| l.distance(pos) > 3.0) {
                        points.push(pos);
                    }
                } else {
                    let end = if *shape == SelectShape::Ellipse && self.modifiers.shift && !points.is_empty() {
                        crate::select_shapes::constrain_ellipse_to_circle(points[0], pos)
                    } else {
                        pos
                    };
                    if points.len() < 2 {
                        points.push(end);
                    } else {
                        points[1] = end;
                    }
                }
                true
            }
            Drag::Stroke { queued, .. } if self.coalesce_strokes => {
                *queued = Some(pos);
                true
            }
            Drag::Stroke { .. } => self.stroke_to(pos),
            Drag::GizmoSnapOrMask { start, hit, ray_dir } | Drag::MaskBlurOrPaint { start, hit, ray_dir, .. } => {
                let ppp = self.pixels_per_point.max(0.1);
                if pos.distance(*start) >= 4.0 * ppp {
                    let (s, h, d) = (*start, *hit, *ray_dir);
                    self.start_stroke_at(s, h, d);
                    let pressure = self.stroke_pressure();
                    let local = self.canvas_local(pos);
                    let doc = &mut self.documents[self.active_document];
                    let (o, ray_d) = doc.camera.ray(local, size);
                    if let Some(sample_hit) = doc.scene.active().mesh.raycast(o, ray_d) {
                        let sample = StrokeSample {
                            position: sample_hit.point,
                            normal: facing(sample_hit.normal, ray_d),
                            pressure,
                        };
                        let piece = doc.scene.active_mut();
                        let history = &mut doc.history;
                        if let Drag::Stroke { stroke, .. } = &mut self.drag {
                            stroke.add_sample(&mut piece.mesh, sample, &mut |m, c| history.touch(m, c));
                        }
                    }
                }
                true
            }
            Drag::GizmoSnapOrCarve { start, hit, ray_dir } => {
                let ppp = self.pixels_per_point.max(0.1);
                if pos.distance(*start) >= 4.0 * ppp {
                    let (s, h, d) = (*start, *hit, *ray_dir);
                    self.start_stroke_at(s, h, d);
                    let pressure = self.stroke_pressure();
                    let local = self.canvas_local(pos);
                    let doc = &mut self.documents[self.active_document];
                    let (o, ray_d) = doc.camera.ray(local, size);
                    if let Some(sample_hit) = doc.scene.active().mesh.raycast(o, ray_d) {
                        let sample = StrokeSample {
                            position: sample_hit.point,
                            normal: facing(sample_hit.normal, ray_d),
                            pressure,
                        };
                        let piece = doc.scene.active_mut();
                        let history = &mut doc.history;
                        if let Drag::Stroke { stroke, .. } = &mut self.drag {
                            stroke.add_sample(&mut piece.mesh, sample, &mut |m, c| history.touch(m, c));
                        }
                    }
                }
                true
            }
        }
    }

    /// Feed a pointer position into the active stroke.
    pub fn stroke_to(&mut self, pos: Vec2) -> bool {
        let size = self.canvas_size();
        let pressure_now = self.stroke_pressure();
        let stabilizer_pt = self.stabilizer_pt;
        let ppp = self.pixels_per_point;
        let (stroke, grab_plane, lazy) = match &mut self.drag {
            Drag::Stroke { stroke, grab_plane, lazy, .. } => (stroke, grab_plane, lazy),
            _ => return false,
        };
        // Stabilizer: the brush trails the pointer on a string of fixed length.
        let pos = match lazy {
            Some(b) => {
                let r = stabilizer_pt * ppp;
                let dist = b.distance(pos);
                if dist <= r {
                    return true;
                }
                *b = pos - (pos - *b) / dist * r;
                *b
            }
            None => pos,
        };
        let local = pos - Vec2::new(self.canvas[0], self.canvas[1]);
        let doc = &mut self.documents[self.active_document];
        let (o, d) = doc.camera.ray(local, size);
        let piece = doc.scene.active_mut();
        // Grab and Snake Hook follow the cursor off the surface, on a
        // view-facing plane at the stroke's starting depth.
        let sample = if stroke.settings().kind.is_grab_like() || stroke.settings().kind == BrushKind::SnakeHook {
            let (pp, pn) = *grab_plane;
            let denom = d.dot(pn);
            if denom.abs() < 1e-6 {
                return false;
            }
            let t = (pp - o).dot(pn) / denom;
            StrokeSample { position: o + d * t, normal: -pn, pressure: pressure_now }
        } else {
            match piece.mesh.raycast(o, d) {
                Some(hit) => {
                    StrokeSample { position: hit.point, normal: facing(hit.normal, d), pressure: pressure_now }
                }
                None => return false,
            }
        };
        // Detail first, then the dab, so the dab shapes the new triangles.
        self.dyntopo_step(Some(sample.position), false);
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        let history = &mut doc.history;
        if let Drag::Stroke { stroke, .. } = &mut self.drag {
            stroke.add_sample(&mut piece.mesh, sample, &mut |m, c| history.touch(m, c));
        }
        true
    }

    /// Apply pointer position to the active gizmo drag.
    pub fn gizmo_to(&mut self, pos: Vec2) -> bool {
        let snap = (self.gizmo_snap || self.modifiers.shift).then_some(self.gizmo_snap_steps);
        let (mode, right, up, forward) = match &self.drag {
            Drag::Gizmo(g) => (
                g.mode,
                self.camera.forward().cross(self.camera.up()).normalize_or(Vec3::X),
                self.camera.up(),
                self.camera.forward(),
            ),
            _ => return false,
        };
        match &mut self.drag {
            Drag::Gizmo(g) => {
                let input = pose::DragInput {
                    mode,
                    handle: g.handle,
                    delta: pos - g.start,
                    screen_axis: g.screen_axis,
                    screen_plane: g.screen_plane,
                    axis_dirs: g.axis_dirs,
                    length: g.length,
                    right,
                    up,
                    forward,
                    world_per_px: g.world_per_px,
                    snap,
                };
                let t = pose::drag_transform(&input);
                g.current = t;
                if g.reposition_pivot {
                    let doc = &mut self.documents[self.active_document];
                    doc.custom_gizmo_pivot = Some(g.pivot + t.translate);
                    doc.kept_pivot_of = None;
                    if mode == GizmoMode::Rotate {
                        doc.custom_gizmo_rotation = Some(t.linear * g.rotation);
                    }
                    return true;
                }
                let mirror = g.mirror;
                let mesh = &mut self.documents[self.active_document].scene.active_mut().mesh;
                pose::apply_interactive(mesh, &g.original, &g.original_normals, &g.weights, g.pivot, &t, &mirror);
                for &c in &g.affected_chunks {
                    let orig = g.original_chunk_aabbs[c as usize];
                    let transformed = mirror.transform_aabb(&orig, g.pivot, &t);
                    mesh.update_chunk_bounds(c, orig.union(&transformed));
                    mesh.mark_dirty(c);
                }
            }
            _ => return false,
        }
        true
    }

    /// The gizmo drag in progress, as `(pivot, transform so far)`, so the
    /// gizmo bar can show it live. None when not dragging a handle (or only
    /// moving the pivot).
    pub(crate) fn gizmo_drag_step(&self) -> Option<(Vec3, pose::Transform)> {
        match &self.drag {
            Drag::Gizmo(g) if !g.reposition_pivot => Some((g.pivot, g.current)),
            _ => None,
        }
    }

    /// Flush any queued gizmo drag transform before drawing a frame.
    pub fn flush_gizmo(&mut self) -> bool {
        let queued = match &mut self.drag {
            Drag::Gizmo(g) => g.queued_pos.take(),
            _ => None,
        };
        queued.is_some_and(|pos| self.gizmo_to(pos))
    }

    /// Call once per frame, before drawing.
    pub fn flush_stroke(&mut self) -> bool {
        let queued = match &mut self.drag {
            Drag::Stroke { queued, .. } => queued.take(),
            _ => None,
        };
        queued.is_some_and(|pos| self.stroke_to(pos))
    }

    /// Call once per frame before drawing to process any queued pointer actions.
    pub fn flush_drag(&mut self) -> bool {
        let a = self.flush_stroke();
        let b = self.flush_gizmo();
        let c = self.flush_stamp();
        a || b || c
    }

    /// Stamp stroke mode: show the stamp for the latest pointer position,
    /// once per frame however many move events arrived.
    pub fn scene_stamp_busy(&self) -> bool {
        matches!(&self.drag, Drag::Deferred { scene_stamp: Some(stamp), .. } if stamp.busy())
    }

    fn flush_stamp(&mut self) -> bool {
        if let Drag::Deferred { scene_stamp: Some(stamp), .. } = &mut self.drag {
            let changed = stamp.poll();
            if !self.stamp_queued || stamp.busy() {
                return changed;
            }
            self.stamp_queued = false;
            let Drag::Deferred { kind, invert, start, scene_targets, .. } = &self.drag else {
                unreachable!();
            };
            let Some(end) = self.pointer else { return changed };
            let input = self.stamp_input(*kind, *invert, *start, end, false, scene_targets.clone());
            let Drag::Deferred { scene_stamp: Some(stamp), .. } = &mut self.drag else {
                unreachable!();
            };
            if let Some((stroke, sample)) = input {
                stamp.submit(stroke, sample);
            } else {
                stamp.clear_preview();
            }
            return true;
        }

        if !std::mem::take(&mut self.stamp_queued) {
            return false;
        }
        if let Drag::Deferred { mode: StrokeMode::Stamp, kind, invert, start, ref scene_targets, .. } = self.drag
            && let Some(pos) = self.pointer
        {
            self.apply_stamp(kind, invert, start, pos, false, scene_targets.clone());
            return true;
        }
        false
    }

    /// End a gesture before another editor command that needs its result.
    pub fn pointer_up(&mut self) {
        self.finish_pointer_gesture(false);
    }

    /// User release allows a costly operation to finish on a worker.
    pub fn pointer_released(&mut self) {
        self.finish_pointer_gesture(true);
    }

    fn finish_pointer_gesture(&mut self, background: bool) {
        if self.shot_navigation_active() {
            self.drag = Drag::None;
            self.finish_shot_edit();
            return;
        }
        if matches!(self.drag, Drag::ClothPull) {
            self.cloth_brush_end(background);
            return;
        }
        if matches!(self.drag, Drag::FurComb(_)) {
            self.finish_fur_comb(false);
            return;
        }
        if matches!(self.drag, Drag::OxyMorphPaint) {
            self.drag = Drag::None;
            self.oxymorph_paint_end(false);
            return;
        }
        if std::mem::take(&mut self.split_dragging) {
            return;
        }
        if std::mem::take(&mut self.reference_pick_pressed) {
            return;
        }
        if self.select_curve_release() {
            return;
        }
        if matches!(self.drag, Drag::Deferred { scene_stamp: Some(_), .. }) {
            self.stamp_queued = false;
        } else {
            self.flush_drag();
        }
        self.commit_instancer_edit();
        if self.part_placement.as_ref().is_some_and(|p| p.moving.is_some()) {
            // Move on surface: a click on the model moves the recipe there.
            if let Some(pos) = self.pointer
                && let Some(hit) = self.surface_hit_at(pos)
                && let Some(p) = &mut self.part_placement
            {
                p.anchor = hit.point;
                p.normal = hit.normal;
                let _ = self.commit_part_placement(crate::parts::PlaceChoice::One);
            }
            return;
        }
        if let Some(placement) = &self.part_placement {
            if !placement.choice_open
                && self.pointer_in_canvas()
                && let Some(hit) = self.pointer.and_then(|p| self.surface_hit_at(p))
            {
                let piece_id = self.scene.active().id;
                self.update_part_placement(hit.point, hit.normal, piece_id);
                if let Some(placement) = &mut self.part_placement {
                    placement.choice_open = true;
                }
            }
            return;
        }
        if self.spheres_pointer_up()
            || self.tube_pointer_up()
            || self.retopo_pointer_up(background)
            || self.poly_pointer_up()
        {
            return;
        }
        if let (Some(p0), Some(p)) = (self.rmb_press.take(), self.pointer)
            && p0.distance(p) < 5.0 * self.pixels_per_point
        {
            self.quick_menu = Some(QuickMenu { pos: p0, held: false });
        }
        self.snap_orbit = None;
        self.dyntopo_step(None, true);
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Stroke { mut stroke, dyn_topo, hold, .. } => {
                self.finish_stroke_dab(&mut stroke);
                let recipe = stroke.take_recipe();
                self.finish_stroke(stroke.kind(), stroke.last_position(), dyn_topo, hold, recipe)
            }
            Drag::GroupPaint { piece, before, changed, relax, .. } => {
                self.finish_group_paint(piece, before, changed, false, relax)
            }
            Drag::Gizmo(g) => {
                if g.reposition_pivot {
                    self.status = "Gizmo pivot repositioned".into();
                } else {
                    // A pivot you placed yourself moves with the geometry (and
                    // turns with it), instead of snapping back to where it was.
                    if self.custom_gizmo_pivot.is_some() {
                        self.custom_gizmo_pivot = Some(g.pivot + g.current.translate);
                        if g.mode == GizmoMode::Rotate {
                            self.custom_gizmo_rotation = Some(g.current.linear * g.rotation);
                        }
                    }
                    if g.has_soft_weights {
                        let mesh = &mut self.scene.active_mut().mesh;
                        let moved: Vec<u32> =
                            g.weights.iter().enumerate().filter_map(|(v, &w)| (w > 0.0).then_some(v as u32)).collect();
                        mesh.update_after_move(&moved);
                    }
                    let before = self.history.revision();
                    let previous_rig = if g.weights.iter().all(|&weight| weight == 1.0)
                        && g.mirror.active(g.pivot).iter().all(Option::is_none)
                    {
                        crate::rig_pose::move_rig(self.scene.active_mut(), g.pivot, &g.current)
                    } else {
                        None
                    };
                    if let Some(rig) = previous_rig {
                        self.history.commit_with_rig(rig);
                    } else {
                        self.history.commit();
                    }
                    if self.history.revision() != before {
                        self.living_record_transform(self.scene.active().id);
                        self.gizmo_session_record(g.pivot, &g.current);
                    }
                }
            }
            g @ Drag::MultiGizmo(_) => {
                self.drag = g;
                self.multi_gizmo_up();
            }
            Drag::GizmoSnapOrMask { hit, .. } => {
                self.snap_gizmo_to_surface(hit.point, hit.normal);
            }
            Drag::MaskBlurOrPaint { sharpen, .. } => {
                if sharpen {
                    self.edit_mesh_mask("Sharpen mask", Mesh::sharpen_mask);
                } else {
                    self.edit_mesh_mask("Blur mask", |m| m.blur_mask(1));
                }
            }
            Drag::GizmoSnapOrCarve { hit, .. } => {
                self.custom_gizmo_pivot = Some(hit.point);
                self.kept_pivot_of = None;
                self.gizmo_pivot = None;
                self.status = "Gizmo pivot snapped to surface point".into();
            }
            Drag::Deferred { mode, kind, invert, start, scene_targets, scene_stamp } => {
                if let Some(end) = self.pointer {
                    if let Some(mut stamp) = scene_stamp {
                        if self.scene.active().id == stamp.piece
                            && stamp.matches(&self.scene.active().mesh, self.history.revision())
                            && let Some((stroke, sample)) =
                                self.stamp_input(kind, invert, start, end, true, scene_targets)
                        {
                            if !background || self.documents.iter().any(|d| d.job.is_some()) {
                                // Commands need a finished stroke; another project can also hold the worker slot.
                                let result = scene_stamp::StampResult::evaluate(&stamp.base, stroke, sample);
                                self.status = self.install_scene_stamp(self.active_document, *stamp, result);
                            } else {
                                self.finishing_stamp = stamp.take_preview().map(|mesh| scene_stamp::FinishingPreview {
                                    doc: self.id,
                                    piece: stamp.piece,
                                    mesh,
                                });
                                self.start_job(kind.label().into(), Vec::new(), move || {
                                    Ok(stamp.finish(stroke, sample))
                                });
                            }
                        }
                    } else if mode == StrokeMode::Stamp {
                        self.apply_stamp(kind, invert, start, end, true, scene_targets);
                    } else {
                        self.finish_line(kind, invert, start, end);
                    }
                }
            }
            Drag::CurveDraw { kind, invert, points } => self.begin_curve(kind, invert, &points, None),
            Drag::CurveHandle { .. } => {
                if let Some(c) = &self.curve
                    && let Some(id) = c.living_stroke
                {
                    let samples = c.samples.clone();
                    self.living_resculpt_path(id, &samples, false);
                }
            }
            Drag::Select { action, points, shape, click_group, .. } => {
                // Alt pressed after a mask box (not held from the start,
                // which means unmask) masks everything but the box.
                let outside = action == SelectAction::Mask && self.modifiers.alt;
                self.finish_select(action, points, shape, click_group, outside)
            }
            Drag::MaskGesture { start } => {
                let moved = self.pointer.is_some_and(|p| p.distance(start) >= 4.0 * self.pixels_per_point.max(0.1));
                if moved {
                    self.clear_mask();
                } else {
                    self.invert_mask();
                }
            }
            Drag::InsertPrimitive { start_pixel, anchor, normal, scale, shape } => {
                self.insert_preview = None;
                let d = self.pointer.map_or(0.0, |p| p.distance(start_pixel));
                let min_drag = 4.0 * self.pixels_per_point.max(0.1);
                if d >= min_drag && scale > 1e-4 {
                    self.commit_inserted_primitive(anchor, normal, scale, shape);
                }
            }
            Drag::CurveCut { kind, start, current, offset, .. } => {
                let p0 = start + offset;
                let p1 = current + offset;
                if (p1 - p0).length() >= 3.0 * self.pixels_per_point.max(0.1) {
                    self.finish_curve_cut(kind, p0, p1);
                }
            }
            Drag::ShapeCut { kind, shape, points, .. } => {
                let min = 3.0 * self.pixels_per_point.max(0.1);
                let dragged = points.len() >= 2 && points.iter().any(|p| p.distance(points[0]) >= min);
                if dragged {
                    self.finish_shape_cut(kind, shape, points);
                }
            }
            _ => {}
        }
        // Strokes only grow chunk bounds per dab; tighten them once at the end.
        if let Some(piece) = self.scene.try_active_mut() {
            piece.mesh.tighten_bounds();
        }
    }

    /// Cancel an in-progress drag without applying it (Escape).
    pub fn cancel_drag(&mut self) {
        if self.cloth.is_some() || (self.cloth_brush && matches!(self.drag, Drag::None)) {
            self.cloth_cancel();
            self.cloth_brush = false;
            return;
        }
        if matches!(self.drag, Drag::FurComb(_)) {
            self.finish_fur_comb(true);
            return;
        }
        if self.fur_comb_active() && matches!(self.drag, Drag::None) {
            self.fur_comb = None;
            self.status = "Done combing".into();
            return;
        }
        if matches!(self.drag, Drag::OxyMorphPaint) {
            self.drag = Drag::None;
            self.oxymorph_paint_end(true);
            return;
        }
        self.insert_preview = None;
        if self.select_curve.take().is_some() {
            self.status = "Curve selection cancelled".into();
            return;
        }
        if self.deform_drag.is_some() {
            self.deform_cancel();
            return;
        }
        if self.color_filter_drag.is_some() {
            self.color_filter_cancel();
            return;
        }
        if self.surface_noise_session.as_ref().is_some_and(|s| s.previewing) {
            self.surface_noise_cancel_preview();
            return;
        }
        if matches!(self.drag, Drag::Retopo(_)) {
            self.retopo_cancel_drag();
            return;
        }
        if matches!(
            self.drag,
            Drag::PolyEdit(_) | Drag::PolyGizmo(_) | Drag::PolyAreaSelect { .. } | Drag::PolyGroupPaint(_)
        ) {
            self.poly_cancel_drag();
            return;
        }
        if matches!(self.drag, Drag::MultiGizmo(_)) {
            self.multi_gizmo_cancel();
            return;
        }
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Stroke { mut stroke, dyn_topo, hold, .. } => {
                self.finish_stroke_dab(&mut stroke);
                let recipe = stroke.take_recipe();
                self.finish_stroke(stroke.kind(), stroke.last_position(), dyn_topo, hold, recipe)
            }
            Drag::GroupPaint { piece, before, changed, relax, .. } => {
                self.finish_group_paint(piece, before, changed, true, relax)
            }
            Drag::Gizmo(g) => {
                if g.reposition_pivot {
                    self.custom_gizmo_pivot = Some(g.pivot);
                    self.custom_gizmo_rotation = Some(g.rotation);
                    self.status = "Gizmo reposition cancelled".into();
                } else {
                    let mesh = &mut self.scene.active_mut().mesh;
                    mesh.positions.copy_from_slice(&g.original);
                    mesh.normals.copy_from_slice(&g.original_normals);
                    for &c in &g.affected_chunks {
                        mesh.restore_chunk_bounds(c, g.original_chunk_aabbs[c as usize]);
                    }
                    mesh.tighten_bounds();
                    self.history.cancel();
                    self.status = "Transform cancelled".into();
                }
            }
            Drag::CurveCut { .. } | Drag::ShapeCut { .. } => self.status = "Cut cancelled".into(),
            Drag::Deferred { .. } => {
                // A stamp shown while dragging goes back.
                let doc = &mut self.documents[self.active_document];
                doc.history.revert_pending(&mut doc.scene);
                self.status = "Cancelled".into();
            }
            _ => self.status = "Cancelled".into(),
        }
    }

    /// Begin a Line, Curve, or closed-shape cutter gesture.
    fn start_cut_gesture(&mut self, kind: BrushKind, p: Vec2) {
        match self.cut_shape {
            CutterShape::Line => {
                self.drag = Drag::CurveCut { kind, start: p, current: p, offset: Vec2::ZERO, pan_origin: None };
            }
            CutterShape::Shape(SelectShape::Curve) => {
                let piece = self.scene.active().id;
                self.start_select_curve(CurveSelectionTarget::Cutter { kind, piece }, p);
            }
            CutterShape::Shape(shape) => {
                self.drag = Drag::ShapeCut { kind, shape, points: vec![p], pan_from: None };
            }
        }
    }

    /// Apply a closed cutter shape to the active piece (#492).
    fn finish_shape_cut(&mut self, kind: BrushKind, shape: SelectShape, points: Vec<Vec2>) {
        let origin = Vec2::new(self.canvas[0], self.canvas[1]);
        let local: Vec<Vec2> = points.iter().map(|p| *p - origin).collect();
        let poly = crate::select_shapes::select_outline(shape, &local);
        if poly.len() < 3 {
            self.status = "Shape too small".into();
            return;
        }
        self.finish_region_cut(kind, &poly, self.modifiers.alt, false);
    }

    /// Apply a projected screen region using the same cutter operations
    /// as the closed shapes. The complement is taken after mirroring.
    pub(crate) fn finish_region_cut(&mut self, kind: BrushKind, outline: &[Vec2], opposite: bool, curve: bool) {
        let camera = self.camera;
        let size = self.canvas_size();
        let center = self.symmetry_center();
        let transforms = self.symmetry.transforms();
        let contains = |pixel| {
            if curve { crate::select_shapes::curve_side(outline, pixel) } else { point_in_polygon(pixel, outline) }
        };
        let in_region = |p: Vec3| {
            let hit = transforms.iter().any(|t| {
                let q = center + *t * (p - center);
                camera.project(q, size).is_some_and(contains)
            });
            hit != opposite
        };

        let region = match (curve, opposite) {
            (false, false) => "inside the shape",
            (false, true) => "outside the shape",
            (true, false) => "on the selected side of the curve",
            (true, true) => "on the opposite side of the curve",
        };
        match kind {
            BrushKind::PlaneClip => {
                let eye = camera.eye();
                let forward = camera.forward();
                let up = camera.up();
                let right = forward.cross(up);
                let pixel_scale = 2.0 * (camera.fov_y * 0.5).tan() / size.y;
                let doc = &mut self.documents[self.active_document];
                let piece = doc.scene.active_mut();
                doc.history.begin(kind.label(), piece.id, &piece.mesh);
                for c in 0..piece.mesh.chunks.len() as u32 {
                    doc.history.touch(&piece.mesh, c);
                }
                let mut moved = Vec::new();
                for i in 0..piece.mesh.vertex_count() {
                    if piece.mesh.is_vertex_hidden(i as u32) {
                        continue;
                    }
                    let p = piece.mesh.positions[i];
                    let mask = piece.mesh.mask.get(i).copied().unwrap_or(0.0);
                    let w = (1.0 - mask).clamp(0.0, 1.0);
                    if w <= 1e-4 {
                        continue;
                    }
                    let mut nearest: Option<Vec3> = None;
                    for transform in &transforms {
                        let q = center + *transform * (p - center);
                        let Some(pixel) = camera.project(q, size) else { continue };
                        let (target, inside) = if curve {
                            let Some(closest) = crate::select_shapes::nearest_on_curve(outline, pixel) else {
                                continue;
                            };
                            closest
                        } else {
                            (pixel, contains(pixel))
                        };
                        // Alt selects the complement of the union of the copies.
                        if opposite && inside {
                            nearest = None;
                            break;
                        }
                        if inside == opposite {
                            continue;
                        }
                        let target =
                            if curve { target } else { crate::select_shapes::nearest_on_outline(outline, pixel) };
                        // Move sideways at this vertex's depth, then map the
                        // displacement back from the symmetry copy.
                        let delta = target - pixel;
                        let depth = if camera.orthographic { camera.distance } else { (q - eye).dot(forward) };
                        let offset = transform.transpose() * (right * delta.x - up * delta.y) * (depth * pixel_scale);
                        if nearest.is_none_or(|best| offset.length_squared() < best.length_squared()) {
                            nearest = Some(offset);
                        }
                    }
                    if let Some(offset) = nearest
                        && offset != Vec3::ZERO
                    {
                        piece.mesh.positions[i] = p + offset * w;
                        moved.push(i as u32);
                    }
                }
                if moved.is_empty() {
                    doc.history.cancel();
                    self.status = "No vertices in that shape".into();
                } else {
                    piece.mesh.update_after_move(&moved);
                    doc.history.commit();
                    self.status = format!("Clipped {} vertices {region}", moved.len());
                }
            }
            BrushKind::LineSplit => self.split_outline(outline, opposite, curve),
            BrushKind::CutAway => {
                let mesh = &self.scene.active().mesh;
                let keep = |ti: usize| {
                    if mesh.hidden().get(ti).copied().unwrap_or(false) {
                        return false;
                    }
                    let t = &mesh.triangles[ti];
                    let c = t.iter().map(|&i| mesh.positions[i as usize]).sum::<Vec3>() / 3.0;
                    // Keep faces that are NOT in the cut-away region.
                    !in_region(c)
                };
                let any_cut = (0..mesh.triangle_count()).any(|ti| !keep(ti) && !mesh.hidden()[ti]);
                if !any_cut {
                    self.status = "No faces in that shape".into();
                    return;
                }
                let mut data = mesh.extract(keep);
                if data.triangles.is_empty() {
                    self.status =
                        "That cut would remove the whole piece; nothing was trimmed (Alt flips the side)".into();
                    return;
                }
                let closed = oxy_mesh::topo::close_holes(&mut data);
                let tri_count = data.triangles.len();
                self.replace_active_mesh(kind.label(), Mesh::from_data(data));
                self.status = if closed > 0 {
                    format!(
                        "Trimmed faces {region} ({tri_count} faces, closed {closed} hole{})",
                        if closed == 1 { "" } else { "s" }
                    )
                } else {
                    format!("Trimmed faces {region} ({tri_count} faces)")
                };
            }
            _ => {}
        }
    }

    fn split_outline(&mut self, outline: &[Vec2], opposite: bool, curve: bool) {
        let mesh = self.scene.active().mesh.clone();
        let source = repair_source(&mesh);
        let outline = outline.to_vec();
        let size = self.canvas_size();
        let projection = self.camera.view_projection(size.x / size.y);
        let center = self.symmetry_center();
        let transforms = self.symmetry.transforms();
        self.start_job(BrushKind::LineSplit.label().into(), Vec::new(), move || {
            let project = |copy: usize, point: Vec3| {
                let p = center + transforms[copy] * (point - center);
                let clip = projection * p.extend(1.0);
                if clip.w <= 0.0 || !clip.is_finite() {
                    return None;
                }
                let ndc = clip.truncate() / clip.w;
                let pixel = Vec2::new((ndc.x + 1.0) * 0.5 * size.x, (1.0 - ndc.y) * 0.5 * size.y);
                pixel.is_finite().then_some((pixel, clip.w))
            };
            let selected = |p| {
                let hit = (0..transforms.len()).any(|copy| {
                    project(copy, p).is_some_and(|(pixel, _)| {
                        if curve {
                            crate::select_shapes::curve_side(&outline, pixel)
                        } else {
                            point_in_polygon(pixel, &outline)
                        }
                    })
                });
                hit != opposite
            };
            let cut = screen_cut::line_split(&mesh, &outline, curve, transforms.len(), project, selected)
                .map_err(|error| error.to_string())?;
            Ok(JobResult::OutlineSplit { cut, source })
        });
    }

    fn finish_curve_cut(&mut self, kind: BrushKind, p0: Vec2, p1: Vec2) {
        let size = self.canvas_size();
        let origin = Vec2::new(self.canvas[0], self.canvas[1]);
        let ray = |p: Vec2| self.camera.ray(p - origin, size);
        let (o0, d0) = ray(p0);
        let (o1, d1) = ray(p1);

        let bounds = self.scene.active().mesh.bounds();
        let center = if bounds.is_empty() { Vec3::ZERO } else { bounds.center() };

        let to_center = center - o0;
        let t0 = to_center.dot(d0).max(0.1);
        let plane_point = o0 + d0 * t0;

        let to_center1 = center - o1;
        let t1 = to_center1.dot(d1).max(0.1);
        let p1_3d = o1 + d1 * t1;
        let line_3d = p1_3d - plane_point;

        let mut plane_normal = d0.cross(line_3d).normalize_or_zero();
        if plane_normal == Vec3::ZERO {
            plane_normal = self.camera.forward();
        }

        // Screen vector p1 - p0 and 2D normal to the left (shaded side).
        let v2d = p1 - p0;
        let n2d = Vec2::new(v2d.y, -v2d.x).normalize_or_zero();
        let test_ray = ray(p0 + n2d * 50.0);
        let test_3d = test_ray.0 + test_ray.1 * t0;

        // Points on the cut side must have signed_dist < 0.
        if (test_3d - plane_point).dot(plane_normal) > 0.0 {
            plane_normal = -plane_normal;
        }

        // Holding Alt flips the cut direction.
        if self.modifiers.alt {
            plane_normal = -plane_normal;
        }

        let planes = symmetric_planes(
            &self.symmetry.transforms(),
            self.symmetry_center(),
            plane_point,
            plane_normal,
            bounds.extent().max_element(),
        );
        match kind {
            BrushKind::PlaneClip => {
                let doc = &mut self.documents[self.active_document];
                let piece = doc.scene.active_mut();
                doc.history.begin(kind.label(), piece.id, &piece.mesh);
                for c in 0..piece.mesh.chunks.len() as u32 {
                    doc.history.touch(&piece.mesh, c);
                }
                let mut moved = Vec::new();
                for &(p, n) in &planes {
                    moved.extend(piece.mesh.clip_plane(p, n));
                }
                moved.sort_unstable();
                moved.dedup();
                if !moved.is_empty() {
                    piece.mesh.update_after_move(&moved);
                    doc.history.commit();
                    self.status = format!("Clipped {} vertices", moved.len());
                } else {
                    doc.history.cancel();
                    self.status = "No vertices clipped".into();
                }
            }
            BrushKind::LineSplit => {
                let mut new_mesh = self.scene.active().mesh.slice_plane(planes[0].0, planes[0].1);
                for &(p, n) in &planes[1..] {
                    new_mesh = new_mesh.slice_plane(p, n);
                }
                let tri_count = new_mesh.triangle_count();
                self.replace_active_mesh(kind.label(), new_mesh);
                self.status = format!("Sliced mesh ({tri_count} faces, new polygroup)");
            }
            BrushKind::CutAway => {
                let mut new_mesh = self.scene.active().mesh.trim_plane(planes[0].0, planes[0].1);
                for &(p, n) in &planes[1..] {
                    new_mesh = new_mesh.trim_plane(p, n);
                }
                if new_mesh.triangle_count() == 0 {
                    self.status =
                        "That cut would remove the whole piece; nothing was trimmed (Alt flips the side)".into();
                    return;
                }
                let tri_count = new_mesh.triangle_count();
                self.replace_active_mesh(kind.label(), new_mesh);
                self.status = format!("Trimmed mesh ({tri_count} faces, capped watertight)");
            }
            _ => {}
        }
    }

    /// Stamp stroke mode: put the stamp for a drag from `start` to `end`,
    /// first taking back the one shown for the previous pointer position,
    /// so the stamp follows the drag live. `commit` (on release) makes it
    /// an undo step. The drag's length is the stamp's radius and its
    /// direction turns the alpha; a click (a drag under 4 px) stamps at
    /// the brush size.
    fn apply_stamp(
        &mut self,
        kind: BrushKind,
        invert: bool,
        start: Vec2,
        end: Vec2,
        commit: bool,
        scene_targets: Option<Arc<oxy_sculpt::SceneProjectTargets>>,
    ) {
        let doc = &mut self.documents[self.active_document];
        doc.history.revert_pending(&mut doc.scene);
        let Some((mut stroke, sample)) = self.stamp_input(kind, invert, start, end, commit, scene_targets) else {
            return;
        };
        let paints = kind == BrushKind::Paint || (kind.supports_also_paint() && self.brush_also_paints(kind));
        if paints {
            self.reveal_vertex_color();
        }
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        doc.history.begin_with(kind.label(), piece.id, &piece.mesh, paints || piece.mesh.is_painted());
        let history = &mut doc.history;
        stroke.stamp(&mut piece.mesh, sample, STAMP_REPEATS, &mut |m, c| history.touch(m, c));
        if commit {
            let recipe = stroke.take_recipe();
            self.commit_living_stroke(kind, recipe);
        }
    }

    fn stamp_input(
        &self,
        kind: BrushKind,
        invert: bool,
        start: Vec2,
        end: Vec2,
        commit: bool,
        scene_targets: Option<Arc<oxy_sculpt::SceneProjectTargets>>,
    ) -> Option<(Stroke, StrokeSample)> {
        let click = end.distance(start) < 4.0 * self.pixels_per_point.max(0.1);
        if click && !commit {
            return None;
        }
        let size = self.canvas_size();
        let origin = Vec2::new(self.canvas[0], self.canvas[1]);
        let (o, d) = self.camera.ray(start - origin, size);
        let hit = self.scene.active().mesh.raycast(o, d)?;
        let drag = end - start;
        let (radius_pt, angle) = if click {
            (self.brush_radius_pt, 0.0)
        } else {
            ((drag.length() / self.pixels_per_point).max(4.0), -drag.y.atan2(drag.x))
        };
        let radius = self.world_radius(hit.point, radius_pt);
        let stroke = self.new_stroke_seeded(kind, invert, radius, angle, None, scene_targets);
        let sample =
            StrokeSample { position: hit.point, normal: facing(hit.normal, d), pressure: self.stroke_pressure() };
        Some((stroke, sample))
    }

    fn finish_line(&mut self, kind: BrushKind, invert: bool, start: Vec2, end: Vec2) {
        let size = self.canvas_size();
        let origin = Vec2::new(self.canvas[0], self.canvas[1]);
        let ray = |p: Vec2| self.camera.ray(p - origin, size);
        let (o, d) = ray(start);
        let Some(hit) = self.scene.active().mesh.raycast(o, d) else { return };
        let pressure = self.stroke_pressure();
        // Line: sample the straight screen segment every 2 px.
        let mut stroke = self.new_stroke(kind, invert, self.world_radius(hit.point, self.brush_radius_pt), 0.0);
        let steps = ((end - start).length() / 2.0).ceil().max(1.0) as usize;
        let mesh = &self.scene.active().mesh;
        let samples: Vec<StrokeSample> = (0..=steps)
            .filter_map(|i| {
                let (o, d) = ray(start.lerp(end, i as f32 / steps as f32));
                mesh.raycast(o, d).map(|h| StrokeSample { position: h.point, normal: facing(h.normal, d), pressure })
            })
            .collect();
        let paints = kind == BrushKind::Paint || (kind.supports_also_paint() && self.brush_also_paints(kind));
        if paints {
            self.reveal_vertex_color();
        }
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        doc.history.begin_with(kind.label(), piece.id, &piece.mesh, paints || piece.mesh.is_painted());
        let history = &mut doc.history;
        for s in samples {
            stroke.add_sample(&mut piece.mesh, s, &mut |m, c| history.touch(m, c));
        }
        stroke.finish(&mut piece.mesh, &mut |m, c| history.touch(m, c));
        let recipe = stroke.take_recipe();
        self.commit_living_stroke(kind, recipe);
    }

    /// Commit the open history step and, when it changed the mesh, record a
    /// living stroke with `recipe` (none when the stroke can't be repeated).
    fn commit_living_stroke(&mut self, kind: BrushKind, recipe: Option<StrokeRecipe>) {
        let before = self.history.revision();
        self.history.commit();
        if self.history.revision() != before {
            self.living_record(kind, recipe);
        }
    }

    fn finish_select(
        &mut self,
        action: SelectAction,
        points: Vec<Vec2>,
        shape: SelectShape,
        click_group: Option<u32>,
        outside: bool,
    ) {
        let is_click = points.len() < 2 || points.iter().all(|p| p.distance(points[0]) < 4.0);
        if is_click {
            match (action, click_group) {
                (SelectAction::ShowOnly, Some(g)) => self.edit_faces("Isolate group", |mesh| mesh.isolate_group(g)),
                // With the invert key too (Ctrl+Shift+Alt+click), the
                // opposite: hide that group (#435).
                (SelectAction::Hide, Some(g)) => self.edit_faces("Hide group", |mesh| mesh.hide_group(g)),
                (SelectAction::ShowOnly | SelectAction::Hide, None) => self.edit_faces("Show all", Mesh::show_all),
                // A click on empty space inverts the mask (with no mask,
                // that masks everything).
                (SelectAction::Mask | SelectAction::Unmask, _) => self.invert_mask(),
                (SelectAction::PaintGroup { .. }, _) => {}
            }
            return;
        }
        let origin = Vec2::new(self.canvas[0], self.canvas[1]);
        let local: Vec<Vec2> = points.iter().map(|p| *p - origin).collect();
        let poly = crate::select_shapes::select_outline(shape, &local);
        let min = poly.iter().copied().reduce(Vec2::min).unwrap_or_default();
        let max = poly.iter().copied().reduce(Vec2::max).unwrap_or_default();
        self.select_region(
            action,
            move |s| s.cmpge(min).all() && s.cmple(max).all() && point_in_polygon(s, &poly),
            outside,
            true,
        );
    }

    /// Apply a masking or visibility selection: `inside` says whether a
    /// point on the canvas (canvas pixels) is selected. With
    /// `empty_special`, a selection holding none of the model clears the
    /// mask or inverts visibility (a box drawn on empty space); otherwise
    /// it changes nothing.
    pub(crate) fn select_region(
        &mut self,
        action: SelectAction,
        inside: impl Fn(Vec2) -> bool + Sync,
        outside: bool,
        empty_special: bool,
    ) {
        let camera = self.camera;
        let size = self.canvas_size();
        let projected = |p: Vec3| camera.project(p, size).is_some_and(&inside);
        match action {
            SelectAction::PaintGroup { piece, group } => self.paint_group_region(piece, group, inside),
            SelectAction::Mask | SelectAction::Unmask => {
                // Masking follows symmetry like a stroke: a vertex is picked
                // when it or any of its mirror or radial copies is inside.
                // The transforms form a group (each one's inverse is in the
                // list), so testing the copies is the same as testing the
                // mirrored box.
                let center = self.symmetry_center();
                let transforms = self.symmetry.transforms();
                let inside = move |p: Vec3| transforms.iter().any(|t| projected(center + *t * (p - center))) != outside;
                // A mask box drawn around none of the model clears the mask.
                let mesh = &self.scene.active().mesh;
                let any =
                    (0..mesh.vertex_count()).any(|v| !mesh.is_vertex_hidden(v as u32) && inside(mesh.positions[v]));
                if !any {
                    if action == SelectAction::Mask && empty_special {
                        self.clear_mask();
                    } else if !empty_special {
                        self.status = "Nothing of the model on that side".into();
                    }
                    return;
                }
                let value = if action == SelectAction::Mask { 1.0 } else { 0.0 };
                let label = if outside {
                    "Mask outside selection"
                } else if action == SelectAction::Mask {
                    "Mask selection"
                } else {
                    "Unmask selection"
                };
                self.edit_mesh_mask(label, |mesh| {
                    for v in 0..mesh.vertex_count() {
                        if !mesh.is_vertex_hidden(v as u32) && inside(mesh.positions[v]) {
                            mesh.mask[v] = value;
                        }
                    }
                });
            }
            SelectAction::ShowOnly | SelectAction::Hide => {
                // A box or lasso drawn around none of the visible model
                // (dragged on empty space) inverts visibility (#329).
                let mesh = &self.scene.active().mesh;
                let any =
                    mesh.triangles.iter().zip(mesh.hidden()).any(|(t, &h)| {
                        !h && projected(t.iter().map(|&i| mesh.positions[i as usize]).sum::<Vec3>() / 3.0)
                    });
                if !any {
                    if empty_special {
                        self.edit_faces("Invert visibility", Mesh::invert_visibility);
                    } else {
                        self.status = "Nothing of the model on that side".into();
                    }
                    return;
                }
                let label = if action == SelectAction::ShowOnly { "Show selection" } else { "Hide selection" };
                self.edit_faces(label, |mesh| {
                    let hidden = mesh
                        .triangles
                        .iter()
                        .zip(mesh.hidden())
                        .map(|(t, &h)| {
                            let c = t.iter().map(|&i| mesh.positions[i as usize]).sum::<Vec3>() / 3.0;
                            let sel = projected(c);
                            if action == SelectAction::ShowOnly { h || !sel } else { h || sel }
                        })
                        .collect();
                    mesh.set_hidden(hidden);
                });
            }
        }
    }

    /// Mask the face group under the pointer (keyboard shortcut).
    pub fn mask_group_under_pointer(&mut self) {
        let Some(p) = self.pointer else { return };
        let (o, d) = self.camera.ray(self.canvas_local(p), self.canvas_size());
        match self.scene.try_active().and_then(|piece| piece.mesh.raycast(o, d)) {
            Some(hit) => {
                let g = self.scene.active().mesh.groups()[hit.triangle as usize];
                self.edit_mesh_mask("Mask face group", |m| m.mask_group(g));
            }
            None => self.status = "Point at a face group on the active piece first".into(),
        }
    }

    /// Zoom the view in (positive) or out by keyboard steps, towards the
    /// middle of the viewport. Not affected by the wheel settings.
    pub fn zoom_view(&mut self, steps: f32) {
        self.zoom_camera(steps * KEY_ZOOM_STEPS);
    }

    pub fn scroll(&mut self, steps: f32) {
        if self.keymap.wheel_zoom {
            let invert = self.keymap.invert_wheel_zoom;
            self.zoom_camera(if invert { -steps } else { steps });
        }
    }

    /// Zoom the camera (positive in). Zooming in first moves the orbit
    /// target onto the surface in the middle of the view when that surface
    /// is in front of it, so the camera slows down at the model instead of
    /// passing into it (#419).
    pub fn zoom_camera(&mut self, steps: f32) {
        if self.viewing_shot().is_some() {
            if self.shot_unlocked && !self.shot_focus_pick {
                self.zoom_shot(steps, false);
            }
            return;
        }
        if steps > 0.0 {
            let mut next = self.camera;
            next.zoom(steps);
            self.anchor_view_to_surface(next.distance);
        }
        self.camera.zoom(steps);
    }

    /// Put the orbit target on the nearest visible surface at the middle
    /// of the view, when that surface is in front of the target and the
    /// camera, at distance `next_distance` from the target, would come
    /// within twice the surface's distance in front of the target: about
    /// to reach it. Further out the target stays where it is, so orbiting
    /// around the centre is unchanged. The view doesn't move.
    pub fn anchor_view_to_surface(&mut self, next_distance: f32) {
        if self.camera.orthographic {
            return;
        }
        let size = self.canvas_size();
        let (o, d) = self.camera.ray(size * 0.5, size);
        let hit = if self.oxymorph_comparison().is_some() {
            self.oxymorph_compare_hit(o, d)
        } else {
            self.pick_piece(o, d).map(|(_, hit)| hit)
        };
        if let Some(hit) = hit {
            let depth = (hit.point - self.camera.eye()).dot(self.camera.forward());
            let gap = self.camera.distance - depth;
            if gap > 0.0 && next_distance < 2.0 * gap {
                self.camera.anchor_at_depth(depth);
            }
        }
    }

    /// Undo: the whole scene's last change, or with Preferences > General >
    /// "Undo works on the active piece" on, the active piece's last change.
    pub fn undo(&mut self) {
        // An open tube isn't in the history until it's accepted: undo its
        // own edits instead (#271).
        if self.tube.is_some() {
            self.tube_undo();
            return;
        }
        // So is an open armature (RFC 0034).
        if self.spheres.is_some() {
            self.spheres_undo();
            return;
        }
        if self.oxymorph_mix_focused() {
            self.oxymorph_history_step(false);
            return;
        }
        if self.undo_per_piece && self.retopo.is_none() && self.viewing_shot().is_none() {
            self.undo_piece()
        } else {
            self.undo_scene()
        }
    }

    /// Redo, following the same choice as [`Self::undo`].
    pub fn redo(&mut self) {
        if self.tube.is_some() {
            self.tube_redo();
            return;
        }
        if self.spheres.is_some() {
            self.spheres_redo();
            return;
        }
        if self.oxymorph_mix_focused() {
            self.oxymorph_history_step(true);
            return;
        }
        if self.undo_per_piece && self.retopo.is_none() && self.viewing_shot().is_none() {
            self.redo_piece()
        } else {
            self.redo_scene()
        }
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.oxymorph_can_history(false).unwrap_or_else(|| self.retopo_draft_can_step(true) || self.history.can_undo())
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.oxymorph_can_history(true).unwrap_or_else(|| self.retopo_draft_can_step(false) || self.history.can_redo())
    }

    /// Undo the last change to the active piece only, skipping changes to
    /// other pieces (see `History::undo_piece`).
    pub fn undo_piece(&mut self) {
        if !self.need_piece() {
            return;
        }
        if !self.prepare_undo(true) {
            return;
        }
        let id = self.scene.active().id;
        self.restore_light_for_history(false, Some(id));
        let name = self.scene.active().name.clone();
        let doc = &mut self.documents[self.active_document];
        let result = doc.history.undo_piece(&mut doc.scene, id);
        if let Ok(Some(l)) = &result {
            self.living_after_undo_redo();
            self.poly_after_history(true, l);
            self.retopo_after_history();
        }
        self.status = match result {
            Ok(Some(l)) => format!("Undid {l} on {name}"),
            Ok(None) if self.history.can_undo() => format!(
                "Nothing more to undo on {name} by itself. Changes that added pieces (Join, Duplicate, Split…) are undone with Undo in whole scene."
            ),
            Ok(None) => format!("Nothing to undo on {name}"),
            Err(b) => format!(
                "Can't undo {} on {name} alone: it also changed other pieces, and later changes came after it. Use Undo in whole scene.",
                b.label
            ),
        };
    }

    /// Redo the last undone change to the active piece only.
    pub fn redo_piece(&mut self) {
        if !self.need_piece() {
            return;
        }
        if !self.prepare_undo(false) {
            return;
        }
        let id = self.scene.active().id;
        self.restore_light_for_history(true, Some(id));
        let name = self.scene.active().name.clone();
        let doc = &mut self.documents[self.active_document];
        let result = doc.history.redo_piece(&mut doc.scene, id);
        if let Ok(Some(l)) = &result {
            self.living_after_undo_redo();
            self.poly_after_history(false, l);
            self.retopo_after_history();
        }
        self.status = match result {
            Ok(Some(l)) => format!("Redid {l} on {name}"),
            Ok(None) => format!("Nothing to redo on {name}"),
            Err(b) => format!(
                "Can't redo {} on {name} alone: it also changes other pieces. Use Redo in whole scene.",
                b.label
            ),
        };
    }

    /// What every undo and redo does first: answer open questions and step
    /// through open tools. False when that handled it, or a job is running.
    fn prepare_undo(&mut self, undo: bool) -> bool {
        self.answer_hold_offer(false);
        if if undo { self.curve_undo() } else { self.curve_redo() } {
            return false;
        }
        if self.tube.as_ref().is_some_and(|t| t.replace.is_some()) {
            self.cancel_tube();
        }
        if self.spheres.as_ref().is_some_and(|e| e.replace.is_some()) {
            self.cancel_spheres();
        }
        self.pointer_up();
        if self.job.is_some() {
            self.status =
                format!("Wait for the running operation to finish before {}", if undo { "undoing" } else { "redoing" });
            return false;
        }
        if self.retopo_step_draft(undo) {
            return false;
        }
        true
    }

    /// Undo the last change in the whole scene, whichever piece it was on.
    pub fn undo_scene(&mut self) {
        self.finish_shot_edit();
        if !self.prepare_undo(true) {
            return;
        }
        self.restore_light_for_history(false, None);
        let doc = &mut self.documents[self.active_document];
        let result = doc.history.undo(&mut doc.scene);
        if let Some(l) = &result {
            self.living_after_undo_redo();
            self.poly_after_history(true, l);
            self.retopo_after_history();
        }
        self.status = match result {
            Some(l) => format!("Undid {l}"),
            None => "Nothing to undo".into(),
        };
    }

    /// Redo the last undone change in the whole scene.
    pub fn redo_scene(&mut self) {
        self.finish_shot_edit();
        if !self.prepare_undo(false) {
            return;
        }
        self.restore_light_for_history(true, None);
        let doc = &mut self.documents[self.active_document];
        let result = doc.history.redo(&mut doc.scene);
        if let Some(l) = &result {
            self.living_after_undo_redo();
            self.poly_after_history(false, l);
            self.retopo_after_history();
        }
        self.status = match result {
            Some(l) => format!("Redid {l}"),
            None => "Nothing to redo".into(),
        };
    }

    // ---- documents ----

    /// Shown when a tool needs a piece and the scene has none.
    pub(crate) const NEED_PIECE: &'static str =
        "No piece yet. Add one with Pieces > + Add, Insert Primitive or Import.";

    /// False, with [`Self::NEED_PIECE`] as the status, when the scene is empty.
    pub(crate) fn need_piece(&mut self) -> bool {
        if self.scene.pieces.is_empty() {
            self.status = Self::NEED_PIECE.into();
            false
        } else {
            true
        }
    }

    fn primitive(which: &str) -> (String, Mesh) {
        match which {
            "human_female" => ("Human (female)".into(), base_mesh(HUMAN_FEMALE)),
            "human_male" => ("Human (male)".into(), base_mesh(HUMAN_MALE)),
            "cube" => ("Cube".into(), primitives::cube(64, 1.6)),
            "plane" => ("Plane".into(), primitives::plane(200, 2.0)),
            // An even grid already: fine enough to sculpt on directly.
            "torus" => ("Torus".into(), primitives::torus(256, 96, 0.75, 0.3)),
            _ => ("Sphere".into(), primitives::icosphere(6, 1.0)),
        }
    }

    /// Ask before discarding unsaved changes; otherwise run immediately.
    pub fn request(&mut self, action: Pending) {
        let is_dirty = match &action {
            Pending::CloseTab(idx) => self.documents.get(*idx).is_some_and(|d| d.is_dirty()),
            Pending::Quit => self.documents.iter().any(|d| d.is_dirty()),
            Pending::New(_) => false,
            _ => self.is_modified(),
        };
        if is_dirty {
            self.pending = Some(action);
        } else {
            self.perform(action);
        }
    }

    /// Run a pending action, discarding unsaved changes.
    pub fn perform(&mut self, action: Pending) {
        self.pending = None;
        match action {
            Pending::Quit => self.quit_now = true,
            Pending::New(which) => {
                self.show_welcome = false;
                self.new_tab(which);
            }
            Pending::Close => {
                self.perform_close_tab(self.active_document);
            }
            Pending::CloseTab(idx) => {
                self.perform_close_tab(idx);
            }
            Pending::OpenProject(path) => {
                self.open_project_now(&path);
            }
            Pending::OpenLink(path) => self.replace_tab_with_bridge_link(&path),
            Pending::Revert => self.revert_now(),
        }
    }

    pub(crate) fn replace_document(&mut self, scene: Scene, path: Option<PathBuf>) {
        let comparison = self.oxymorph_comparison().is_some();
        self.pointer_up();
        self.job = None;
        self.oxymorph = None;
        self.scene = scene;
        if comparison {
            self.apply_pane_canvas();
        }
        self.import_findings.clear();
        self.show_import_inspection = false;
        // Pieces from older files have no symmetry centre yet: pick one
        // from their shape now, once, so it doesn't drift as they're sculpted.
        self.scene.pieces.iter_mut().for_each(ensure_symmetry_center);
        self.history.clear();
        self.saved_revision = self.history.revision();
        self.autosaved_revision = self.saved_revision;
        self.morph_unsaved = false;
        self.morph_autosave_pending = false;
        self.alphas_unsaved = false;
        self.pieces_unsaved = false;
        self.path = path;
        self.link = None;
        self.bridge = None;
        self.import_scale = None;
        let bounds = self.scene.bounds();
        if bounds.is_empty() {
            // Nothing to frame: the view goes back to the default, looking
            // at the origin, instead of staying on the previous model.
            self.camera = Camera::default();
            self.orbit_pivot = None;
        } else {
            self.camera.frame(bounds);
        }
        self.reopen_saved_curve();
        self.living_adopt_loaded();
        self.adopt_saved_levels();
    }

    /// Whether tab `index` is an untouched starter document (no path, no
    /// edits, no background jobs, and no unaccepted tool previews).
    pub fn is_empty_tab(&self, index: usize) -> bool {
        let Some(doc) = self.documents.get(index) else { return false };
        doc.path.is_none()
            && !doc.is_dirty()
            && doc.history.revision() == 0
            && doc.job.is_none()
            && doc.bridge.is_none()
            && doc.link.is_none()
            && !self.wasm_plugins.iter().any(|p| p.preview.as_ref().is_some_and(|pv| pv.doc_id == doc.id))
            && doc.tube.is_none()
            && doc.spheres.is_none()
            && doc.poly_edit.is_none()
            && doc.retopo.is_none()
            && doc.curve.is_none()
            && doc.primitive_edit.is_none()
            && doc.extract_preview.is_none()
            && doc.insert_preview.is_none()
            && doc.deform_drag.is_none()
            && doc.color_filter_drag.is_none()
            && doc.surface_noise_session.is_none()
            && doc.oxymorph.is_none()
            && doc.hold_offer.is_none()
    }

    /// Create or open a new document tab. If the active tab is an untouched
    /// starter, it is reused (used for File > New / Open).
    pub fn new_tab(&mut self, which: &str) -> usize {
        self.show_welcome = false;
        if self.is_empty_tab(self.active_document) {
            if which == "empty" {
                self.gizmo = None;
                self.poly_edit = None;
                self.retopo = None;
                self.cancel_tube();
                self.cancel_spheres();
                self.curve = None;
                self.extract_preview = None;
                self.primitive_edit = None;
                self.insert_preview = None;
                self.show_deform = false;
                self.show_color_filter = false;
                self.show_surface_noise = false;
                self.show_scale_cover = false;
                self.status = "New document (empty scene)".into();
                self.replace_document(Scene::empty(), None);
            } else {
                let (name, mesh) = Self::primitive(which);
                self.status = format!("New document ({})", name.to_lowercase());
                self.replace_document(Scene::new(Piece::new(name, mesh)), None);
            }
            return self.active_document;
        }
        self.add_tab(which)
    }

    /// The material a new tab starts with, from Preferences > General: the
    /// current tab's, the default one, or the one chosen there.
    pub fn new_tab_material(&self) -> (MatcapPreset, Option<usize>) {
        use crate::settings::NewTabMaterial;
        match self.new_tab_material {
            NewTabMaterial::Current => (self.matcap, self.custom_matcap),
            NewTabMaterial::Default => (MatcapPreset::Terracotta, None),
            NewTabMaterial::Chosen => {
                let custom = (!self.new_tab_custom_matcap.is_empty())
                    .then(|| self.custom_matcaps.iter().position(|m| m.name == self.new_tab_custom_matcap))
                    .flatten();
                (self.new_tab_matcap, custom)
            }
        }
    }

    /// Always open and activate a fresh document tab without reusing the active
    /// starter tab (used by the `+` tab button, New tab, and `Ctrl+T`).
    pub fn add_tab(&mut self, which: &str) -> usize {
        let comparison = self.oxymorph_comparison().is_some();
        self.show_welcome = false;
        self.pointer_up();
        self.release_pointer();
        let doc_id = self.next_doc_id;
        self.next_doc_id += 1;
        let (scene, status) = if which == "empty" {
            (Scene::empty(), "New document (empty scene)".into())
        } else {
            let (name, mesh) = Self::primitive(which);
            let s = format!("New document ({})", name.to_lowercase());
            (Scene::new(Piece::new(name, mesh)), s)
        };
        let bounds = scene.bounds();
        let camera = if bounds.is_empty() {
            Camera::default()
        } else {
            let mut c = Camera { yaw: 0.0, pitch: 0.15, ..Default::default() };
            c.frame(bounds);
            c
        };
        self.tab_use_clock += 1;
        let material = self.new_tab_material();
        let mut doc = Document::new(doc_id, scene, camera);
        for alpha in &self.alpha_library {
            doc.add_library_alpha(alpha.clone());
        }
        doc.last_used = self.tab_use_clock;
        (doc.matcap, doc.custom_matcap) = material;
        self.documents.push(doc);
        self.active_document = self.documents.len() - 1;
        if comparison {
            self.apply_pane_canvas();
        }
        self.status = status;
        self.active_document
    }

    /// Switch the active document to `new_index`. Commits any active stroke
    /// cleanly before switching.
    pub fn switch_tab(&mut self, new_index: usize) {
        self.finish_shot_edit();
        if new_index >= self.documents.len() || new_index == self.active_document {
            return;
        }
        let comparison = self.oxymorph_comparison().is_some();
        self.cloth_cancel();
        self.cloth_brush = false;
        self.pointer_up();
        self.release_pointer();
        self.quick_menu = None;
        self.pointer_slider = None;
        self.active_document = new_index;
        if comparison || self.oxymorph_comparison().is_some() {
            self.apply_pane_canvas();
        }
        self.tab_use_clock += 1;
        self.documents[new_index].last_used = self.tab_use_clock;
    }

    /// Request closing tab `index`. If modified, asks for confirmation first.
    pub fn request_close_tab(&mut self, index: usize) {
        if index >= self.documents.len() {
            return;
        }
        if self.documents[index].is_dirty() {
            self.switch_tab(index);
        }
        self.request(Pending::CloseTab(index));
    }

    /// Close tab `index` unconditionally. Removes its autosave file.
    /// Closing the last tab resets to a fresh Untitled document and displays
    /// the Welcome screen.
    pub fn perform_close_tab(&mut self, index: usize) {
        if index >= self.documents.len() {
            return;
        }
        // Cancel background job on this tab if any
        self.documents[index].job = None;

        let doc_id = self.documents[index].id;
        self.shot_preview.close_document(doc_id);
        for p in &mut self.wasm_plugins {
            if p.preview.as_ref().is_some_and(|pv| pv.doc_id == doc_id) {
                p.preview = None;
            }
        }
        self.autosaver.remove_file_for(doc_id);

        let closed =
            self.documents[index].path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());

        if let Some(path) = self.documents[index].path.clone() {
            self.closed_tab_history.push(path);
        }

        if self.documents.len() == 1 {
            let next_id = self.next_doc_id;
            self.next_doc_id += 1;
            let (name, mesh) = Self::primitive("sphere");
            let scene = Scene::new(Piece::new(name, mesh));
            let mut camera = Camera { yaw: 0.0, pitch: 0.15, ..Default::default() };
            camera.frame(scene.bounds());
            self.tab_use_clock += 1;
            let material = self.new_tab_material();
            let mut doc = Document::new(next_id, scene, camera);
            for alpha in &self.alpha_library {
                doc.add_library_alpha(alpha.clone());
            }
            doc.last_used = self.tab_use_clock;
            (doc.matcap, doc.custom_matcap) = material;
            self.documents[0] = doc;
            self.active_document = 0;
            self.show_welcome = true;
            self.status = match closed {
                Some(name) => format!("Closed {name}"),
                None => "Closed the project".into(),
            };
            return;
        }

        if self.active_document == index {
            self.pointer_up();
            self.release_pointer();
        }

        self.documents.remove(index);
        if self.active_document >= self.documents.len() {
            self.active_document = self.documents.len() - 1;
        } else if self.active_document > index {
            self.active_document -= 1;
        }
        self.tab_use_clock += 1;
        self.documents[self.active_document].last_used = self.tab_use_clock;
        self.status = match closed {
            Some(name) => format!("Closed {name}"),
            None => "Closed project".into(),
        };
    }

    /// Reopen saved project tabs from the previous session in order, skipping
    /// any missing files and any path that already has a pending autosave
    /// recovery (so recovery wins without opening a duplicate copy).
    pub fn restore_session(&mut self, paths: &[PathBuf], active: usize) -> usize {
        if !self.restore_session || paths.is_empty() {
            return 0;
        }
        let saved_recent = self.recent_files.clone();
        let recovered_sources: Vec<PathBuf> = self.recoverable.iter().filter_map(|r| r.source_path.clone()).collect();
        let mut opened = 0;
        let mut target_active = None;
        let mut missing = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            if recovered_sources.iter().any(|rp| same_path(rp, path)) {
                continue;
            }
            if let Some(existing) =
                self.documents.iter().position(|d| d.path.as_ref().is_some_and(|p| same_path(p, path)))
            {
                if i == active {
                    target_active = Some(existing);
                }
                continue;
            }
            if !path.is_file() {
                let name =
                    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                missing.push(name);
                continue;
            }
            if self.open_project(path) {
                opened += 1;
                if i == active {
                    target_active = Some(self.active_document);
                }
            }
        }
        self.recent_files = saved_recent;
        if let Some(idx) = target_active {
            self.switch_tab(idx);
        }
        if !missing.is_empty() {
            self.status = format!("Session restore: skipped missing file(s): {}", missing.join(", "));
        }
        opened
    }

    /// Enforce the shared undo budget across all open tabs (4 GiB default).
    /// Past the cap, compresses inactive tabs and drops the oldest entries from
    /// the least-recently-used inactive tab first.
    pub fn enforce_shared_undo_cap(&mut self) {
        let total: usize = self.documents.iter().map(|d| d.history.used_bytes()).sum();
        if total <= self.shared_undo_cap_bytes {
            return;
        }
        let active = self.active_document;
        for (i, d) in self.documents.iter_mut().enumerate() {
            if i != active {
                d.history.compress_inactive();
            }
        }
        let mut total: usize = self.documents.iter().map(|d| d.history.used_bytes()).sum();
        if total <= self.shared_undo_cap_bytes {
            return;
        }
        let mut inactive: Vec<usize> = (0..self.documents.len()).filter(|&i| i != active).collect();
        inactive.sort_by_key(|&i| self.documents[i].last_used);
        while total > self.shared_undo_cap_bytes {
            let mut evicted = false;
            for &idx in &inactive {
                let doc = &mut self.documents[idx];
                let before = doc.history.used_bytes();
                if before > 0 && doc.history.evict_oldest() {
                    let after = doc.history.used_bytes();
                    total = total.saturating_sub(before.saturating_sub(after));
                    evicted = true;
                    break;
                }
            }
            if !evicted {
                break;
            }
        }
    }

    /// Reopen the most recently closed tab that had a saved project file.
    pub fn reopen_closed_tab(&mut self) -> bool {
        while let Some(path) = self.closed_tab_history.pop() {
            if path.is_file() {
                return self.open_project(&path);
            }
        }
        self.status = "No recently closed project to reopen".into();
        false
    }

    /// Switch to the next tab, cycling to the beginning.
    pub fn next_tab(&mut self) {
        if self.documents.len() > 1 {
            let next = (self.active_document + 1) % self.documents.len();
            self.jump_to_tab(next);
        }
    }

    /// Switch to the previous tab, cycling to the end.
    pub fn prev_tab(&mut self) {
        if self.documents.len() > 1 {
            let prev = (self.active_document + self.documents.len() - 1) % self.documents.len();
            self.jump_to_tab(prev);
        }
    }

    /// Jump directly to tab index (0-indexed).
    pub fn jump_to_tab(&mut self, index: usize) {
        if let Some(document) = self.documents.get(index) {
            self.navigate_from_draft(crate::wasm_plugins::DraftNavigation::Project(document.id));
        }
    }

    /// Reorder tab from position `from` to position `to`.
    pub fn reorder_tab(&mut self, from: usize, to: usize) {
        if from >= self.documents.len() || to >= self.documents.len() || from == to {
            return;
        }
        let doc = self.documents.remove(from);
        self.documents.insert(to, doc);
        if self.active_document == from {
            self.active_document = to;
        } else if from < self.active_document && to >= self.active_document {
            self.active_document -= 1;
        } else if from > self.active_document && to <= self.active_document {
            self.active_document += 1;
        }
    }

    /// Open project from `path`. If already open in another tab, focuses it.
    /// If the active tab is an untouched starter, reuses it; otherwise opens a new tab.
    pub fn open_project(&mut self, path: &Path) -> bool {
        self.show_welcome = false;
        let canon = path.canonicalize().ok();
        let is_same_as_active =
            self.path.as_ref().is_some_and(|p| p == path || (canon.is_some() && p.canonicalize().ok() == canon));

        if is_same_as_active && self.is_modified() {
            self.request(Pending::OpenProject(path.to_path_buf()));
            return false;
        }

        if is_same_as_active {
            return true;
        }

        if let Some(existing_idx) = self.documents.iter().position(|d| {
            d.path.as_ref().is_some_and(|p| p == path || (canon.is_some() && p.canonicalize().ok() == canon))
        }) {
            let prev_was_empty = self.is_empty_tab(self.active_document);
            let prev_idx = self.active_document;
            self.switch_tab(existing_idx);
            if prev_was_empty && prev_idx != existing_idx && self.documents.len() > 1 {
                self.perform_close_tab(prev_idx);
            }
            self.status = format!("Switched to {}", path.file_name().and_then(|n| n.to_str()).unwrap_or("project"));
            return true;
        }

        if self.is_empty_tab(self.active_document) {
            self.open_project_now(path)
        } else {
            let new_idx = self.new_tab("empty");
            let ok = self.open_project_now(path);
            if !ok {
                self.perform_close_tab(new_idx);
            }
            ok
        }
    }

    pub(crate) fn doc_saved_alphas(doc: &Document) -> Vec<oxy_doc::AlphaData> {
        // An editable stroke stores an alpha fingerprint in its recipe.
        // Keep its source pixels even when the alpha came from the user library.
        let used: std::collections::HashSet<_> =
            if doc.living.enabled && doc.living.save && !doc.library_only_alphas.is_empty() {
                doc.living
                    .strokes
                    .iter()
                    .filter_map(|s| s.recipe.as_ref()?.alpha.as_ref())
                    .map(|stamp| Arc::as_ptr(&stamp.alpha))
                    .collect()
            } else {
                Default::default()
            };
        doc.alphas
            .iter()
            .enumerate()
            .skip(BuiltinAlpha::ALL.len())
            .filter(|(i, a)| !doc.library_only_alphas.contains(i) || used.contains(&Arc::as_ptr(a)))
            .map(|(_, a)| oxy_doc::AlphaData {
                name: a.name.clone(),
                size: a.size,
                data: a.data.iter().copied().map(Alpha::quantize_u16).collect(),
            })
            .collect()
    }

    pub(crate) fn doc_scene_data(&self, idx: usize) -> oxy_doc::SceneData {
        let doc = &self.documents[idx];
        let mut data = doc.scene.to_data();
        data.alphas = Self::doc_saved_alphas(doc);
        data.oxymorph = doc.oxymorph.as_ref().and_then(|morph| morph.saved(doc));
        for (d, p) in data.pieces.iter_mut().zip(&doc.scene.pieces) {
            d.strokes = doc.living.saved(p);
            d.own_level = self.own_level(idx, p.id);
        }
        if let Some(c) = doc.curve.as_ref().filter(|c| c.kind == BrushKind::CurveMove)
            && let Some(i) = doc.scene.index_of(c.piece)
        {
            let mesh = &doc.scene.pieces[i].mesh;
            data.pieces[i].curve = Some(Box::new(oxy_doc::SavedCurve {
                points: c.points.clone(),
                rest: c.rest.clone(),
                weights: c.weights.clone(),
                closed: c.closed,
                radius_pt: doc.brush_radius_pt,
                world_per_pt: c.world_per_pt,
                strength: doc.strengths[kind_index(BrushKind::CurveMove)],
                falloff: Falloff::ALL.iter().position(|&f| f == doc.falloff).unwrap_or(0) as u8,
                pressure: c.pressure,
                vertices: mesh.vertex_count() as u32,
                triangles: mesh.triangle_count() as u32,
            }));
        }
        data
    }

    /// The document as saved: the scene, plus the Curve Move curve that is
    /// open, if any, on its piece (the `CURV` section), so it isn't lost.
    pub(crate) fn scene_data(&self) -> oxy_doc::SceneData {
        self.doc_scene_data(self.active_document)
    }

    /// Reopen a Curve Move curve saved with the project (see `scene_data`),
    /// with the brush size, strength and falloff it was bending with.
    fn reopen_saved_curve(&mut self) {
        let mut found = None;
        for (i, p) in self.scene.pieces.iter_mut().enumerate() {
            if let Some(c) = p.curve.take()
                && found.is_none()
            {
                if c.fits(&p.mesh) && c.points.len() == c.rest.len() && c.points.len() == c.weights.len() {
                    found = Some((i, c));
                } else {
                    log::warn!("not reopening a saved Curve Move curve: piece {:?} has changed", p.name);
                }
            }
        }
        let Some((i, c)) = found else { return };
        let c = *c;
        self.curve = None;
        self.scene.set_active(i);
        self.brush_kind = BrushKind::CurveMove;
        self.brush_radius_pt = c.radius_pt;
        *self.strength_mut(BrushKind::CurveMove) = c.strength;
        self.falloff = Falloff::ALL.get(c.falloff as usize).copied().unwrap_or_default();
        let piece = self.scene.active();
        let mut preview = piece.mesh.clone();
        preview.mark_all_dirty();
        let shape = CurveShape {
            points: c.points.clone(),
            rest: c.rest.clone(),
            weights: c.weights.clone(),
            closed: c.closed,
            fades: (self.curve_fade_in, self.curve_fade_out),
        };
        self.curve = Some(CurveEdit {
            piece: piece.id,
            kind: BrushKind::CurveMove,
            invert: false,
            fade_in: self.curve_fade_in,
            fade_out: self.curve_fade_out,
            world_per_pt: c.world_per_pt,
            pressure: c.pressure,
            revision: self.history.revision(),
            topology: piece.mesh.topology_version(),
            weights: c.weights,
            closed: c.closed,
            selected: None,
            ui_dragging: false,
            undo: Vec::new(),
            redo: Vec::new(),
            settled: shape,
            points: c.points,
            rest: c.rest,
            preview,
            touched: Vec::new(),
            built: None,
            samples: Vec::new(),
            binding: None,
            living_stroke: None,
            paint_seed: 0,
        });
        self.status = "The Curve Move curve that was open is back: drag its points, or Enter to apply it".into();
    }

    /// Open the project at `path`; false (with a status message) if it
    /// couldn't be read, leaving the document as it was.
    fn open_project_now(&mut self, path: &Path) -> bool {
        let mut alphas = Vec::new();
        let mut morph = None;
        match format::load(path).map(|mut d| {
            alphas = std::mem::take(&mut d.alphas);
            morph = d.oxymorph.take();
            Scene::from_data(d)
        }) {
            Ok(Some(scene)) => {
                let n = scene.pieces.len();
                // Before the strokes load: a recipe finds its alpha by the
                // pixels saved with the project, which aren't in the list yet.
                self.adopt_alphas(alphas);
                self.replace_document(scene, Some(path.to_path_buf()));
                let restored = self.oxymorph_reopen(morph);
                self.link = Link::detect(path, &self.scene);
                self.protect_path(path);
                self.remember_recent(path);
                self.status = format!("Opened {} ({n} piece{})", path.display(), if n == 1 { "" } else { "s" });
                if !restored {
                    self.status.push_str(". The saved OxyMorph mix did not match its source meshes");
                }
                true
            }
            Ok(None) => {
                self.status = format!("{} contains no pieces", path.display());
                false
            }
            Err(e) => {
                self.status = format!("Could not open {}: {e}", path.display());
                false
            }
        }
    }

    /// Whether File > Revert can reload the project: it has a saved file,
    /// changes since then, and isn't open from another app through the
    /// Blender bridge (whose objects are matched to these pieces).
    pub fn can_revert(&self) -> bool {
        self.bridge.is_none() && self.is_modified() && self.path.as_ref().is_some_and(|p| p.is_file())
    }

    /// File > Revert: ask, then reload the project as last saved (#218).
    pub fn revert(&mut self) {
        if self.bridge.is_some() {
            self.status = "Revert isn't available while the objects came from another app: use Undo".into();
        } else if !self.path.as_ref().is_some_and(|p| p.is_file()) {
            self.status = "Nothing to revert to: this project hasn't been saved to a file yet".into();
        } else if !self.is_modified() {
            self.status = "Nothing to revert: no changes since the project was saved".into();
        } else {
            self.pending = Some(Pending::Revert);
        }
    }

    /// Reload the project from its file, keeping the view. The changes since
    /// it was saved are gone, and so is their undo history.
    fn revert_now(&mut self) {
        let Some(path) = self.path.clone() else { return };
        let camera = self.camera;
        if !self.open_project_now(&path) {
            // The file was moved or damaged: the work stays as it is.
            return;
        }
        self.camera = camera;
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.status = format!("Reverted to {name} as last saved");
    }

    /// Open a project (`.oxb`) or import a mesh file as a new piece.
    ///
    /// However the file comes (a double-click in Finder, Open With, a drop
    /// on the window, the Open dialog), the user wants to work on it, so the
    /// Home window closes, as it does for a file named on the command line.
    pub fn open(&mut self, path: &Path) {
        self.show_welcome = false;
        let is_project = path.extension().is_some_and(|e| e.eq_ignore_ascii_case(format::EXTENSION));
        let is_addon = path.extension().is_some_and(|e| e.eq_ignore_ascii_case(oxy_plugin::addon::EXTENSION));
        if is_addon {
            self.install_addon(path);
        } else if crate::bridge::is_manifest(path) {
            self.open_link(path);
        } else if is_project {
            self.open_project(path);
        } else {
            self.import(path);
        }
    }

    /// Several files dropped on the window, or handed over by the system
    /// together. One mesh file opens as before. Several mesh files are
    /// imported as pieces of the current project, in one undo step. A
    /// project, add-on or link manifest still opens on its own.
    pub(crate) fn open_dropped(&mut self, paths: &[PathBuf]) {
        self.show_welcome = false;
        if paths.is_empty() {
            return;
        }
        if paths.len() == 1 {
            self.open(&paths[0]);
            return;
        }
        let mut meshes = Vec::new();
        for path in paths {
            if opens_as_document(path) {
                self.open(path);
            } else {
                meshes.push(path.clone());
            }
        }
        if meshes.is_empty() {
            return;
        }
        // Opening a project with unsaved work asks first. Importing into
        // the scene that question is about to replace would throw the
        // meshes away, so wait until that answer is in.
        if self.pending.is_some() {
            let n = meshes.len();
            self.status = format!(
                "{n} dropped mesh file{} not imported yet: answer the save question first",
                if n == 1 { " was" } else { "s were" }
            );
            return;
        }
        self.import_paths(&meshes);
    }

    /// Put `path` at the top of the recent-files list.
    pub fn remember_recent(&mut self, path: &Path) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.recent_files.retain(|p| *p != path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(crate::settings::MAX_RECENT);
    }

    /// Open a file from the recent list (focusing if already open); forget it if missing.
    pub fn open_recent(&mut self, path: &Path) {
        self.show_welcome = false;
        if self.path.as_ref().is_some_and(|p| same_path(p, path)) {
            let name =
                path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            self.status = format!("Switched to {name}");
            return;
        }
        if path.is_file() {
            self.open(path);
        } else {
            self.recent_files.retain(|p| p != path);
            self.status = format!("{} no longer exists; removed it from the recent files", path.display());
        }
    }

    /// Import one mesh file. Each object in it becomes its own piece.
    /// Several files go through [`Self::import_paths`].
    pub fn import(&mut self, path: &Path) {
        self.import_paths(&[path.to_path_buf()]);
    }

    /// Import mesh files as pieces of the current project.
    ///
    /// Each object in each file becomes its own piece. Every file that
    /// reads is one undo step together. A file that fails is skipped, and
    /// the status line names it. Native open panels don't promise the
    /// order the files were clicked (Windows' item array is unspecified;
    /// the macOS panel and the Linux portal only promise a list), so the
    /// files are taken in case-insensitive name order.
    ///
    /// A batch whose overall size is far from the scene is fitted with one
    /// scale factor, the same rule as a single file, so a small part stays
    /// in proportion to a large one. Fitting is a second undo step covering
    /// the whole batch: one Undo restores the sizes from the files, and the
    /// next removes every piece the batch added.
    ///
    /// Files that add up to [`IMPORT_BACKGROUND_BYTES`] or more are read on
    /// the worker the status bar already shows for a remesh.
    pub(crate) fn import_paths(&mut self, paths: &[PathBuf]) {
        let paths = order_import_paths(paths);
        if paths.is_empty() {
            return;
        }
        if self.job.is_some() {
            self.status = "Another operation is still running".into();
            return;
        }
        if import_runs_on_worker(&paths) {
            self.start_import_job(paths);
        } else {
            self.finish_import(read_imports(&paths));
        }
    }

    /// Read `paths` off the UI thread and add the pieces when the read ends.
    fn start_import_job(&mut self, paths: Vec<PathBuf>) {
        if self.documents.iter().any(|d| d.job.is_some()) {
            self.status = "Another operation is still running".into();
            return;
        }
        self.release_pointer();
        let n = paths.len();
        let label = if n == 1 {
            let name = paths[0]
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| paths[0].display().to_string());
            format!("Importing {name}")
        } else {
            format!("Importing {n} files")
        };
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("oxy-import".into())
            .spawn(move || {
                let _ = tx.send(Ok(JobResult::Imported(read_imports(&paths))));
            })
            .expect("spawn worker thread");
        let target = self.scene.pieces.get(self.scene.active_index()).map(|p| p.id).unwrap_or(0);
        let doc_id = self.documents[self.active_document].id;
        self.status = format!("{label}…");
        self.job = Some(Job {
            label,
            started: Instant::now(),
            doc_id,
            target,
            consumed: Vec::new(),
            holds_levels: false,
            undo_prefix: String::new(),
            splat_mesh: None,
            rx,
        });
    }

    /// Add the pieces from a finished read. Returns how many undo steps
    /// were recorded (the import, and the fit when the batch was scaled).
    fn finish_import(&mut self, read: ImportRead) -> usize {
        let ImportRead { loaded, failed } = read;
        if loaded.is_empty() {
            self.status = if failed.len() == 1 {
                format!("Could not import {}: {}", failed[0].0.display(), failed[0].1)
            } else if failed.is_empty() {
                "Nothing to import".into()
            } else {
                format!("Could not import any file: {}", format_import_failures(&failed))
            };
            return 0;
        }
        self.release_pointer();
        // The scene as it is now, before the new pieces, so the scale
        // compares the batch with what was already here. An empty scene
        // has no size to compare with, and the files stay as they are.
        let scene_size = aabb_span(self.scene.bounds());
        let before = self.history.revision();
        let file_count = loaded.len();
        let mut only_path = None;
        let mut tris = 0usize;
        let mut piece_count = 0usize;
        let first = self.scene.pieces.len();
        let mut steps = Vec::new();
        let mut findings = Vec::new();
        for LoadedImport { path, parts } in loaded {
            if file_count == 1 {
                only_path = Some(path.clone());
            }
            self.protect_path(&path);
            self.remember_recent(&path);
            for ImportedPart { name, mesh, inspection } in parts {
                tris += mesh.triangle_count();
                piece_count += 1;
                let index = self.scene.pieces.len();
                let name = self.scene.unique_name(&name);
                let mut piece = Piece::new(name, mesh);
                ensure_symmetry_center(&mut piece);
                if inspection.has_findings() {
                    findings.push((index, piece.id, inspection));
                }
                self.scene.pieces.push(piece);
                steps.push(Step::Inserted { index });
            }
        }
        if steps.is_empty() {
            self.status = format!("Could not import any file: {}", format_import_failures(&failed));
            return 0;
        }
        // The first imported piece becomes the active one.
        self.scene.set_active(first);
        // Every file in the batch is one undo step. Fitting, when it
        // happens, is a second step covering those same pieces, so one
        // Undo puts the whole batch back at the size in the files.
        self.history.record_compound("Import", steps);
        let imported = self.scene.pieces[first..].iter().fold(oxy_mesh::Aabb::EMPTY, |a, p| a.union(&p.mesh.bounds()));
        // One factor for the whole batch, from the longest side of
        // everything just imported (the same measure as a single file).
        // Scaling each file on its own would shrink a large mesh and
        // leave a small part from the same drop at full size, so the two
        // would no longer fit together. A factor already chosen for this
        // project still wins, so a later import matches the first.
        let factor = self.import_scale.or_else(|| import_unit_scale(aabb_span(imported), scene_size));
        if let Some(factor) = factor {
            self.import_scale = Some(factor);
            self.scale_pieces(first, factor);
        }
        self.import_findings = findings
            .into_iter()
            .map(|(index, original, report)| ImportFinding {
                original,
                fitted: self.scene.pieces[index].id,
                report,
                repaired: Vec::new(),
            })
            .collect();
        let bounds = self.scene.bounds();
        self.camera.frame(bounds);
        self.status = import_status(file_count, only_path.as_deref(), tris, piece_count, &failed, factor);
        let findings = self.import_findings.len();
        if findings > 0 {
            let pieces = if findings == 1 { "piece has" } else { "pieces have" };
            self.status.push_str(&format!(". {findings} {pieces} topology warnings. See Inspect import."));
        }
        (self.history.revision().wrapping_sub(before)) as usize
    }

    pub(crate) fn imported_topology_findings(
        &self,
    ) -> impl Iterator<Item = (usize, &Piece, &oxy_mesh::topo::ImportTopologyReport)> {
        self.import_findings.iter().filter_map(|finding| {
            let index = self.scene.index_of(finding.fitted).or_else(|| self.scene.index_of(finding.original))?;
            let piece = &self.scene.pieces[index];
            let report = finding
                .repaired
                .iter()
                .find(|(topology, _)| *topology == piece.mesh.topology_version())
                .map_or(&finding.report, |(_, report)| report);
            Some((index, piece, report))
        })
    }

    pub(crate) fn repair_import_piece(&mut self, id: u64, action: topo::ImportRepairAction) {
        if self.documents.iter().any(|d| d.job.is_some()) {
            self.status = "Another operation is still running".into();
            return;
        }
        self.release_pointer();
        let Some(piece) = self.scene.get(id) else { return };
        if piece.multires.is_some() {
            self.status = "Import repair requires a piece without subdivision levels".into();
            return;
        }
        let mesh = piece.mesh.clone();
        let source = repair_source(&mesh);
        let limit = self.max_triangles;
        let label = match action {
            topo::ImportRepairAction::Faces => "Repair imported faces",
            topo::ImportRepairAction::CloseHoles => "Close imported holes",
        };
        self.start_job(label.into(), Vec::new(), move || {
            let repair = topo::repair_import(&mesh, action, limit).map_err(str::to_owned)?;
            Ok(JobResult::ImportRepair(Box::new(ImportRepairResult { piece: id, source, repair })))
        });
    }

    /// End a drag before the document changes. `pointer_up` tightens the
    /// active piece's bounds, which an empty scene does not have.
    fn release_pointer(&mut self) {
        if self.scene.pieces.is_empty() {
            self.drag = Drag::None;
            return;
        }
        self.pointer_up();
    }

    /// Scale pieces `first..` about the origin by `factor`, as one undo step
    /// ("Fit import to scene"): each piece is replaced by a scaled copy, so
    /// Undo brings back the original, symmetry centre included.
    fn scale_pieces(&mut self, first: usize, factor: f32) {
        let mut steps = Vec::new();
        for index in first..self.scene.pieces.len() {
            let original = &self.scene.pieces[index];
            let mut mesh = original.mesh.clone();
            mesh.positions.iter_mut().for_each(|p| *p *= factor);
            let all: Vec<u32> = (0..mesh.positions.len() as u32).collect();
            mesh.update_after_move(&all);
            let symmetry_center = original.symmetry_center.map(|c| c * factor);
            let scaled = Piece { symmetry_center, ..Piece::new(original.name.clone(), mesh) };
            let original = std::mem::replace(&mut self.scene.pieces[index], scaled);
            steps.push(Step::Removed { index, piece: Box::new(original) });
            steps.push(Step::Inserted { index });
        }
        self.history.record_compound("Fit import to scene", steps);
    }

    /// Add a custom matcap to the list and use it.
    pub fn add_custom_matcap(&mut self, m: crate::matcaps::CustomMatcap) {
        self.status = format!("Loaded matcap {}", m.name);
        self.custom_matcaps.push(m);
        self.custom_matcap = Some(self.custom_matcaps.len() - 1);
    }

    /// Remove custom matcap `i` (and its library file).
    pub fn remove_custom_matcap(&mut self, i: usize) {
        if i >= self.custom_matcaps.len() {
            return;
        }
        let m = self.custom_matcaps.remove(i);
        if let Some(dir) = &self.matcap_dir
            && let Err(e) = crate::matcaps::remove(dir, &m.name)
        {
            self.status = format!("Could not delete matcap {}: {e}", m.name);
        } else {
            self.status = format!("Removed matcap {}", m.name);
        }
        self.custom_matcap = match self.custom_matcap {
            Some(c) if c == i => None,
            Some(c) if c > i => Some(c - 1),
            c => c,
        };
    }

    /// Name of the material in use.
    /// A piece material key for a built-in matcap (saved in `MATL`).
    pub fn material_key_preset(m: MatcapPreset) -> String {
        format!("preset:{}", crate::settings::matcap_key(m))
    }

    /// A piece material key for a loaded matcap.
    pub fn material_key_custom(name: &str) -> String {
        format!("custom:{name}")
    }

    /// What a piece material key shows: a built-in matcap, or the pixels of
    /// a loaded one. None if it names a loaded matcap that isn't here (the
    /// piece then shows the scene's material).
    pub fn resolve_material(&self, key: &str) -> Option<Result<MatcapPreset, std::sync::Arc<Vec<u8>>>> {
        if let Some(k) = key.strip_prefix("preset:") {
            return MatcapPreset::ALL.into_iter().find(|&m| crate::settings::matcap_key(m) == k).map(Ok);
        }
        let name = key.strip_prefix("custom:")?;
        self.custom_matcaps.iter().find(|m| m.name == name).map(|m| Err(m.pixels.clone()))
    }

    /// Give the active piece its own material (None: back to the scene's).
    pub fn set_piece_material(&mut self, key: Option<String>) {
        if !self.need_piece() {
            return;
        }
        let piece = self.scene.active_mut();
        if piece.material == key {
            return;
        }
        let glass = piece.material.as_deref().and_then(oxy_render::GlassMaterial::from_key).is_some()
            || key.as_deref().and_then(oxy_render::GlassMaterial::from_key).is_some();
        let previous = std::mem::replace(&mut piece.material, key);
        let id = piece.id;
        let name = piece.name.clone();
        if glass {
            self.history.record("Change glass material", Step::Material { piece: id, previous });
        } else {
            self.pieces_unsaved = true;
        }
        self.status = match self.scene.active().material.clone() {
            Some(k) => format!("{name} now shows {}", self.material_name(&k)),
            None => format!("{name} shows the scene's material again"),
        };
    }

    /// A readable name for a material key.
    pub fn material_name(&self, key: &str) -> String {
        if key.starts_with(crate::oxymorph::MATCAP_MIX) {
            return "OxyMorph matcap mix".into();
        }
        if let Some(glass) = oxy_render::GlassMaterial::from_key(key) {
            return glass.label().to_owned();
        }
        match self.resolve_material(key) {
            Some(Ok(m)) => m.label().to_owned(),
            _ => key.strip_prefix("custom:").unwrap_or(key).to_owned(),
        }
    }

    /// A picker chose a built-in matcap: for the scene, or for the active
    /// piece when the picker is set to it.
    pub fn choose_matcap(&mut self, m: MatcapPreset) {
        if self.view.lighting.enabled {
            self.view.lighting.light_matcap = true;
        }
        if self.material_for_piece {
            self.set_piece_material(Some(Self::material_key_preset(m)));
        } else {
            self.matcap = m;
            self.custom_matcap = None;
        }
    }

    /// A picker chose loaded matcap `i` (see [`Self::choose_matcap`]).
    pub fn choose_custom_matcap(&mut self, i: usize) {
        let Some(m) = self.custom_matcaps.get(i) else { return };
        if self.view.lighting.enabled {
            self.view.lighting.light_matcap = true;
        }
        if self.material_for_piece {
            self.set_piece_material(Some(Self::material_key_custom(&m.name)));
        } else {
            self.custom_matcap = Some(i);
        }
    }

    /// A picker is hovering a built-in matcap: preview it where it would go.
    pub fn preview_choice(&mut self, m: MatcapPreset) {
        if self.material_for_piece {
            self.preview_piece_material = Some(Self::material_key_preset(m));
        } else {
            self.preview_matcap = Some((m, None));
        }
    }

    /// A picker is hovering loaded matcap `i`.
    pub fn preview_custom_choice(&mut self, i: usize) {
        if self.material_for_piece {
            self.preview_piece_material = self.custom_matcaps.get(i).map(|m| Self::material_key_custom(&m.name));
        } else {
            self.preview_matcap = Some((self.matcap, Some(i)));
        }
    }

    /// Whether a picker should show built-in matcap `m` as chosen.
    pub fn is_chosen_matcap(&self, m: MatcapPreset) -> bool {
        if self.material_for_piece {
            self.scene.try_active().and_then(|p| p.material.as_deref()) == Some(Self::material_key_preset(m).as_str())
        } else {
            self.custom_matcap.is_none() && self.matcap == m
        }
    }

    /// Whether a picker should show loaded matcap `i` as chosen.
    pub fn is_chosen_custom_matcap(&self, i: usize) -> bool {
        if self.material_for_piece {
            let key = self.custom_matcaps.get(i).map(|m| Self::material_key_custom(&m.name));
            key.is_some() && self.scene.try_active().and_then(|p| p.material.clone()) == key
        } else {
            self.custom_matcap == Some(i)
        }
    }

    pub fn material_label(&self) -> String {
        match self.custom_matcap.and_then(|i| self.custom_matcaps.get(i)) {
            Some(m) => m.name.clone(),
            None => self.matcap.label().to_owned(),
        }
    }

    pub fn save(&mut self, path: &Path) -> bool {
        self.save_doc(self.active_document, path)
    }

    /// Save document at `doc_idx` to `path`.
    pub fn save_doc(&mut self, doc_idx: usize, path: &Path) -> bool {
        if doc_idx == self.active_document && matches!(self.drag, Drag::OxyMorphPaint | Drag::FurComb(_)) {
            self.pointer_up();
        }
        let Some(doc) = self.documents.get(doc_idx) else { return false };
        if let Some(job) = doc.job.as_ref().filter(|j| j.holds_levels) {
            self.status = format!("Wait for \"{}\" to finish, then save", job.label);
            return false;
        }
        let path = if path.extension().is_none() { path.with_extension(format::EXTENSION) } else { path.to_path_buf() };
        let data = self.doc_scene_data(doc_idx);
        match format::save(&data, &path) {
            Ok(()) => {
                let doc_id;
                let link;
                {
                    let doc = &mut self.documents[doc_idx];
                    doc.path = Some(path.clone());
                    doc.saved_revision = doc.history.revision();
                    doc.alphas_unsaved = false;
                    doc.pieces_unsaved = false;
                    doc.morph_unsaved = false;
                    doc.morph_autosave_pending = false;
                    doc_id = doc.id;
                    link = doc.link.clone();
                }
                self.autosaver.remove_file_for(doc_id);
                self.protect_path(&path);
                self.remember_recent(&path);
                self.status = format!("Saved {}", path.display());
                // A linked document saved somewhere else takes its link
                // file along, so OxyCharacter can still import the copy.
                if let Some(link) = link
                    && let Err(e) = link.copy_sidecar_to(&path)
                {
                    self.status = format!("Saved {}, but could not copy its OxyCharacter link: {e}", path.display());
                }
                true
            }
            Err(e) => {
                log::error!("saving {} failed: {e}", path.display());
                self.status = format!("Save failed: {e}");
                self.save_error = Some(format!("{} could not be saved.\n\n{e}", path.display()));
                false
            }
        }
    }

    /// The document's OxyCharacter link, while its original file still
    /// exists (Send back is offered only then).
    pub fn send_back_available(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.path.is_file())
    }

    /// Save to the file OxyCharacter wrote and is watching, even after a
    /// Save As elsewhere. OxyCharacter sees the new modification time and
    /// imports the changes.
    pub fn send_back(&mut self) {
        self.restore_light_pieces(None);
        let Some(link) = &self.link else {
            self.status = "This document didn't come from OxyCharacter".into();
            return;
        };
        let target = link.path.clone();
        if !target.is_file() {
            self.status = format!("{} no longer exists, so there is nothing to send back to", target.display());
            return;
        }
        if let Some(job) = self.job.as_ref().filter(|j| j.holds_levels) {
            self.status = format!("Wait for \"{}\" to finish, then send back", job.label);
            return;
        }
        self.pointer_up();
        match format::save(&self.scene_data(), &target) {
            Ok(()) => {
                if self.path.as_ref().is_some_and(|p| same_path(p, &target)) {
                    self.saved_revision = self.history.revision();
                    self.morph_unsaved = false;
                    self.morph_autosave_pending = false;
                }
                self.protect_path(&target);
                self.status = format!("Sent to OxyCharacter ({})", target.display());
                self.show_toast("Sent to OxyCharacter: changes appear there");
            }
            Err(e) => {
                log::error!("sending back to {} failed: {e}", target.display());
                self.status = format!("Send back failed: {e}");
                self.save_error = Some(format!("{} could not be saved.\n\n{e}", target.display()));
            }
        }
    }

    /// Show `text` over the viewport for a few seconds.
    pub fn show_toast(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast { text: text.into(), since: std::time::Instant::now(), long: false });
    }

    /// Once per linked document: when OxyCharacter's body loses the topology
    /// it was loaded with (remesh, destructive subdivide, decimate, Boolean,
    /// split, delete hidden…), explain that it will come back as a separate
    /// mesh. Subdivision levels keep level 0, so they don't count. Called
    /// every frame.
    pub fn check_link_topology(&mut self) {
        let doc = &mut self.documents[self.active_document];
        let Some(link) = &mut doc.link else { return };
        if link.hint_shown {
            return;
        }
        let changed = match doc.scene.pieces.iter().find(|p| Some(p.id) == link.body) {
            Some(body) => {
                let counts = (body.mesh.vertex_count(), body.mesh.triangle_count());
                body.multires.is_none() && counts != (link.body_vertices, link.body_triangles)
            }
            // Split into parts (they keep the body's name), not deleted.
            None => link.body.is_some() && doc.scene.pieces.iter().any(|p| p.name.starts_with(LINK_BODY_NAME)),
        };
        if changed {
            link.hint_shown = true;
            self.toast = Some(Toast { text: LINK_TOPOLOGY_HINT.into(), since: std::time::Instant::now(), long: true });
        }
    }

    pub(crate) fn open_screenshot_export(&mut self) {
        self.screenshot_options.get_or_insert_with(Default::default);
    }

    /// Export the visible pieces (hidden faces left out). glTF/GLB and OBJ
    /// keep pieces as separate objects; STL and PLY merge them.
    ///
    /// glTF/GLB carry each piece's living stroke groups as shape keys
    /// (morph targets), so the layers can be dialled in Blender or a game
    /// engine; the file shows the surface as it is now.
    pub fn export(&mut self, path: &Path) {
        self.restore_light_pieces(None);
        if !self.scene.pieces.iter().any(|p| p.visible) {
            self.status = "Nothing to export: the scene has no visible pieces.".into();
            return;
        }
        self.living_sync();
        let gltf = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb") || e.eq_ignore_ascii_case("gltf"));
        let visible: Vec<&Piece> = self.scene.pieces.iter().filter(|p| p.visible).collect();
        let shaped: Vec<Option<(oxy_mesh::Mesh, Vec<oxy_io::ExportShape>)>> =
            visible.iter().map(|p| if gltf { self.living_export_shapes(p) } else { None }).collect();
        let mut keys = 0;
        let pieces: Vec<oxy_io::ExportPiece> = visible
            .iter()
            .zip(&shaped)
            .map(|(p, s)| match s {
                Some((base, shapes)) => {
                    keys += shapes.len();
                    oxy_io::ExportPiece { shapes: shapes.clone(), ..oxy_io::ExportPiece::new(&p.name, base) }
                }
                None => oxy_io::ExportPiece::new(&p.name, &p.mesh),
            })
            .collect();
        let options = oxy_io::ExportOptions { gltf: self.gltf_compression, mm_per_unit: self.print_scale_mm_per_unit };
        let compressed = gltf && self.gltf_compression != oxy_io::GltfCompression::None;
        let threemf = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("3mf"));
        self.status = match oxy_io::export_pieces_with(&pieces, path, options) {
            Ok(s) if keys > 0 => format!(
                "Exported {} ({} pieces, {} triangles, {keys} stroke group(s) as shape keys)",
                path.display(),
                s.pieces,
                s.triangles
            ),
            Ok(s) if threemf => format!(
                "Exported {} ({} pieces, {} triangles, {} mm per unit)",
                path.display(),
                s.pieces,
                s.triangles,
                self.print_scale_mm_per_unit
            ),
            Ok(s) => format!("Exported {} ({} pieces, {} triangles)", path.display(), s.pieces, s.triangles),
            Err(e) => format!("Export failed: {e}"),
        };
        if compressed && self.status.starts_with("Exported") {
            let how = match self.gltf_compression {
                oxy_io::GltfCompression::Meshopt => ", meshopt-compressed",
                _ => ", quantized",
            };
            self.status.insert_str(self.status.len() - 1, how);
        }
    }

    /// Call once per frame: when a piece's triangles were rebuilt (remesh,
    /// dynamic detail, decimate, masked subdivision, …) and that dropped
    /// its UVs, say so once. Cheap: one lookup per piece.
    pub fn watch_uvs(&mut self) {
        let mut dropped: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let doc = &mut self.documents[self.active_document];
        for p in &doc.scene.pieces {
            seen.insert(p.id);
            let now = (p.mesh.topology_version(), p.mesh.has_uvs());
            match doc.uv_watch.insert(p.id, now) {
                Some((version, true)) if version != now.0 && !now.1 => dropped = Some(p.name.clone()),
                _ => {}
            }
        }
        doc.uv_watch.retain(|id, _| seen.contains(id));
        if let Some(name) = dropped {
            self.toast = Some(Toast {
                text: format!(
                    "{name} has no UVs any more: rebuilding its triangles (remesh, dynamic detail, decimate, masked subdivision…) drops them. Undo brings them back."
                ),
                since: std::time::Instant::now(),
                long: true,
            });
        }
    }

    /// Start a background autosave if one is due. Call once per frame.
    pub fn tick_autosave(&mut self) {
        let active_id = self.documents[self.active_document].id;
        let stroking = self.is_stroking();
        let any_due = self.documents.iter().any(Document::needs_autosave);
        if !self.autosaver.due(any_due) {
            return;
        }
        for i in 0..self.documents.len() {
            let doc = &self.documents[i];
            let changed = doc.needs_autosave();
            let levels_out = doc.job.as_ref().is_some_and(|j| j.holds_levels);
            let busy_stroking = doc.id == active_id && stroking;
            if changed && !levels_out && !busy_stroking {
                let doc_id = doc.id;
                let source_path = doc.path.clone();
                let data = self.doc_scene_data(i);
                self.documents[i].autosaved_revision = self.documents[i].history.revision();
                self.documents[i].morph_autosave_pending = false;
                self.autosaver.start_for(doc_id, data, source_path);
                break;
            }
        }
    }

    /// Force an immediate autosave if changes have been made (e.g. window blur or suspend).
    pub fn force_autosave(&mut self) {
        if !self.autosaver.enabled {
            return;
        }
        let active_id = self.documents[self.active_document].id;
        let stroking = self.is_stroking();
        for i in 0..self.documents.len() {
            let doc = &self.documents[i];
            let changed = doc.needs_autosave();
            let levels_out = doc.job.as_ref().is_some_and(|j| j.holds_levels);
            let busy_stroking = doc.id == active_id && stroking;
            if changed && !levels_out && !busy_stroking {
                let doc_id = doc.id;
                let source_path = doc.path.clone();
                let data = self.doc_scene_data(i);
                self.documents[i].autosaved_revision = self.documents[i].history.revision();
                self.documents[i].morph_autosave_pending = false;
                self.autosaver.start_for(doc_id, data, source_path);
                break;
            }
        }
    }

    pub fn recover(&mut self, r: &autosave::Recoverable) {
        let mut alphas = Vec::new();
        let mut morph = None;
        match format::load(&r.path).map(|mut d| {
            alphas = std::mem::take(&mut d.alphas);
            morph = d.oxymorph.take();
            Scene::from_data(d)
        }) {
            Ok(Some(scene)) => {
                autosave::remove_recoverable(&r.path);
                self.show_welcome = false;
                if let Some(orig) = &r.source_path
                    && let Some(idx) = self
                        .documents
                        .iter()
                        .position(|d| !d.is_dirty() && d.path.as_ref().is_some_and(|p| same_path(p, orig)))
                {
                    self.switch_tab(idx);
                } else if !self.is_empty_tab(self.active_document) {
                    self.new_tab("empty");
                }
                // Same order as opening: alphas first, so recipes can find them.
                self.adopt_alphas(alphas);
                self.replace_document(scene, r.source_path.clone());
                let restored = self.oxymorph_reopen(morph);
                if let Some(orig) = &r.source_path {
                    self.protect_path(orig);
                }
                // Recovered work is unsaved until the user saves it.
                self.saved_revision = self.history.revision().wrapping_sub(1);
                self.status = "Recovered unsaved work. Save it to keep it.".into();
                if !restored {
                    self.status.push_str(" The saved OxyMorph mix did not match its source meshes.");
                }
            }
            _ => self.status = format!("Could not recover {}", r.path.display()),
        }
        self.recoverable.retain(|x| x.path != r.path);
    }

    /// Recover every autosaved file from crashed sessions, each in its own tab.
    pub fn recover_all(&mut self) {
        let list = self.recoverable.clone();
        for r in &list {
            self.recover(r);
        }
    }

    /// Discard a single recoverable autosave and keep the rest.
    pub fn discard_one_recoverable(&mut self, path: &Path) {
        autosave::remove_recoverable(path);
        self.recoverable.retain(|x| x.path != path);
    }

    pub fn discard_recoverable(&mut self) {
        for r in self.recoverable.drain(..) {
            autosave::remove_recoverable(&r.path);
        }
    }

    // ---- pieces ----

    pub(crate) fn add_piece(&mut self, mut piece: Piece, label: &str) {
        self.pointer_up();
        ensure_symmetry_center(&mut piece);
        let index = self.scene.pieces.len();
        self.scene.pieces.push(piece);
        self.scene.set_active(index);
        self.history.record(label, Step::Inserted { index });
    }

    pub fn add_primitive(&mut self, which: &str) {
        // Cylinder and cone are remeshed for even triangles, which takes a
        // moment: build them off the UI thread.
        let coarse = match which {
            "cylinder" => Some(("Cylinder", primitives::cylinder(96, 0.7, 1.8))),
            "cone" => Some(("Cone", primitives::cone(96, 0.8, 1.8))),
            _ => None,
        };
        if let Some((name, coarse)) = coarse {
            self.start_job(format!("Add {name}"), Vec::new(), move || {
                Ok(JobResult::Primitive(name.to_string(), sculptable(coarse)))
            });
            return;
        }
        let (name, mesh) = Self::primitive(which);
        let name = self.scene.unique_name(&name);
        self.add_piece(Piece::new(name.clone(), mesh), &format!("Add {name}"));
        self.status = format!("Added {name}");
    }

    pub fn duplicate_active(&mut self, mirror_axis: Option<Axis>) {
        if !self.need_piece() {
            return;
        }
        let src = self.scene.active();
        // A piece with subdivision levels keeps them (#366): the copy gets
        // the stack too, mirrored with the mesh for a mirror duplicate.
        let mut multires = src.multires.clone();
        let mut data = match multires.as_mut() {
            Some(mr) => mr.export_active(&src.mesh),
            None => src.mesh.to_data(),
        };
        let reflection = mirror_axis.map(|axis| Vec3::ONE - 2.0 * axis.vector());
        if let Some(scale) = reflection {
            match multires.as_mut() {
                Some(mr) => mr.mirror(&mut data, scale),
                None => {
                    data.positions.iter_mut().for_each(|p| *p *= scale);
                    data.flip_winding();
                }
            }
        }
        let mesh = Mesh::from_data(data);
        if let Some(mr) = multires.as_mut() {
            mr.bind(&mesh);
        }
        let base = if reflection.is_some() { format!("{} (mirror)", src.name) } else { src.name.clone() };
        let symmetry_center = src.symmetry_center.map(|c| c * reflection.unwrap_or(Vec3::ONE));
        let material = src.material.clone();
        let render_material = src.render_material;
        let render_textures = src.render_textures.clone();
        let rig = src.rig.as_ref().filter(|rig| rig.fits(&src.mesh)).cloned().and_then(|rig| {
            let mut rig = rig.bind(&mesh)?;
            if let Some(scale) = reflection {
                rig.transform(glam::Mat4::from_scale(scale));
            }
            Some(rig)
        });
        let name = self.scene.unique_name(&base);
        self.add_piece(
            Piece {
                parent: src.parent,
                symmetry_center,
                multires,
                material,
                render_material,
                render_textures,
                rig,
                follows_parent_pose: src.follows_parent_pose,
                ..Piece::new(name.clone(), mesh)
            },
            if reflection.is_some() { "Mirror duplicate" } else { "Duplicate" },
        );
        self.status = format!("Created {name}");
    }

    /// Turn a drawn path (physical px) into an editable curve stroke on the
    /// active piece.
    fn begin_curve(&mut self, kind: BrushKind, invert: bool, path: &[Vec2], paint_seed: Option<u64>) {
        let local: Vec<Vec2> = path.iter().map(|&p| self.canvas_local(p)).collect();
        let Some(points) = self.curve_points(&self.camera.clone(), self.canvas_size(), &local, kind) else { return };
        self.begin_curve_points(kind, invert, points, paint_seed);
    }

    /// Control points on the active piece for a path drawn in canvas pixels
    /// with `camera`: simplified, raycast onto the surface (or through the
    /// middle of the part for a centred Curve Move curve). None, with a
    /// status message where useful, when the path doesn't make a curve.
    fn curve_points(
        &mut self,
        camera: &Camera,
        size: Vec2,
        path: &[Vec2],
        kind: BrushKind,
    ) -> Option<Vec<(Vec3, Vec3)>> {
        let tol = 6.0 * self.pixels_per_point.max(0.5);
        let mut screen = simplify_path(path, tol, 16);
        if screen.len() == 1 {
            // A click: a short curve isn't useful; nothing to do.
            return None;
        }
        if screen.len() == 2 && screen[0].distance(screen[1]) < tol {
            return None;
        }
        // Long straight drags still get a middle point to bend.
        if screen.len() == 2 {
            screen.insert(1, screen[0].lerp(screen[1], 0.5));
        }
        let mesh = &self.scene.active().mesh;
        let rays: Vec<(Vec3, Vec3)> = screen.iter().map(|&p| camera.ray(p, size)).collect();
        let points: Vec<(Vec3, Vec3)> =
            rays.iter().filter_map(|&(o, d)| mesh.raycast(o, d).map(|h| (h.point, facing(h.normal, d)))).collect();
        if points.len() < 2 {
            self.status = "Draw the curve on the model".into();
            return None;
        }
        if kind == BrushKind::CurveMove && self.curve_move_centred {
            // Through the middle of the part: halfway between where the view
            // ray enters the surface and where it leaves it again.
            let eps = mesh.bounds().extent().max_element() * 1e-4;
            let hits = rays.iter().filter(|&&(o, d)| mesh.raycast(o, d).is_some());
            return Some(
                hits.zip(&points)
                    .map(|(&(_, d), &(q, n))| match mesh.raycast(q + d * eps, d) {
                        Some(exit) => ((q + exit.point) * 0.5, n),
                        None => (q, n),
                    })
                    .collect(),
            );
        }
        Some(points)
    }

    /// Whether Edit > Last stroke can reopen the last stroke: it was a
    /// freehand stroke on the active piece and nothing has changed since.
    pub fn can_reopen_last_stroke(&self) -> bool {
        self.last_stroke.as_ref().is_some_and(|l| {
            self.scene.try_active().is_some_and(|p| l.piece == p.id)
                && l.revision == self.history.revision()
                && self.job.is_none()
        })
    }

    /// Whether Edit > Last stroke > Replay can stamp the last freehand
    /// stroke again: we still have its recipe on the active piece, and the
    /// triangles haven't been rebuilt since.
    pub fn can_replay_last_stroke(&self) -> bool {
        self.last_stroke.as_ref().is_some_and(|l| {
            l.recipe.is_some()
                && self.scene.try_active().is_some_and(|p| l.piece == p.id && p.mesh.topology_version() == l.topology)
                && self.job.is_none()
                && !self.is_stroking()
        })
    }

    /// Stamp the last freehand stroke again on the active piece, without
    /// undoing it (Edit > Last stroke > Replay). One undo step; Living
    /// strokes records it when enabled. The stored stroke stays available
    /// for further Replays until a remesh or a new freehand stroke replaces it.
    pub fn replay_last_stroke(&mut self) {
        if !self.can_replay_last_stroke() {
            self.status = if self.last_stroke.is_none() {
                "No freehand stroke to replay yet".into()
            } else {
                "Only a recorded freehand stroke on this piece can be replayed (not after remesh or dynamic detail)"
                    .into()
            };
            return;
        }
        let Some(last) = self.last_stroke.clone() else { return };
        let Some(recipe) = last.recipe.clone() else { return };
        let kind = last.kind;
        let paints = kind == BrushKind::Paint || recipe.settings.also_paint;
        if paints {
            self.reveal_vertex_color();
        }
        let doc = &mut self.documents[self.active_document];
        let Some(piece) = doc.scene.pieces.iter_mut().find(|p| p.id == last.piece) else { return };
        if piece.mesh.topology_version() != last.topology {
            self.status = "The piece changed; that stroke can't be replayed".into();
            return;
        }
        let paint = paints || piece.mesh.is_painted();
        doc.history.begin_with(format!("Replay {}", kind.label()), piece.id, &piece.mesh, paint);
        let history = &mut doc.history;
        recipe.replay(&mut piece.mesh, &mut |m, chunk| history.touch(m, chunk));
        self.commit_living_stroke(kind, Some(recipe));
        // Keep the stored stroke for another Replay; reopen stays off once
        // something (including this Replay) has landed after the original.
        self.status = format!("Replayed {} stroke", kind.label());
    }

    /// Take the last stroke back and reopen its path as an editable curve
    /// with the same brush, a Curve Move curve, or a tube (Edit > Last
    /// stroke). The path is projected with the camera it was drawn with, so
    /// turning the view since doesn't matter.
    pub fn reopen_last_stroke(&mut self, what: LastStrokeAs) {
        if !self.can_reopen_last_stroke() {
            self.status =
                "Only the last freehand stroke can be reopened, right after you make it (before anything else changes)"
                    .into();
            return;
        }
        let Some(last) = self.last_stroke.take() else { return };
        self.cancel_curve();
        self.cancel_tube();
        self.undo_scene();
        match what {
            LastStrokeAs::Curve | LastStrokeAs::CurveMove => {
                let kind = if what == LastStrokeAs::CurveMove { BrushKind::CurveMove } else { last.kind };
                let Some(points) = self.curve_points(&last.camera, last.size, &last.path, kind) else {
                    self.redo_scene();
                    self.status = "That stroke is too short to make a curve".into();
                    return;
                };
                if what == LastStrokeAs::CurveMove {
                    self.brush_kind = BrushKind::CurveMove;
                }
                let invert = what == LastStrokeAs::Curve && last.invert;
                self.begin_curve_points(kind, invert, points, Some(last.paint_seed));
                if what == LastStrokeAs::Curve {
                    self.status = format!(
                        "{} stroke reopened as a curve: drag its points, then Enter applies it",
                        last.kind.label()
                    );
                }
            }
            LastStrokeAs::Tube => {
                let points: Vec<Vec3> = self
                    .curve_points(&last.camera, last.size, &last.path, last.kind)
                    .map(|ps| ps.into_iter().map(|(p, _)| p).collect())
                    .unwrap_or_default();
                if points.len() < 2 {
                    self.redo_scene();
                    self.status = "That stroke is too short to make a tube".into();
                    return;
                }
                let radius = (self.world_radius(points[0], self.brush_radius_pt) * 0.5).max(1e-3);
                self.open_tube(points, radius, Some(last.piece));
            }
        }
    }

    /// Open an editable curve stroke through `points` on the active piece.
    fn begin_curve_points(
        &mut self,
        kind: BrushKind,
        invert: bool,
        points: Vec<(Vec3, Vec3)>,
        paint_seed: Option<u64>,
    ) {
        let moving = kind == BrushKind::CurveMove;
        let rest = if moving { points.clone() } else { Vec::new() };
        let piece = self.scene.active();
        let mut preview = piece.mesh.clone();
        preview.mark_all_dirty();
        self.curve = Some(CurveEdit {
            piece: piece.id,
            kind,
            invert,
            fade_in: self.curve_fade_in,
            fade_out: self.curve_fade_out,
            world_per_pt: self.world_radius(points[0].0, 1.0),
            pressure: self.stroke_pressure(),
            revision: self.history.revision(),
            topology: piece.mesh.topology_version(),
            weights: vec![(1.0, 1.0); points.len()],
            closed: false,
            selected: None,
            ui_dragging: false,
            undo: Vec::new(),
            redo: Vec::new(),
            settled: CurveShape {
                points: points.clone(),
                rest: rest.clone(),
                weights: vec![(1.0, 1.0); points.len()],
                closed: false,
                fades: (self.curve_fade_in, self.curve_fade_out),
            },
            points,
            rest,
            preview,
            touched: Vec::new(),
            built: None,
            samples: Vec::new(),
            binding: None,
            living_stroke: None,
            paint_seed: if kind == BrushKind::Paint {
                paint_seed.unwrap_or_else(oxy_sculpt::PaintJitter::fresh_seed)
            } else {
                0
            },
        });
        self.status = if moving {
            "Drag the points to move the model with the curve, click it to add one, Alt+click to remove one; Enter applies it".into()
        } else {
            "Drag the points to adjust the curve, click it to add one, Alt+click to remove one; Enter applies it".into()
        };
    }

    pub(crate) fn begin_living_curve_points(
        &mut self,
        id: u64,
        kind: BrushKind,
        invert: bool,
        points: Vec<(Vec3, Vec3)>,
    ) {
        let piece = self.scene.active();
        let mut preview = piece.mesh.clone();
        preview.mark_all_dirty();
        let shape = CurveShape {
            points: points.clone(),
            rest: Vec::new(),
            weights: vec![(1.0, 1.0); points.len()],
            closed: false,
            fades: (0.0, 0.0),
        };
        self.curve = Some(CurveEdit {
            piece: piece.id,
            kind,
            invert,
            fade_in: 0.0,
            fade_out: 0.0,
            world_per_pt: self.world_radius(points[0].0, 1.0),
            pressure: 1.0,
            revision: self.history.revision(),
            topology: piece.mesh.topology_version(),
            weights: vec![(1.0, 1.0); points.len()],
            closed: false,
            selected: Some(0),
            ui_dragging: false,
            undo: Vec::new(),
            redo: Vec::new(),
            settled: shape,
            points,
            rest: Vec::new(),
            preview,
            touched: Vec::new(),
            built: None,
            samples: Vec::new(),
            binding: None,
            living_stroke: Some(id),
            paint_seed: 0,
        });
        self.status =
            "Drag points to reshape the stroke, click curve to add one, Alt+click to remove. Esc cancels.".into();
    }

    /// A primary press while a curve is open: grab a control point, add
    /// one on the curve, remove one (Alt), or otherwise apply the curve
    /// and let the press do what it normally does. True if handled.
    fn curve_pointer_down(&mut self, p: Vec2) -> bool {
        let Some(c) = &self.curve else { return false };
        let size = self.canvas_size();
        let local = self.canvas_local(p);
        let reach = 10.0 * self.pixels_per_point.max(0.5);
        let projected: Vec<Option<Vec2>> = c.points.iter().map(|(q, _)| self.camera.project(*q, size)).collect();
        let handle = projected
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.map(|s| (i, s.distance(local))))
            .filter(|(_, d)| *d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        if let Some(i) = handle {
            let min = if c.closed { 3 } else { 2 };
            if self.active_modifiers().alt {
                let c = self.curve.as_mut().expect("open");
                if c.points.len() > min {
                    let living_id = c.living_stroke;
                    c.points.remove(i);
                    if i < c.rest.len() {
                        c.rest.remove(i);
                    }
                    c.weights.remove(i);
                    c.selected = match c.selected {
                        Some(s) if s == i => None,
                        Some(s) if s > i => Some(s - 1),
                        s => s,
                    };
                    if let Some(id) = living_id {
                        self.update_curve();
                        if let Some(c) = &self.curve {
                            let samples = c.samples.clone();
                            self.living_resculpt_path(id, &samples, false);
                        }
                    }
                } else {
                    self.status = if c.closed {
                        "A closed curve needs at least three points".into()
                    } else {
                        "A curve needs at least two points".into()
                    };
                }
            } else {
                self.curve.as_mut().expect("open").selected = Some(i);
                self.drag = Drag::CurveHandle { index: i };
            }
            return true;
        }
        // On the curve between two points: insert one there and drag it.
        let samples = curve_points(&c.points, c.closed, c.world_per_pt * 2.0);
        let near = samples
            .iter()
            .filter_map(|(q, _, _, u)| self.camera.project(*q, size).map(|s| (s.distance(local), *u)))
            .filter(|(d, _)| *d <= reach * 0.8)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, u)) = near
            && c.kind == BrushKind::CurveMove
        {
            // Split the curve where it was clicked: the new point sits on
            // both the moved curve and the rest curve, so nothing jumps.
            let c = self.curve.as_mut().expect("open");
            let n = c.points.len();
            let seg = u.floor().max(0.0) as usize;
            let at = if c.closed { (seg + 1).min(n) } else { (seg + 1).min(n - 1) };
            let w = c.weight_at(u);
            let now = curve_point_at(&c.points, c.closed, u);
            let then = curve_point_at(&c.rest, c.closed, u);
            c.points.insert(at, now);
            c.rest.insert(at, then);
            c.weights.insert(at, w);
            c.selected = Some(at);
            self.drag = Drag::CurveHandle { index: at };
            return true;
        }
        if let Some((_, u)) = near {
            let (o, d) = self.camera.ray(local, size);
            if let Some(hit) = self.scene.try_active().and_then(|piece| piece.mesh.raycast(o, d)) {
                let c = self.curve.as_mut().expect("open");
                let n = c.points.len();
                let seg = u.floor().max(0.0) as usize;
                let at = if c.closed { (seg + 1).min(n) } else { (seg + 1).min(n - 1) };
                let w = c.weight_at(u);
                c.points.insert(at, (hit.point, facing(hit.normal, d)));
                c.weights.insert(at, w);
                c.selected = Some(at);
                self.drag = Drag::CurveHandle { index: at };
                return true;
            }
        }
        // A press on the model starts the next stroke, so this curve is
        // done. Elsewhere (orbit, pan, the view strip) it stays open.
        let (o, d) = self.camera.ray(local, size);
        if self.scene.active().visible && self.scene.active().mesh.raycast(o, d).is_some() {
            self.accept_curve();
        }
        false
    }

    /// While a freehand stroke may turn into a curve: how long the pointer
    /// has been still, as a fraction of the hold time (for the cursor).
    pub fn hold_progress(&self, now: std::time::Instant) -> Option<f32> {
        match &self.drag {
            Drag::Stroke { hold: Some(h), .. } if self.hold_to_curve && self.hold_reaches(h) => {
                Some(now.saturating_duration_since(h.still_since).as_secs_f32() / HOLD_TO_CURVE.as_secs_f32())
            }
            _ => None,
        }
    }

    /// A press-and-hold without drawing anything isn't a curve.
    fn hold_reaches(&self, h: &HoldWatch) -> bool {
        let reach = 12.0 * self.pixels_per_point.max(0.5);
        h.path.iter().any(|q| q.distance(h.path[0]) > reach)
    }

    /// Called every frame: when the pointer has been held still long enough
    /// during a freehand stroke, take the stroke back and turn its path into
    /// an editable curve; the press now drags the curve's end, so moving on
    /// extends and reshapes it. True if it did.
    pub fn tick_hold(&mut self, now: std::time::Instant) -> bool {
        let Drag::Stroke { hold: Some(h), .. } = &self.drag else { return false };
        if !self.hold_to_curve || now.saturating_duration_since(h.still_since) < HOLD_TO_CURVE || !self.hold_reaches(h)
        {
            return false;
        }
        let Drag::Stroke { mut stroke, hold: Some(h), .. } = std::mem::replace(&mut self.drag, Drag::None) else {
            unreachable!("checked above")
        };
        let mut h = *h;
        if self.hold_to_curve_ask {
            // Ask first; the stroke stays as drawn until the answer. Keep
            // what was drawn so answering "no" can still record a recipe.
            self.finish_stroke_dab(&mut stroke);
            h.recipe = stroke.take_recipe();
            self.hold_offer = Some(h);
            self.status = "Edit this stroke as a curve? Enter: yes, Esc: no".into();
            return true;
        }
        let doc = &mut self.documents[self.active_document];
        doc.history.revert_pending(&mut doc.scene);
        self.begin_curve(h.kind, h.invert, &h.path, Some(h.paint_seed));
        if let Some(c) = &self.curve {
            self.drag = Drag::CurveHandle { index: c.points.len() - 1 };
            self.status = "Curve: keep moving to extend it, release, then drag its points; Enter applies it".into();
            true
        } else {
            false
        }
    }

    /// Answer the "edit this stroke as a curve?" question: yes takes the
    /// stroke back and opens it as a curve; no keeps it as drawn (one undo
    /// step, as usual).
    pub fn answer_hold_offer(&mut self, yes: bool) {
        let doc = &mut self.documents[self.active_document];
        let Some(h) = doc.hold_offer.take() else { return };
        if yes {
            doc.history.revert_pending(&mut doc.scene);
            self.begin_curve(h.kind, h.invert, &h.path, Some(h.paint_seed));
        } else {
            let kind = h.kind;
            self.commit_living_stroke(kind, h.recipe);
            self.status = format!("Kept the {} stroke", kind.label());
        }
    }

    fn new_curve_stroke(&self, kind: BrushKind, invert: bool, radius: f32, seed: u64) -> Stroke {
        self.new_stroke_seeded(kind, invert, radius, 0.0, Some(seed), None)
            .with_curve_tiling()
            .with_rotate_jitter_seed(if self.alpha_rotate_jitter_deg > 0.0 { seed } else { 0 })
    }

    /// Rebuild the curve preview if anything it depends on changed, or
    /// drop it if the piece changed underneath. Called every frame.
    pub fn update_curve(&mut self) {
        {
            let doc = &mut self.documents[self.active_document];
            let Some(c) = &doc.curve else { return };
            let Some(piece) = doc.scene.pieces.iter().find(|p| p.id == c.piece) else {
                doc.curve = None;
                return;
            };
            if doc.scene.try_active().map(|p| p.id) != Some(c.piece)
                || piece.mesh.topology_version() != c.topology
                || (c.living_stroke.is_none() && doc.history.revision() != c.revision)
            {
                doc.curve = None;
                self.status = "Curve stroke discarded: the model changed".into();
                return;
            }
        }
        let (c_piece, c_kind, c_invert, c_world_per_pt, paint_seed) = {
            let c = self.documents[self.active_document].curve.as_ref().unwrap();
            (c.piece, c.kind, c.invert, c.world_per_pt, c.paint_seed)
        };
        let radius = self.brush_radius_pt * c_world_per_pt;
        let mut stroke = self.new_curve_stroke(c_kind, c_invert, radius, paint_seed);
        let settings = *stroke.settings();
        let paint = (c_kind == BrushKind::Paint).then(|| (self.paint_color, self.paint_jitter(c_kind)));
        let dragging = matches!(self.drag, Drag::CurveHandle { .. });
        let doc = &mut self.documents[self.active_document];
        let c = doc.curve.as_mut().expect("checked");
        // A finished edit (not mid-drag) becomes a curve undo step.
        let shape = c.shape();
        if shape != c.settled && !dragging && !c.ui_dragging {
            c.undo.push(std::mem::replace(&mut c.settled, shape.clone()));
            c.redo.clear();
        }
        let piece = doc.scene.pieces.iter().find(|p| p.id == c_piece).expect("checked");
        if let Some(id) = c.living_stroke {
            let key = CurveKey { shape, settings, paint, alpha: None };
            if c.built.as_ref() == Some(&key) {
                return;
            }
            let real = &piece.mesh;
            let probe = radius.max(c.world_per_pt * 4.0) * 2.0;
            let closed = c.closed && c.points.len() >= 3;
            let samples: Vec<(StrokeSample, f32, f32)> = curve_points(&c.points, closed, (radius * 0.05).max(1e-5))
                .into_iter()
                .filter_map(|(q, n, t, u)| {
                    let hit = real.raycast(q + n * probe, -n).or_else(|| real.raycast(q - n * probe, n))?;
                    let fade = if closed { 1.0 } else { curve_fade(t, c.fade_in, c.fade_out) };
                    let (size, strength) = c.weight_at(u);
                    let sample =
                        StrokeSample { position: hit.point, normal: facing(hit.normal, -n), pressure: c.pressure };
                    Some((sample, size, strength * fade))
                })
                .collect();
            c.samples = samples;
            c.built = Some(key);

            let samples = c.samples.clone();
            self.living_resculpt_path(id, &samples, dragging);
            return;
        }
        if c_kind == BrushKind::CurveMove {
            self.update_curve_move();
            return;
        }
        let key = CurveKey { shape, settings, paint, alpha: stroke.alpha().cloned() };
        if c.built.as_ref() == Some(&key) {
            return;
        }
        // The samples: the curve, snapped to the surface along its normals.
        let real = &piece.mesh;
        let probe = radius.max(c.world_per_pt * 4.0) * 2.0;
        let closed = c.closed && c.points.len() >= 3;
        let samples: Vec<(StrokeSample, f32, f32)> = curve_points(&c.points, closed, (radius * 0.05).max(1e-5))
            .into_iter()
            .filter_map(|(q, n, t, u)| {
                let hit = real.raycast(q + n * probe, -n).or_else(|| real.raycast(q - n * probe, n))?;
                let fade = if closed { 1.0 } else { curve_fade(t, c.fade_in, c.fade_out) };
                let (size, strength) = c.weight_at(u);
                let sample = StrokeSample { position: hit.point, normal: facing(hit.normal, -n), pressure: c.pressure };
                Some((sample, size, strength * fade))
            })
            .collect();
        c.samples = samples;
        // Back to the untouched piece, then apply the stroke again.
        for &chunk in &c.touched {
            let r = real.chunks[chunk as usize].vertices.clone();
            let r = r.start as usize..r.end as usize;
            c.preview.positions[r.clone()].copy_from_slice(&real.positions[r.clone()]);
            c.preview.mask[r.clone()].copy_from_slice(&real.mask[r.clone()]);
            if c.preview.color.len() == real.color.len() {
                c.preview.color[r.clone()].copy_from_slice(&real.color[r]);
            }
        }
        if c.preview.color.len() != real.color.len() {
            c.preview.color = real.color.clone();
        }
        let restored = std::mem::take(&mut c.touched);
        c.preview.update_chunks(&restored);

        let mut touched = vec![false; c.preview.chunks.len()];
        for &(s, size, strength) in &c.samples {
            stroke.set_modulation(size, strength);
            stroke.add_sample(&mut c.preview, s, &mut |_, chunk| touched[chunk as usize] = true);
        }
        stroke.finish(&mut c.preview, &mut |_, chunk| touched[chunk as usize] = true);
        c.touched = touched.iter().enumerate().filter(|(_, t)| **t).map(|(i, _)| i as u32).collect();
        c.built = Some(key);
    }

    /// Curve Move: tie the mesh to the rest curve (again, if the curve's
    /// reach or shape at rest changed), then move it with the curve.
    fn update_curve_move(&mut self) {
        use oxy_sculpt::wire::{BindSettings, Binding, WireCurve, sample_curve};
        let center = self.symmetry_center();
        let symmetry = self.symmetry;
        let falloff = self.falloff;
        let strength = self.strength(BrushKind::CurveMove);
        let radius = self.brush_radius_pt * self.curve_world_per_pt();
        let pressure_curves = self.pressure_curves(BrushKind::CurveMove);
        let doc = &mut self.documents[self.active_document];
        let Some(c) = doc.curve.as_mut() else { return };
        let Some(piece) = doc.scene.pieces.iter().find(|p| p.id == c.piece) else { return };
        let real = &piece.mesh;
        let closed = c.closed && c.points.len() >= 3;
        let per = move_samples_per_segment(&c.rest, radius);
        let transforms = symmetry.transforms();
        let mirror = |m: &glam::Mat3, p: Vec3| center + *m * (p - center);
        let key = MoveBindKey {
            rest: c.rest.clone(),
            weights: c.weights.clone(),
            closed,
            radius,
            strength,
            falloff,
            symmetry,
            center,
        };
        if c.binding.as_ref().is_none_or(|(k, _, _)| *k != key) {
            let rest_pts: Vec<Vec3> = c.rest.iter().map(|p| p.0).collect();
            let samples = sample_curve(&rest_pts, closed, per);
            let up = c.rest.first().map_or(Vec3::Y, |p| p.1);
            let rests: Vec<WireCurve> = transforms
                .iter()
                .map(|m| WireCurve::rest(samples.iter().map(|p| mirror(m, *p)).collect(), *m * up))
                .collect();
            let (radii, strengths): (Vec<f32>, Vec<f32>) = (0..samples.len())
                .map(|i| {
                    let (size, st) = c.weight_at(i as f32 / per as f32);
                    (radius * size, strength * st)
                })
                .unzip();
            let binding = Binding::bind(real, &rests, &radii, &strengths, BindSettings { falloff, use_mask: true });
            c.binding = Some((key, binding, rests));
            c.built = None;
        }
        let built = CurveKey {
            shape: c.shape(),
            paint: None,
            alpha: None,
            settings: BrushSettings {
                kind: BrushKind::CurveMove,
                radius,
                strength,
                falloff,
                pressure_curves,
                ..Default::default()
            },
        };
        if c.built.as_ref() == Some(&built) {
            return;
        }
        let (_, binding, rests) = c.binding.as_ref().expect("bound above");
        let now: Vec<Vec3> = c.points.iter().map(|p| p.0).collect();
        let samples = sample_curve(&now, closed, per);
        let moved: Vec<WireCurve> = transforms
            .iter()
            .zip(rests)
            .map(|(m, rest)| WireCurve::moved(samples.iter().map(|p| mirror(m, *p)).collect(), rest))
            .collect();
        // An unmoved curve leaves the piece exactly as it is (the frame
        // arithmetic would otherwise add rounding noise).
        let positions = if c.points == c.rest {
            binding.vertices.iter().map(|&v| real.positions[v as usize]).collect()
        } else {
            binding.deform(&real.positions, &moved)
        };
        // Back to the untouched piece where the last preview moved it, then
        // the new positions.
        for &chunk in &c.touched {
            let r = real.chunks[chunk as usize].vertices.clone();
            let r = r.start as usize..r.end as usize;
            c.preview.positions[r.clone()].copy_from_slice(&real.positions[r]);
        }
        for (&v, p) in binding.vertices.iter().zip(positions) {
            c.preview.positions[v as usize] = p;
        }
        let mut chunks = std::mem::take(&mut c.touched);
        chunks.extend_from_slice(&binding.chunks);
        chunks.sort_unstable();
        chunks.dedup();
        c.preview.update_chunks(&chunks);
        c.touched = binding.chunks.clone();
        c.built = Some(built);
    }

    /// Apply the curve stroke to the piece, as one undo step.
    pub fn accept_curve(&mut self) {
        if let Some(c) = &self.curve
            && let Some(living_id) = c.living_stroke
        {
            self.accept_living_curve(living_id);
            return;
        }
        self.update_curve();
        if self.curve.as_ref().is_some_and(|c| c.kind == BrushKind::CurveMove) {
            self.accept_curve_move();
            return;
        }
        let Some(c) = self.curve.take() else { return };
        let radius = self.brush_radius_pt * c.world_per_pt;
        let mut stroke = self.new_curve_stroke(c.kind, c.invert, radius, c.paint_seed);
        if c.kind == BrushKind::Paint {
            self.reveal_vertex_color();
        }
        let doc = &mut self.documents[self.active_document];
        let Some(piece) = doc.scene.pieces.iter_mut().find(|p| p.id == c.piece) else { return };
        let paint = c.kind == BrushKind::Paint || piece.mesh.is_painted();
        doc.history.begin_with(c.kind.label(), piece.id, &piece.mesh, paint);
        let history = &mut doc.history;
        for &(s, size, strength) in &c.samples {
            stroke.set_modulation(size, strength);
            stroke.add_sample(&mut piece.mesh, s, &mut |m, chunk| history.touch(m, chunk));
        }
        stroke.finish(&mut piece.mesh, &mut |m, chunk| history.touch(m, chunk));
        let recipe = stroke.take_recipe();
        self.commit_living_stroke(c.kind, recipe);
        self.status = format!("Applied curve stroke ({})", c.kind.label());
    }

    /// Apply a Curve Move: the piece takes the previewed positions, as one
    /// undo step.
    fn accept_curve_move(&mut self) {
        let Some(c) = self.curve.take() else { return };
        let Some((_, binding, _)) = &c.binding else { return };
        if c.points == c.rest || binding.is_empty() {
            self.status = "Curve Move: nothing moved".into();
            return;
        }
        let doc = &mut self.documents[self.active_document];
        let Some(piece) = doc.scene.pieces.iter_mut().find(|p| p.id == c.piece) else { return };
        doc.history.begin_with(BrushKind::CurveMove.label(), piece.id, &piece.mesh, false);
        for &chunk in &binding.chunks {
            doc.history.touch(&piece.mesh, chunk);
        }
        for &v in &binding.vertices {
            piece.mesh.positions[v as usize] = c.preview.positions[v as usize];
        }
        piece.mesh.update_after_move(&binding.vertices);
        self.history.commit();
        self.status = "Applied Curve Move".into();
    }

    /// World units per logical point of the open curve (1 when none).
    pub fn curve_world_per_pt(&self) -> f32 {
        self.curve.as_ref().map_or(1.0, |c| c.world_per_pt)
    }

    /// Undo the last edit of the open curve (moved, added or removed points,
    /// size, strength, fades, closing). True if a curve is open.
    pub fn curve_undo(&mut self) -> bool {
        self.curve_step(true)
    }

    /// Redo an edit of the open curve. True if a curve is open.
    pub fn curve_redo(&mut self) -> bool {
        self.curve_step(false)
    }

    fn curve_step(&mut self, back: bool) -> bool {
        let Some(c) = &mut self.curve else { return false };
        let current = c.shape();
        if current != c.settled {
            c.undo.push(std::mem::replace(&mut c.settled, current));
            c.redo.clear();
        }
        let (from, to) = if back { (&mut c.undo, &mut c.redo) } else { (&mut c.redo, &mut c.undo) };
        match from.pop() {
            Some(shape) => {
                to.push(std::mem::replace(&mut c.settled, shape.clone()));
                c.set_shape(shape);
                self.status = if back { "Undid a curve edit".into() } else { "Redid a curve edit".into() };
            }
            None => {
                self.status = if back {
                    "Nothing to undo in this curve (Esc cancels it)".into()
                } else {
                    "Nothing to redo".into()
                };
            }
        }
        true
    }

    /// The screen radius (physical px) of the brush at control point `i`.
    pub fn curve_point_radius_px(&self, i: usize) -> Option<f32> {
        let c = self.curve.as_ref()?;
        let (q, _) = *c.points.get(i)?;
        let r = self.brush_radius_pt * c.world_per_pt * c.weights.get(i).map_or(1.0, |w| w.0);
        let size = self.canvas_size();
        let a = self.camera.project(q, size)?;
        let b = self.camera.project(q + self.camera.up() * r, size)?;
        Some(a.distance(b))
    }

    /// Discard the curve stroke; the piece is unchanged.
    pub fn cancel_curve(&mut self) {
        if let Some(c) = self.curve.take() {
            if c.living_stroke.is_some() {
                self.living_cancel_edit();
                return;
            }
            self.status = "Curve stroke cancelled".into();
        }
    }

    /// Start a mask extract: show the shell built from the active piece's
    /// mask as a preview. Nothing is added to the scene until
    /// [`Self::accept_extract`]; thickness and smoothing (`extract_thickness`,
    /// `extract_smooth`) update the preview live.
    pub fn begin_extract(&mut self) {
        if !self.need_piece() {
            return;
        }
        if self.job_blocks_active() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        self.pointer_up();
        let source = self.scene.active().id;
        if let Some(mesh) = self.build_extract(source) {
            self.extract_preview = Some(ExtractPreview {
                source,
                mesh,
                thickness: self.extract_thickness,
                smooth: self.extract_smooth,
                revision: self.history.revision(),
            });
            self.status = "Adjust thickness and smoothing, then Accept (Esc cancels)".into();
        }
    }

    /// The extract shell for piece `source`, or `None` (with a status message).
    fn build_extract(&mut self, source: u64) -> Option<Mesh> {
        let src = self.scene.pieces.iter().find(|p| p.id == source)?;
        if !src.mesh.mask.iter().any(|&m| m > 0.05) {
            self.status = "Nothing to extract: paint a mask on the mesh first".into();
            return None;
        }
        let Some(data) = src.mesh.extract_mask(self.extract_thickness, self.extract_smooth) else {
            self.status = "Masked area is too small or faint to extract".into();
            return None;
        };
        Some(Mesh::from_data(data))
    }

    /// Keep the extract preview in step with its settings and the source:
    /// rebuild it when thickness, smoothing or the mask changed, and drop it
    /// when the source piece is gone or no longer active. Called every frame.
    pub fn update_extract_preview(&mut self) {
        let Some(p) = &self.extract_preview else { return };
        if self.scene.try_active().map(|a| a.id) != Some(p.source) {
            self.extract_preview = None;
            self.status = "Extract cancelled: another piece was selected".into();
            return;
        }
        let revision = self.history.revision();
        if p.thickness == self.extract_thickness && p.smooth == self.extract_smooth && p.revision == revision {
            return;
        }
        let source = p.source;
        match self.build_extract(source) {
            Some(mesh) => {
                self.extract_preview = Some(ExtractPreview {
                    source,
                    mesh,
                    thickness: self.extract_thickness,
                    smooth: self.extract_smooth,
                    revision,
                });
            }
            None => self.extract_preview = None,
        }
    }

    /// Add the previewed extract to the scene as a new piece (one undo step).
    pub fn accept_extract(&mut self) {
        self.update_extract_preview();
        let Some(p) = self.extract_preview.take() else { return };
        let Some(src) = self.scene.pieces.iter().find(|q| q.id == p.source) else { return };
        let name = self.scene.unique_name(&format!("{} extract", src.name));
        // A shell taken from one side keeps mirroring with its source.
        let symmetry_center = src.symmetry_center;
        self.add_piece(Piece { symmetry_center, ..Piece::new(name.clone(), p.mesh) }, "Extract mask");
        self.status = format!("Extracted mask as {name}");
    }

    /// Discard the extract preview; the scene is unchanged.
    pub fn cancel_extract(&mut self) {
        if self.extract_preview.take().is_some() {
            self.status = "Extract cancelled".into();
        }
    }

    /// Whether the current preview should show polygon edges even when the
    /// global wireframe is off (Add Primitive / Insert Primitive — [#568]).
    pub fn preview_forces_wireframe(&self) -> bool {
        self.primitive_edit.is_some() || self.insert_preview.is_some()
    }

    /// The mesh to draw as a preview (an inserted primitive, a mask extract
    /// or a curve stroke), if any.
    pub fn preview_mesh_mut(&mut self) -> Option<&mut Mesh> {
        if self.cloth_piece().is_some() {
            return self.cloth_preview();
        }
        if self.oxymorph_comparison().is_none() && self.oxymorph_preview_pair().is_some() {
            return self.oxymorph_preview_mesh_mut();
        }
        if self.finishing_stamp_piece().is_some() {
            return self.finishing_stamp.as_mut().map(|p| &mut p.mesh);
        }
        if self.scene_stamp_preview_piece().is_some() {
            let Drag::Deferred { scene_stamp: Some(stamp), .. } = &mut self.drag else { unreachable!() };
            return stamp.preview();
        }
        let active = self.active_document;
        let doc = &self.documents[active];
        let others = self.tube.is_some()
            || doc.spheres.is_some()
            || doc.primitive_edit.is_some()
            || doc.insert_preview.is_some()
            || doc.extract_preview.is_some()
            || doc.curve.as_ref().is_some_and(|c| c.living_stroke.is_none());
        if !others {
            if self.poly_smooth_piece().is_some() {
                return self.poly_smooth_mesh_mut();
            }
            return self.plugin_preview_mut().map(|(_, m)| m);
        }
        if self.tube.is_some() {
            return self.tube.as_mut().map(|t| &mut t.preview);
        }
        if self.spheres.is_some() {
            return self.spheres.as_mut().map(|e| &mut e.preview);
        }
        let doc = &mut self.documents[active];
        if let Some(p) = &mut doc.primitive_edit {
            return Some(&mut p.preview);
        }
        match (&mut doc.insert_preview, &mut doc.extract_preview, &mut doc.curve) {
            (Some(m), _, _) => Some(m),
            (None, Some(p), _) => Some(&mut p.mesh),
            (None, None, Some(c)) if c.living_stroke.is_none() => Some(&mut c.preview),
            _ => None,
        }
    }

    fn scene_stamp_preview_piece(&self) -> Option<u64> {
        let Drag::Deferred { scene_stamp: Some(stamp), .. } = &self.drag else { return None };
        let piece = self.scene.try_active()?;
        (stamp.has_preview() && piece.id == stamp.piece && stamp.matches(&piece.mesh, self.history.revision()))
            .then_some(piece.id)
    }

    fn finishing_stamp_piece(&self) -> Option<u64> {
        let preview = self.finishing_stamp.as_ref()?;
        let piece = self.scene.try_active()?;
        (preview.doc == self.id
            && preview.piece == piece.id
            && preview.mesh.topology_version() == piece.mesh.topology_version())
        .then_some(piece.id)
    }

    /// The piece replaced by a preview that keeps the piece's material.
    pub fn preview_in_place(&self) -> Option<u64> {
        if let Some(piece) = self.cloth_piece() {
            return Some(piece);
        }
        if self.oxymorph_comparison().is_none()
            && let Some([source, _]) = self.oxymorph_preview_pair()
        {
            return Some(source);
        }
        if let Some(piece) = self.finishing_stamp_piece().or_else(|| self.scene_stamp_preview_piece()) {
            return Some(piece);
        }
        if self.tube.is_some() || self.spheres.is_some() || self.primitive_edit.is_some() {
            return None;
        }
        if let Some(c) = &self.curve
            && c.living_stroke.is_none()
        {
            return Some(c.piece);
        }
        if self.insert_preview.is_some() || self.extract_preview.is_some() {
            return None;
        }
        if let Some(id) = self.poly_smooth_piece() {
            return Some(id);
        }
        self.wasm_plugins.iter().find_map(|p| {
            p.preview.as_ref().filter(|pv| pv.doc_id == self.id && pv.mesh.is_some()).and_then(|pv| pv.piece)
        })
    }

    /// The floor grid fitted under the visible pieces.
    /// The light markers shown while the Lights window is open: which
    /// handle, and where it is in physical pixels (window coordinates).
    /// Off-screen markers are pulled to the viewport's edge.
    pub fn light_handles(&self) -> Vec<(LightHandle, Vec2)> {
        if !(self.show_lights && self.view.lighting.enabled) {
            return Vec::new();
        }
        let (scene, cam) = self.light_frames();
        let size = self.canvas_size();
        let origin = Vec2::new(self.canvas[0], self.canvas[1]);
        let margin = 12.0 * self.pixels_per_point.max(0.5);
        let place = |w: Vec3| {
            self.camera.project(w, size).map(|s| s.clamp(Vec2::splat(margin), size - Vec2::splat(margin)) + origin)
        };
        let mut out = Vec::new();
        for (i, light) in self.view.lighting.lights.iter().enumerate() {
            if !light.on {
                continue;
            }
            if let Some(p) = place(light.marker(&scene, &cam)) {
                out.push((LightHandle::Light(i), p));
            }
            if matches!(light.kind, oxy_render::lighting::LightKind::Spot | oxy_render::lighting::LightKind::Area)
                && let Some(p) = place(light.world_aim(&scene, &cam))
            {
                out.push((LightHandle::Aim(i), p));
            }
        }
        out
    }

    /// The light marker under `p` (physical pixels), if any.
    fn light_handle_at(&self, p: Vec2) -> Option<LightHandle> {
        let reach = 12.0 * self.pixels_per_point.max(0.5);
        self.light_handles()
            .into_iter()
            .filter(|(_, q)| q.distance(p) <= reach)
            .min_by(|a, b| a.1.distance(p).total_cmp(&b.1.distance(p)))
            .map(|(h, _)| h)
    }

    /// Move a light's marker to follow the pointer (physical pixels).
    fn drag_light_handle(&mut self, handle: LightHandle, pos: Vec2) {
        use oxy_render::lighting::LightKind;
        let (scene, cam) = self.light_frames();
        let (o, d) = self.camera.ray(self.canvas_local(pos), self.canvas_size());
        let forward = self.camera.forward();
        // The point under the pointer on the view plane through `at`.
        let on_plane = |at: Vec3| {
            let denom = d.dot(forward);
            if denom.abs() < 1e-6 {
                return None;
            }
            let t = (at - o).dot(forward) / denom;
            (t > 0.0).then(|| o + d * t)
        };
        let (LightHandle::Light(i) | LightHandle::Aim(i)) = handle;
        let light = &mut self.view.lighting.lights[i];
        match (handle, light.kind) {
            (LightHandle::Light(_), LightKind::Sun) => {
                // The dot moves on a sphere around the scene; the sun shines
                // from the middle toward it.
                let r = light.marker(&scene, &cam).distance(scene.center);
                let oc = o - scene.center;
                let b = oc.dot(d);
                let disc = b * b - (oc.length_squared() - r * r);
                let hit = if disc >= 0.0 { o + d * (-b - disc.sqrt()) } else { o + d * (-b) };
                light.set_sun_direction((hit - scene.center).normalize_or(Vec3::Y), &cam);
            }
            (LightHandle::Light(_), _) => {
                if let Some(p) = on_plane(light.world_position(&scene, &cam)) {
                    light.set_world_position(p, &scene, &cam);
                }
            }
            (LightHandle::Aim(_), _) => {
                if let Some(p) = on_plane(light.world_aim(&scene, &cam)) {
                    light.set_world_aim(p, &scene, &cam);
                }
            }
        }
    }

    /// What viewport light positions are relative to: the visible scene,
    /// and the camera (for lights that follow the view).
    pub fn light_frames(&self) -> (oxy_render::lighting::SceneFrame, oxy_render::lighting::CameraFrame) {
        let b = self.scene.bounds();
        (
            oxy_render::lighting::SceneFrame::from_bounds(b.min, b.max),
            oxy_render::lighting::CameraFrame::new(self.camera.forward(), self.camera.up()),
        )
    }

    pub fn floor(&self, camera: &Camera) -> Option<oxy_render::FloorGrid> {
        let bounds =
            self.oxymorph_compare_bounds().unwrap_or_else(|| self.scene.bounds().union(&self.plugin_draft_bounds()));
        let (min, max) = if bounds.is_empty() {
            let h = camera.distance.max(1e-3) * 0.25;
            ([-h, 0.0, -h], [h, 0.0, h])
        } else {
            (bounds.min.to_array(), bounds.max.to_array())
        };
        if camera.orthographic {
            oxy_render::FloorGrid::orthographic(min, max, camera.forward())
        } else {
            oxy_render::FloorGrid::fit(min, max)
        }
    }

    pub fn delete_active(&mut self) {
        if self.scene.pieces.is_empty() {
            self.status = "No piece to delete.".into();
            return;
        }
        if self.job_blocks_active() {
            self.status = "Wait for the running operation to finish before deleting this piece".into();
            return;
        }
        if self.scene.pieces.len() < 2 {
            self.status = "Can't delete the only piece".into();
            return;
        }
        self.pointer_up();
        let index = self.scene.active_index();
        let piece = self.scene.pieces.remove(index);
        let piece_id = piece.id;
        self.folded_pieces.remove(&piece_id);
        self.status = format!("Deleted {}", piece.name);
        self.scene.set_active(index.saturating_sub(1));
        // The pieces it copied (surface instances) become ordinary, shown pieces.
        let sources: Vec<u64> = piece.instancers.iter().map(|i| i.source).collect();
        let mut steps = vec![Step::Removed { index, piece: Box::new(piece) }];
        for p in &mut self.scene.pieces {
            if p.parent == Some(piece_id) {
                steps.push(Step::Parent { piece: p.id, previous: p.parent });
                p.parent = None;
            }
        }
        for id in sources {
            if let Some(p) = self.scene.get_mut(id) {
                steps.push(Step::Visible { piece: id, previous: p.visible });
                p.visible = true;
            }
        }
        self.history.record_compound("Delete piece", steps);
    }

    /// Temporarily isolate the active piece and follow selection changes.
    pub fn solo_active(&mut self) {
        if self.scene.is_solo() {
            self.scene.end_solo();
        } else {
            self.scene.start_solo();
        }
    }

    // ---- topology ----

    /// Replace the active piece's mesh with a new topology. Subdivision
    /// levels no longer apply and are removed (undo restores them).
    pub(crate) fn replace_active_mesh(&mut self, label: &str, mesh: Mesh) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        let piece = self.scene.active_mut();
        let id = piece.id;
        let prev = piece.replace_mesh(mesh);
        let prev_levels = piece.multires.take();
        self.history.record_topology(label, id, prev, prev_levels);
    }

    // ---- multiresolution ----

    /// (active level, level count) of the active piece, if it has levels.
    pub fn multires_level(&self) -> Option<(usize, usize)> {
        self.scene.try_active()?.multires.as_ref().map(|m| (m.active(), m.level_count()))
    }

    /// How the active piece's levels are made: its own scheme when it has
    /// levels, otherwise the one new levels would use.
    pub fn level_scheme(&self) -> oxy_mesh::multires::Scheme {
        self.scene.try_active().and_then(|p| p.multires.as_ref().map(|m| m.scheme())).unwrap_or(self.subdivision_scheme)
    }

    /// A new level stack for `piece` with the chosen scheme (quads read
    /// from its own polygons when it has them).
    pub(crate) fn new_level_stack(&self, piece: &oxy_doc::Piece) -> oxy_mesh::multires::Multires {
        let cage = piece.current_cage();
        oxy_mesh::multires::Multires::new_with(&piece.mesh, self.subdivision_scheme, cage.as_ref())
    }

    /// Apply a change to the active piece's level stack, producing a new
    /// mesh, as one undoable step.
    /// A topology change would make these stroke deltas uneditable.
    fn subdivision_would_bake_strokes(&mut self) -> bool {
        let piece = self.scene.active().id;
        if self.living.strokes.iter().any(|stroke| stroke.piece == piece && stroke.listed()) {
            self.status =
                "Subdivision would bake editable strokes. Use Bake all in Strokes for this piece first.".into();
            return true;
        }
        false
    }

    fn multires_op(&mut self, label: &str, result_triangles: usize, change: LevelChange) {
        if !self.need_piece() {
            return;
        }
        use oxy_mesh::multires::Multires;
        if self.job.is_some() {
            self.status = "Another operation is still running".into();
            return;
        }
        self.pointer_up();
        if matches!(change, LevelChange::DeleteHigher | LevelChange::DeleteLower | LevelChange::KeepOnly)
            && self
                .living
                .strokes
                .iter()
                .any(|stroke| stroke.piece == self.scene.active().id && stroke.has_native_level())
            && self.subdivision_would_bake_strokes()
        {
            return;
        }
        let background = result_triangles > self.level_job_triangles;
        let fresh = match &self.scene.active().multires {
            Some(m) if m.is_bound_to(&self.scene.active().mesh) => None,
            // No levels yet (or stale ones): start from the current mesh.
            _ => Some(self.new_level_stack(self.scene.active())),
        };
        self.living_end_drag();
        let piece = self.scene.active();
        let records = if matches!(change, LevelChange::Add { .. } | LevelChange::Set(_)) {
            let stack = fresh.as_ref().or(piece.multires.as_ref()).expect("subdivision stack");
            let Some(records) = self.living.capture_for_subdivision(piece, stack) else {
                self.subdivision_would_bake_strokes();
                return;
            };
            records
        } else {
            Vec::new()
        };
        let strokes = (!records.is_empty()).then(|| (self.history.revision(), piece.mesh.edit_version(), records));
        let piece = self.scene.active_mut();
        let id = piece.id;
        let had_levels = piece.multires.is_some();
        let mut mr = match (piece.multires.take(), fresh) {
            (Some(m), None) => m,
            (_, Some(f)) => f,
            (None, None) => unreachable!("a stack exists or a fresh one was made"),
        };
        // Cheap and needs the mesh: done here. The rest runs without it.
        let prepared = mr.prepare(&piece.mesh);
        let apply = move |mr: &mut Multires, prepared| -> Option<oxy_mesh::MeshData> {
            match change {
                LevelChange::Add { smooth } => {
                    if mr.active() + 1 < mr.level_count() {
                        // Go to the top first; the new level is built from it.
                        let top = mr.level_count() - 1;
                        let data = mr.set_level_prepared(prepared, top);
                        let top_mesh = Mesh::from_data(data);
                        mr.bind(&top_mesh);
                        let prepared = mr.prepare(&top_mesh);
                        Some(mr.add_level_prepared_with(prepared, smooth))
                    } else {
                        Some(mr.add_level_prepared_with(prepared, smooth))
                    }
                }
                LevelChange::Set(target) => Some(mr.set_level_prepared(prepared, target)),
                LevelChange::DeleteHigher => {
                    mr.delete_higher_prepared();
                    None
                }
                LevelChange::DeleteLower => {
                    mr.delete_lower_prepared();
                    None
                }
                LevelChange::KeepOnly => {
                    mr.delete_higher_prepared();
                    mr.delete_lower_prepared();
                    None
                }
            }
        };
        if background {
            // The stack moves into the worker (no copy); the undo copy is made
            // there too. Edits to this piece and saving wait (`job_blocks_active`,
            // `holds_levels`) until the result is applied in `poll_job`.
            let snapshot_needed =
                matches!(change, LevelChange::DeleteHigher | LevelChange::DeleteLower | LevelChange::KeepOnly);
            let current = snapshot_needed.then(|| piece.mesh.clone());
            self.start_job(label.to_string(), Vec::new(), move || {
                let previous = had_levels.then(|| mr.clone());
                let mesh = match apply(&mut mr, prepared) {
                    Some(data) => Mesh::from_data(data),
                    None => current.expect("kept for in-place changes"),
                };
                mr.bind(&mesh);
                let multires = (mr.level_count() > 1).then_some(mr);
                Ok(JobResult::Levels { mesh, multires, previous, strokes })
            });
            if let Some(job) = &mut self.job {
                job.holds_levels = true;
            }
            return;
        }
        let prev_levels = had_levels.then(|| mr.clone());
        let prev_mesh = match apply(&mut mr, prepared) {
            Some(data) => {
                let mesh = Mesh::from_data(data);
                mr.bind(&mesh);
                piece.replace_mesh(mesh)
            }
            None => piece.mesh.clone(),
        };
        let (active, count) = (mr.active(), mr.level_count());
        let tris = piece.mesh.triangle_count();
        piece.multires = if count > 1 { Some(mr) } else { None };
        let doc = &mut self.documents[self.active_document];
        doc.history.record_topology(label, id, prev_mesh, prev_levels);
        if let Some((_, _, records)) = strokes
            && let Some(entry) = doc.history.newest_id()
        {
            doc.living.project_level_strokes(entry, doc.scene.active(), records);
        }
        self.status = format!("{label}: level {} of {count}, {tris} triangles", active + 1);
    }

    /// Whether a running background job is rebuilding the active piece, so
    /// edits to it must wait (they would be overwritten by the result).
    pub fn job_blocks_active(&self) -> bool {
        let Some(job) = &self.job else { return false };
        // An import into an empty scene has nothing active to sculpt until it lands.
        let Some(active) = self.scene.try_active() else { return true };
        job.target == active.id || job.consumed.contains(&active.id)
    }

    pub(crate) fn job_blocks_piece(&self, piece: u64) -> bool {
        self.job.as_ref().is_some_and(|job| job.target == piece || job.consumed.contains(&piece))
    }

    /// Add a subdivision level on top and switch to it.
    pub fn add_level(&mut self) {
        if !self.need_piece() {
            return;
        }
        let next = self.next_level_triangles();
        if self.max_triangles > 0 && next > self.max_triangles {
            self.status = format!(
                "Another level would have {next} triangles (limit {}, raise in Settings or OXYBRUSH_MAX_TRIANGLES)",
                self.max_triangles
            );
            return;
        }
        let smooth = self.subdivision_smooth;
        let label = if smooth { "Add subdivision level" } else { "Add subdivision level (not smoothed)" };
        self.multires_op(label, next, LevelChange::Add { smooth });
    }

    /// Triangles the active piece's next subdivision level would have: four
    /// per triangle with triangle levels; with quad levels two per corner of
    /// each polygon (a quad makes four quads, a triangle three).
    pub fn next_level_triangles(&self) -> usize {
        let Some(piece) = self.scene.try_active() else { return 0 };
        match &piece.multires {
            Some(m) => m.next_level_triangles(),
            None if self.subdivision_scheme == oxy_mesh::multires::Scheme::Loop => piece.mesh.triangle_count() * 4,
            None if !piece.mesh.uvs().is_empty() => {
                oxy_mesh::multires::Multires::first_quad_level_triangles(&piece.mesh, piece.current_cage().as_ref())
            }
            None => {
                let (q, t) = piece.mesh.quad_and_triangle_counts();
                8 * q + 6 * t
            }
        }
    }

    /// Step to another subdivision level (relative: +1 up, −1 down).
    pub fn step_level(&mut self, delta: i32) {
        let Some((active, count)) = self.multires_level() else {
            self.status = "No subdivision levels yet: add one with Ctrl+D".into();
            return;
        };
        let target = (active as i32 + delta).clamp(0, count as i32 - 1) as usize;
        if target == active {
            self.status = format!("Already at level {} of {count}", active + 1);
            return;
        }
        let label = format!("Level {}", target + 1);
        let tris = self.scene.active().multires.as_ref().map_or(0, |m| m.triangle_count(target));
        self.multires_op(&label, tris, LevelChange::Set(target));
    }

    pub fn delete_higher_levels(&mut self) {
        if self.multires_level().is_none_or(|(a, c)| a + 1 == c) {
            self.status = "No higher levels to delete".into();
            return;
        }
        self.multires_op("Delete higher levels", 0, LevelChange::DeleteHigher);
    }

    pub fn delete_lower_levels(&mut self) {
        if self.multires_level().is_none_or(|(a, _)| a == 0) {
            self.status = "No lower levels to delete".into();
            return;
        }
        self.multires_op("Delete lower levels", 0, LevelChange::DeleteLower);
    }

    /// Keep the level being shown as the piece's mesh and remove the other
    /// subdivision levels (one undo step), so tools that change the
    /// triangles, such as dynamic detail, can work on it.
    pub fn keep_level_only(&mut self) {
        if self.multires_level().is_none() {
            self.status = "This piece has no subdivision levels".into();
            return;
        }
        self.multires_op("Keep this level only", 0, LevelChange::KeepOnly);
        if self.multires_level().is_none() {
            self.status = format!("{}: no levels now, so dynamic detail can work on it", self.status);
        }
    }

    /// Whether Rebuild lower level can run on the active piece (RFC 0036).
    pub fn can_rebuild_lower_level(&self) -> bool {
        let Some(piece) = self.scene.try_active() else {
            return false;
        };
        if !piece.mesh.uvs().is_empty() {
            return false;
        }
        if let Some(stack) = piece.multires.as_ref().filter(|m| m.is_bound_to(&piece.mesh)) {
            return stack.can_rebuild_lower_level();
        }
        let (q, t) = piece.mesh.quad_and_triangle_counts();
        t == 0 && q > 0
    }

    /// Recover one Catmull–Clark coarse level beneath the piece's lowest level
    /// ([RFC 0036](../../../docs/rfcs/0036-rebuild-lower-subdivision-level.md)).
    pub fn rebuild_lower_level(&mut self) {
        if !self.need_piece() {
            return;
        }
        if self.job.is_some() {
            self.status = "Another operation is still running".into();
            return;
        }
        self.pointer_up();
        self.living_end_drag();
        if self.subdivision_would_bake_strokes() {
            return;
        }
        let piece = self.scene.active();
        let stack = piece.multires.as_ref().filter(|m| m.is_bound_to(&piece.mesh));
        if stack.is_none()
            && piece.cage.as_ref().is_some_and(|cage| !cage.creases.is_empty())
            && piece.current_cage().is_some()
        {
            self.status = oxy_mesh::unsubdivide::RebuildError::UnsupportedAttributes.message().into();
            return;
        }
        let largest = stack.map_or(piece.mesh.triangle_count(), |m| m.triangle_count(m.level_count() - 1));
        let stack = stack.cloned();
        let work = move |mesh: &Mesh| match stack {
            Some(stack) => stack.rebuild_lower_level(mesh),
            None => oxy_mesh::unsubdivide::rebuild_lower_level(mesh),
        };
        let label = "Rebuild lower level";
        if largest > self.level_job_triangles {
            let mesh = piece.mesh.clone();
            let revision = self.history.revision();
            self.start_job(label.into(), Vec::new(), move || {
                let (source_topology, source_edits, source_faces) =
                    (mesh.topology_version(), mesh.edit_version(), mesh.face_version());
                let (mesh, multires) = work(&mesh).map_err(|e| e.message().to_string())?;
                Ok(JobResult::RebuiltLower { mesh, multires, revision, source_topology, source_edits, source_faces })
            });
            return;
        }
        self.status = match work(&piece.mesh) {
            Ok((mesh, multires)) => {
                let index = self.scene.active_index();
                Self::install_rebuilt_lower(self.active_doc_mut(), index, label, mesh, multires)
            }
            Err(e) => e.message().into(),
        };
    }

    fn install_rebuilt_lower(
        doc: &mut Document,
        index: usize,
        label: &str,
        mesh: Mesh,
        multires: oxy_mesh::multires::Multires,
    ) -> String {
        let piece = &mut doc.scene.pieces[index];
        let (active, count, triangles) = (multires.active() + 1, multires.level_count(), mesh.triangle_count());
        let prev_mesh = piece.replace_mesh(mesh);
        let prev_levels = piece.multires.replace(multires);
        doc.history.record_topology(label, piece.id, prev_mesh, prev_levels);
        format!("{label}: level {active} of {count}, {triangles} triangles")
    }

    /// Subdivide the active piece once, as a plain mesh (no levels), with
    /// the chosen kind (quads or triangles): `smooth` rounds it with the
    /// smoothing rules, otherwise faces are split in place and the shape
    /// stays exactly as it is.
    pub fn subdivide(&mut self, smooth: bool) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        if self.subdivision_would_bake_strokes() {
            return;
        }
        let quads = self.subdivision_scheme == oxy_mesh::multires::Scheme::CatmullClark;
        let piece = self.scene.active();
        let n = if quads && !piece.mesh.uvs().is_empty() {
            oxy_mesh::multires::Multires::first_quad_level_triangles(&piece.mesh, piece.current_cage().as_ref())
        } else if quads {
            let (q, t) = piece.mesh.quad_and_triangle_counts();
            8 * q + 6 * t
        } else {
            piece.mesh.triangle_count() * 4
        };
        if self.max_triangles > 0 && n > self.max_triangles {
            self.status = format!(
                "Subdivision would create {n} triangles (limit {}, raise in Settings or OXYBRUSH_MAX_TRIANGLES)",
                self.max_triangles
            );
            return;
        }
        // One level of a level stack, kept as a plain mesh.
        let mut mr = self.new_level_stack(piece);
        let prepared = mr.prepare(&piece.mesh);
        let mesh = Mesh::from_data(mr.add_level_prepared_with(prepared, smooth));
        mr.bind(&mesh);
        self.replace_active_mesh(if smooth { "Smooth subdivide" } else { "Subdivide" }, mesh);
        self.status = format!("Subdivided: {} triangles", self.scene.active().mesh.triangle_count());
    }

    /// Subdivide only the masked part of the active piece (triangles whose
    /// corners are masked at least half on average, and visible), with its
    /// border blended in; smoothed with the Smooth toggle. One undo step;
    /// removes subdivision levels, like Subdivide.
    pub fn subdivide_masked(&mut self) {
        if !self.need_piece() {
            return;
        }
        let mesh = &self.scene.active().mesh;
        let data = mesh.to_data();
        let chosen: Vec<bool> = data
            .triangles
            .iter()
            .enumerate()
            .map(|(t, tri)| {
                let m: f32 = tri.iter().map(|&v| data.mask.get(v as usize).copied().unwrap_or(0.0)).sum::<f32>() / 3.0;
                m >= 0.5 && !data.hidden.get(t).copied().unwrap_or(false)
            })
            .collect();
        let picked = chosen.iter().filter(|&&c| c).count();
        if picked == 0 {
            self.status = "Nothing masked to subdivide: mask the part that needs more resolution first (Ctrl+M masks a face group)".into();
            return;
        }
        if self.max_triangles > 0 && data.triangles.len() + 3 * picked > self.max_triangles {
            self.status = format!(
                "Subdividing the masked part would make over {} triangles (limit {}, raise in Settings or OXYBRUSH_MAX_TRIANGLES)",
                data.triangles.len() + 3 * picked,
                self.max_triangles
            );
            return;
        }
        let Some(out) = oxy_mesh::topo::subdivide_where(&data, &chosen, self.subdivision_smooth) else { return };
        let before = data.triangles.len();
        let after = out.triangles.len();
        self.replace_active_mesh("Subdivide masked", Mesh::from_data(out));
        self.status = format!("Subdivided the masked part: {before} → {after} triangles");
    }

    /// Add a loop of quads along the border of the masked part (visible
    /// triangles whose three corners are all at least half masked, so a
    /// face group masked with Ctrl+M gives exactly that group's border),
    /// on both sides with the option on:
    /// support loops for hard edges. With Group the masked area, those
    /// visible triangles also get a new face group (the outside keeps its
    /// groups; hidden faces stay out). One undo step; removes subdivision
    /// levels, like Subdivide masked.
    pub fn edge_loop_masked(&mut self) {
        if !self.need_piece() {
            return;
        }
        let data = self.scene.active().mesh.to_data();
        let chosen: Vec<bool> = data
            .triangles
            .iter()
            .enumerate()
            .map(|(t, tri)| {
                tri.iter().all(|&v| data.mask.get(v as usize).copied().unwrap_or(0.0) >= 0.5)
                    && !data.hidden.get(t).copied().unwrap_or(false)
            })
            .collect();
        if !chosen.iter().any(|&c| c) {
            self.status =
                "Nothing masked: mask the part whose edge should be sharp first (Ctrl+M masks a face group)".into();
            return;
        }
        let Some((out, edges)) = oxy_mesh::topo::edge_loops_at_border(
            &data,
            &chosen,
            self.edge_loop_width,
            self.edge_loop_both_sides,
            self.edge_loop_group_masked,
        ) else {
            self.status = "The masked part has no border to put a loop along (everything visible is masked)".into();
            return;
        };
        if self.max_triangles > 0 && out.triangles.len() > self.max_triangles {
            self.status = format!(
                "The edge loop would make over {} triangles (limit {}, raise in Settings or OXYBRUSH_MAX_TRIANGLES)",
                out.triangles.len(),
                self.max_triangles
            );
            return;
        }
        let added = out.triangles.len() - data.triangles.len();
        let sides = if self.edge_loop_both_sides { "on both sides of" } else { "inside" };
        let grouped = if self.edge_loop_group_masked {
            "the loop and the masked area each in a new face group"
        } else {
            "the loop in a new face group"
        };
        self.replace_active_mesh("Edge loop at mask border", Mesh::from_data(out));
        self.status =
            format!("Added an edge loop {sides} the mask border: {edges} edges, {added} new triangles, {grouped}");
    }

    /// Fill every hole (open boundary) in the active piece with a smooth
    /// patch, one undo step.
    pub fn close_holes(&mut self) {
        if !self.need_piece() {
            return;
        }
        let mut data = self.scene.active().mesh.to_data();
        let closed = topo::close_holes(&mut data);
        if closed == 0 {
            self.status = "No holes to close: the piece is already closed".into();
            return;
        }
        self.replace_active_mesh("Close holes", Mesh::from_data(data));
        self.status = format!("Closed {closed} hole{}", if closed == 1 { "" } else { "s" });
    }

    pub fn delete_hidden(&mut self) {
        if !self.need_piece() {
            return;
        }
        if !self.scene.active().mesh.any_hidden() {
            self.status = "Nothing is hidden".into();
            return;
        }
        let mesh = self.scene.active().mesh.delete_hidden();
        if mesh.triangle_count() == 0 {
            self.status = "Everything is hidden; nothing would remain".into();
            return;
        }
        self.replace_active_mesh("Delete hidden", mesh);
    }

    pub(crate) fn start_job(
        &mut self,
        label: String,
        consumed: Vec<u64>,
        work: impl FnOnce() -> Result<JobResult, String> + Send + 'static,
    ) {
        self.start_job_with_scan(label, consumed, None, work);
    }

    pub(crate) fn start_job_with_scan(
        &mut self,
        label: String,
        consumed: Vec<u64>,
        splat_mesh: Option<crate::splat_ui::MeshTask>,
        work: impl FnOnce() -> Result<JobResult, String> + Send + 'static,
    ) {
        if self.documents.iter().any(|d| d.job.is_some()) {
            self.status = "Another operation is still running".into();
            return;
        }
        self.pointer_up();
        let (tx, rx) = mpsc::channel();
        // A job that adds a piece (a cylinder, a remeshed primitive) has no
        // target yet when the scene is empty. 0 is not a piece id.
        let target = if splat_mesh.is_some() { 0 } else { self.scene.try_active().map(|p| p.id).unwrap_or(0) };
        let doc_id = self.documents[self.active_document].id;
        std::thread::Builder::new()
            .name("oxy-topo".into())
            .spawn(move || {
                let _ = tx.send(work());
            })
            .expect("spawn worker thread");
        self.status = format!("{label}…");
        self.job = Some(Job {
            label,
            started: Instant::now(),
            doc_id,
            target,
            consumed,
            holds_levels: false,
            undo_prefix: String::new(),
            splat_mesh,
            rx,
        });
    }

    /// Voxel-remesh the active piece.
    /// About how many triangles a voxel remesh of the active piece at the
    /// current resolution makes: dual contouring gives close to three
    /// triangles per voxel-sized patch of surface.
    pub fn remesh_estimate(&mut self) -> usize {
        let Some(p) = self.scene.try_active() else { return 0 };
        let key = (p.id, self.history.revision());
        let area = match self.remesh_area {
            Some((k, a)) if k == key => a,
            _ => {
                let m = &p.mesh;
                let a: f32 = m
                    .triangles
                    .iter()
                    .map(|t| {
                        let [a, b, c] = t.map(|i| m.positions[i as usize]);
                        (b - a).cross(c - a).length() * 0.5
                    })
                    .sum();
                self.remesh_area = Some((key, a));
                a
            }
        };
        let h = self.scene.active().mesh.bounds().extent().max_element() / self.remesh_resolution.max(1) as f32;
        // A shell has two surfaces (or a sheet two sides).
        let walls = if self.remesh_shell { 2.0 } else { 1.0 };
        if h <= 0.0 { 0 } else { (walls * 3.0 * area / (h * h)) as usize }
    }

    /// The remesh settings from the Rebuild section.
    pub fn remesh_options(&self) -> RemeshOptions {
        RemeshOptions {
            resolution: self.remesh_resolution,
            smooth_passes: 1,
            adaptivity: self.remesh_adaptivity,
            engine: self.remesh_engine,
            shell: self.remesh_shell.then_some(oxy_topo::Shell {
                thickness: self.remesh_shell_thickness.max(1e-4),
                side: self.remesh_shell_side,
            }),
            preserve_volume: self.remesh_preserve_volume,
        }
    }

    pub fn remesh_active(&mut self) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        let piece = self.scene.active();
        let scan = crate::splat_ui::BoundScan::capture(&self.scene, Some(piece.id));
        let mesh = piece.mesh.clone();
        let opts = self.remesh_options();
        self.start_job(format!("Remesh ({})", opts.resolution), Vec::new(), move || {
            oxy_topo::voxel_remesh(&[&mesh], opts)
                .map(|built| crate::splat_ui::remeshed(scan, &mesh, built))
                .map_err(|e| e.to_string())
        });
    }

    /// OxyRemesh (RFC 0044): field-aligned remesh of the active piece into
    /// a lighter pure-quad mesh (with paint/mask/groups). Background job;
    /// one undo step.
    pub fn oxyremesh_active(&mut self) {
        if !self.need_piece() {
            return;
        }
        if self.job_blocks_active() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        self.pointer_up();
        let piece = self.scene.active();
        let scan = crate::splat_ui::BoundScan::capture(&self.scene, Some(piece.id));
        let mesh = piece.mesh.clone();
        let target = self.oxyremesh_target_faces.clamp(64, 100_000);
        let mut orientation_constraints = Vec::new();
        if self.oxyremesh_guide_last_stroke
            && let Some(last) = self.last_stroke.as_ref()
            && last.piece == self.scene.active().id
            && let Some(recipe) = last.recipe.as_ref()
        {
            let pts = stroke_path_points(recipe);
            for w in pts.windows(2) {
                let (a, _) = w[0];
                let (b, _) = w[1];
                let dir = b - a;
                if dir.length_squared() > 1e-10 {
                    orientation_constraints.push(oxy_topo::OrientationConstraint { position: a, direction: dir });
                }
            }
        }
        let mut singularity_attractors = Vec::new();
        if self.oxyremesh_attract_mask {
            let masked: Vec<Vec3> =
                mesh.positions.iter().zip(mesh.mask.iter()).filter(|(_, m)| **m > 0.5).map(|(p, _)| *p).collect();
            if !masked.is_empty() {
                // One attractor at the centroid of the mask (simple Phase 3 MVP).
                let c = masked.iter().copied().sum::<Vec3>() / masked.len() as f32;
                singularity_attractors.push(c);
            }
        }
        let opts = oxy_topo::AutoRetopoOptions {
            target_faces: target,
            adaptivity: self.oxyremesh_adaptivity.clamp(0.0, 1.0),
            anisotropy: self.oxyremesh_anisotropy.clamp(0.0, 1.0),
            orientation_constraints,
            singularity_attractors,
            ..Default::default()
        };
        self.start_job(format!("OxyRemesh (~{target} faces)"), Vec::new(), move || {
            oxy_topo::auto_retopo(&mesh, opts)
                .map(|built| crate::splat_ui::remeshed(scan, &mesh, built))
                .map_err(|e| e.to_string())
        });
    }

    /// Project the active piece onto other pieces (RFC 0051).
    ///
    /// When `source` is `None`, every other **visible** piece is a source
    /// (same default as the Scene Project brush). When `Some(id)`, only that
    /// piece is used, whether or not it is visible. Closest-point projection
    /// via [`oxy_topo::SurfaceProjector`] respects the target mask and can
    /// carry source paint. Subdivision levels are removed on a changed mesh.
    pub fn project_detail_onto(&mut self, source: Option<u64>) {
        if !self.need_piece() {
            return;
        }
        if self.job_blocks_active() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        self.pointer_up();
        if self.scene.active().mesh.mask.iter().all(|&mask| mask >= 1.0) {
            self.status = "Project detail: the target is fully masked".into();
            return;
        }
        let active_id = self.scene.active().id;
        let sources: Vec<Mesh> = match source {
            Some(id) => {
                if id == active_id {
                    self.status = "Pick a different piece to project onto".into();
                    return;
                }
                let Some(i) = self.scene.index_of(id) else {
                    self.status = "That piece is gone".into();
                    return;
                };
                if self.scene.pieces[i].mesh.triangle_count() == 0 {
                    self.status = "That piece has no triangles to project onto".into();
                    return;
                }
                vec![self.scene.pieces[i].mesh.clone()]
            }
            None => {
                let v: Vec<Mesh> = self
                    .scene
                    .pieces
                    .iter()
                    .filter(|p| p.id != active_id && p.visible && p.mesh.triangle_count() > 0)
                    .map(|p| p.mesh.clone())
                    .collect();
                if v.is_empty() {
                    self.status = "Show another piece to project onto, or use Mesh > Project onto… to pick one".into();
                    return;
                }
                v
            }
        };
        let mut mesh = self.scene.active().mesh.clone();
        let stamp = repair_source(&mesh);
        let transfer_color = self.project_detail_color;
        let label = match source {
            Some(id) => {
                let name = self.scene.get(id).map(|p| p.name.as_str()).unwrap_or("piece");
                format!("Project detail onto {name}")
            }
            None => "Project detail".into(),
        };
        self.start_job(label, Vec::new(), move || {
            let refs: Vec<&Mesh> = sources.iter().collect();
            let (moved, recolored) = oxy_topo::SurfaceProjector::new(&refs).project_detail(&mut mesh, transfer_color);
            if !moved && !recolored {
                return Err("No vertices changed".into());
            }
            Ok(JobResult::ProjectedDetail { mesh, source: stamp, recolored })
        });
    }

    /// Project the active piece onto all other visible pieces.
    pub fn project_detail(&mut self) {
        self.project_detail_onto(None);
    }

    /// Remesh all visible pieces into one, replacing the active piece.
    pub fn merge_visible(&mut self) {
        if !self.need_piece() {
            return;
        }
        let visible: Vec<u64> = self.scene.pieces.iter().filter(|p| p.visible).map(|p| p.id).collect();
        if visible.len() < 2 || !self.scene.active().visible {
            self.status = "Merge needs the active piece plus at least one more visible piece".into();
            return;
        }
        self.merge_pieces(&visible);
    }

    /// Fuse pieces `ids` (the active one among them) into the active piece
    /// with a voxel remesh, in the background; the others are removed.
    pub fn merge_pieces(&mut self, ids: &[u64]) {
        self.restore_light_pieces(None);
        let active = self.scene.active().id;
        let pieces: Vec<&Piece> = self.scene.pieces.iter().filter(|p| ids.contains(&p.id)).collect();
        if pieces.len() < 2 || !ids.contains(&active) {
            self.status = "Merge needs the active piece plus at least one more piece".into();
            return;
        }
        let meshes: Vec<Mesh> = pieces.iter().map(|p| p.mesh.clone()).collect();
        let consumed = pieces.iter().map(|p| p.id).filter(|&id| id != active).collect();
        let opts = self.remesh_options();
        self.start_job(format!("Merge {} pieces", meshes.len()), consumed, move || {
            let refs: Vec<&Mesh> = meshes.iter().collect();
            oxy_topo::voxel_remesh(&refs, opts).map(JobResult::Mesh).map_err(|e| e.to_string())
        });
    }

    /// Volumetric CSG boolean between the active piece and another piece.
    pub fn boolean_operation(&mut self, tool_id: u64, op: oxy_topo::BooleanOp) {
        self.restore_light_pieces(None);
        if !self.need_piece() {
            return;
        }
        let active = self.scene.active().id;
        if active == tool_id {
            self.status = "Pick another piece to combine with".into();
            return;
        }
        let Some(tool_piece) = self.scene.pieces.iter().find(|p| p.id == tool_id) else {
            self.status = "Tool piece not found".into();
            return;
        };
        let target_mesh = self.scene.active().mesh.clone();
        let tool_mesh = tool_piece.mesh.clone();
        let tool_name = tool_piece.name.clone();
        let op_name = match op {
            oxy_topo::BooleanOp::Union => "Boolean: add",
            oxy_topo::BooleanOp::Difference => "Boolean: subtract",
            oxy_topo::BooleanOp::Intersection => "Boolean: keep the overlap",
        };
        let consumed = vec![tool_id];
        let res = self.remesh_resolution;
        let blend = self.boolean_blend;
        self.start_job(format!("{op_name} {tool_name}"), consumed, move || {
            let extent = target_mesh.bounds().union(&tool_mesh.bounds()).extent();
            let h = (extent.max_element() / res as f32).max(1e-5);
            oxy_topo::boolean_mesh(&target_mesh, &tool_mesh, op, Some(h), blend)
                .map(JobResult::Mesh)
                .map_err(|e| e.to_string())
        });
    }

    /// Recalculates 3D print dimensions, surface area, watertight volume, and estimated material weights.
    pub fn update_print_dimensions(&mut self) {
        if !self.need_piece() {
            return;
        }
        let piece = self.scene.active();
        let dims = oxy_topo::calculate_print_dimensions(&piece.mesh, self.print_scale_mm_per_unit);
        self.print_dimensions_cache = Some(dims);
    }

    /// Analyzes local wall thickness and highlights thin regions below threshold in vertex colors.
    pub fn analyze_print_wall_thickness(&mut self) {
        if !self.need_piece() {
            return;
        }
        let piece = self.scene.active();
        let rep = oxy_topo::analyze_wall_thickness(
            &piece.mesh,
            self.print_scale_mm_per_unit,
            self.print_wall_thickness_mm,
            self.print_wall_thickness_mm * 5.0,
        );

        // Thin points are painted red (redder where thinner), as an undo
        // step: it changes the vertex color, which may hold the user's paint.
        let threshold = self.print_wall_thickness_mm;
        let thin: Vec<(usize, f32)> = rep
            .vertex_thickness_mm
            .iter()
            .enumerate()
            .filter(|&(_, &t)| t < threshold)
            .map(|(i, &t)| (i, (t / threshold).clamp(0.0, 1.0)))
            .collect();
        if !thin.is_empty() {
            self.edit_color("Mark thin walls", |m| {
                for &(i, severity) in &thin {
                    if let Some(c) = m.color.get_mut(i) {
                        *c = Vec3::new(1.0, severity * 0.4, 0.0);
                    }
                }
            });
        }
        self.status = format!(
            "Walls: thinnest {:.2} mm, average {:.2} mm; {:.1}% of the surface is thinner than {:.1} mm{}",
            rep.min_thickness_mm,
            rep.avg_thickness_mm,
            rep.thin_ratio * 100.0,
            threshold,
            if thin.is_empty() { "" } else { " (marked in red; Undo removes the marks)" }
        );
        self.wall_thickness_report = Some(rep);
    }

    /// Hollow the active piece with OpenVDB and optional drain holes.
    pub fn hollow_active_piece(&mut self) {
        if !self.need_piece() {
            return;
        }
        let active = self.scene.active();
        let mesh = active.mesh.clone();
        let bounds = mesh.bounds();
        let wall_th = self.print_hollow_thickness_mm;
        let scale = self.print_scale_mm_per_unit;
        let r_hole = self.print_drain_hole_radius_mm;
        let n_holes = self.print_drain_hole_count;

        let mut drain_holes = Vec::new();
        if n_holes > 0 {
            let center = bounds.center();
            let bot_y = bounds.min.y;
            drain_holes.push(oxy_topo::DrainHole {
                position: Vec3::new(center.x, bot_y, center.z),
                direction: Vec3::NEG_Y,
                radius_mm: r_hole,
                length_mm: wall_th * 3.0,
            });
        }

        let opts =
            oxy_topo::HollowOptions { wall_thickness_mm: wall_th, unit_scale: scale, drain_holes, voxel_size: None };

        self.start_job(format!("Hollow piece (wall: {wall_th:.1}mm)"), Vec::new(), move || {
            oxy_topo::hollow_mesh(&mesh, opts).map(JobResult::Mesh).map_err(|e| e.to_string())
        });
    }

    /// Split active piece along a plane and generate male/female interlocking alignment keys.
    pub fn split_active_piece_with_keys(&mut self) {
        if !self.need_piece() {
            return;
        }
        let active = self.scene.active();
        let mesh = active.mesh.clone();
        let piece_name = active.name.clone();
        let opts = oxy_topo::SplitOptions {
            axis: self.print_split_axis,
            offset: self.print_split_offset,
            unit_scale: self.print_scale_mm_per_unit,
            pin_radius_mm: self.print_pin_radius_mm,
            pin_height_mm: self.print_pin_height_mm,
            clearance_mm: self.print_clearance_mm,
            voxel_size: None,
        };

        self.start_job(format!("Split piece with keys ({:?})", opts.axis), Vec::new(), move || {
            let (mesh_a, mesh_b) = oxy_topo::split_with_keys(&mesh, opts).map_err(|e| e.to_string())?;
            Ok(JobResult::NewPieces(vec![
                (format!("{piece_name} Part A (Male Pin)"), mesh_a),
                (format!("{piece_name} Part B (Female Socket)"), mesh_b),
            ]))
        });
    }

    pub fn decimate_active(&mut self) {
        if !self.need_piece() {
            return;
        }
        let count = self.scene.active().mesh.triangle_count();
        let target = ((count as f32 * self.decimate_percent / 100.0) as usize).max(4);
        self.decimate_to(target);
    }

    /// Make the active piece symmetric across `axis` (0 = X, 1 = Y, 2 = Z)
    /// through its symmetry centre: keep the half on the `keep_positive`
    /// side, replace the other half with its mirror image and weld the two
    /// along the plane (see [`topo::symmetrize`]). Off the UI thread; one
    /// undo step; subdivision levels are dropped.
    pub fn symmetrize(&mut self, axis: usize, keep_positive: bool) {
        if !self.need_piece() {
            return;
        }
        if self.job_blocks_active() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        let center = self.symmetry_center()[axis];
        let name = ["X", "Y", "Z"][axis.min(2)];
        let (from, to) = if keep_positive { ("+", "−") } else { ("−", "+") };
        let sign = if keep_positive { 1.0 } else { -1.0 };
        let data = self.scene.active().mesh.to_data();
        if !data.positions.iter().any(|p| (p[axis] - center) * sign > 0.0) {
            self.status = format!("Nothing to keep: no part of this piece is on the {from}{name} side of its centre");
            return;
        }
        self.start_job(format!("Symmetrize {from}{name} onto {to}{name}"), Vec::new(), move || {
            topo::symmetrize(&data, axis, center, keep_positive)
                .map(|d| JobResult::Mesh(Mesh::from_data(d)))
                .ok_or_else(|| "nothing on the kept side".to_string())
        });
    }

    /// Decimate the active piece to about `target` triangles, off the UI thread.
    pub fn decimate_to(&mut self, target: usize) {
        if !self.need_piece() {
            return;
        }
        let mesh = self.scene.active().mesh.clone();
        let count = mesh.triangle_count().max(1);
        let target = target.clamp(4, count);
        self.decimate_percent = (target as f32 / count as f32 * 100.0).clamp(1.0, 90.0);
        self.start_job(format!("Decimate to {target} triangles"), Vec::new(), move || {
            Ok(JobResult::Mesh(oxy_topo::decimate(&mesh, target)))
        });
    }

    /// Subdivide off the UI thread. The menu's [`subdivide`](Self::subdivide) stays instant for small meshes.
    pub fn subdivide_background(&mut self, smooth: bool) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        if self.subdivision_would_bake_strokes() {
            return;
        }
        let n = self.scene.active().mesh.triangle_count().saturating_mul(4);
        if self.max_triangles > 0 && n > self.max_triangles {
            self.status = format!(
                "Subdivision would create {n} triangles (limit {}, raise in Settings or OXYBRUSH_MAX_TRIANGLES)",
                self.max_triangles
            );
            return;
        }
        let mesh = self.scene.active().mesh.clone();
        let label = if smooth { "Smooth subdivide" } else { "Subdivide" };
        self.start_job(label.to_string(), Vec::new(), move || {
            Ok(JobResult::Mesh(oxy_mesh::topo::subdivide(&mesh, if smooth { 1 } else { 0 })))
        });
    }

    /// Add decimated copies of the active piece (LOD1, LOD2, …), each with
    /// half the triangles of the one before. Runs in the background.
    pub fn make_lod_chain(&mut self, levels: usize) {
        if !self.need_piece() {
            return;
        }
        let piece = self.scene.active();
        let (name, mesh) = (piece.name.clone(), piece.mesh.clone());
        let base = mesh.triangle_count();
        if base < 64 {
            self.status = "This piece is too small for a LOD chain".into();
            return;
        }
        self.start_job(format!("LOD chain ({levels} levels)"), Vec::new(), move || {
            let mut out = Vec::new();
            let mut source = mesh;
            for level in 1..=levels {
                let target = (base >> level).max(32);
                // Each level is built from the previous one: faster, and the
                // levels nest (useful for engines that blend between them).
                let lod = oxy_topo::decimate(&source, target);
                out.push((format!("{name} LOD{level}"), lod.clone()));
                source = lod;
            }
            Ok(JobResult::NewPieces(out))
        });
    }

    /// Split the active piece into one piece per face group, or per loose
    /// part (connected surface). Undoable as one step.
    pub fn split_active(&mut self, by_parts: bool) {
        if self.job_blocks_active() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        self.pointer_up();
        let index = self.scene.active_index();
        let piece = &self.scene.pieces[index];
        let keys = if by_parts { piece.mesh.island_ids() } else { piece.mesh.groups().to_vec() };
        let parts = piece.mesh.split_by(&keys);
        let what = if by_parts { "loose parts" } else { "face groups" };
        if parts.len() < 2 {
            self.status = format!("Nothing to split: this piece has only one of its {what}");
            return;
        }
        let base_name = piece.name.clone();
        let symmetry_center = piece.symmetry_center;
        let count = parts.len();
        // Insert the parts after the original, then remove it. (In this order,
        // undo puts the original back before taking the parts out, so the
        // scene never runs out of pieces part-way.)
        let mut steps = Vec::new();
        for (k, (key, data)) in parts.into_iter().enumerate() {
            let label =
                if by_parts { format!("{base_name} part {}", k + 1) } else { format!("{base_name} group {key}") };
            let name = self.scene.unique_name(&label);
            let part = Piece { symmetry_center, ..Piece::new(name, Mesh::from_data(data)) };
            self.scene.pieces.insert(index + 1 + k, part);
            steps.push(Step::Inserted { index: index + 1 + k });
        }
        let removed = self.scene.pieces.remove(index);
        steps.push(Step::Removed { index, piece: Box::new(removed) });
        self.scene.set_active(index);
        self.history.record_compound(format!("Split by {what}"), steps);
        self.status = format!("Split into {count} pieces by {what}");
    }

    /// Move the hidden faces of the active piece into a new piece.
    pub fn split_hidden(&mut self) {
        if !self.need_piece() {
            return;
        }
        let keys: Vec<u32> = self.scene.active().mesh.hidden().iter().map(|&h| u32::from(h)).collect();
        self.split_off(
            &keys,
            SplitOff {
                label: "Split hidden",
                suffix: "hidden",
                all: "Nothing to split: every face of this piece is hidden",
                none: "Nothing to split: this piece has no hidden faces (hide some first)",
                done: "Split the hidden faces into a new piece",
                clear_mask: false,
            },
        );
    }

    /// Move the masked part of the active piece into a new piece; the
    /// unmasked part stays as the original. A face goes with the mask when
    /// its corners average at least half masked. The mask was the
    /// selection, so both parts come out unmasked.
    pub fn split_masked(&mut self) {
        if !self.need_piece() {
            return;
        }
        let keys: Vec<u32> = self.scene.active().mesh.masked_faces().into_iter().map(u32::from).collect();
        self.split_off(
            &keys,
            SplitOff {
                label: "Split masked",
                suffix: "masked",
                all: "Nothing to split: the whole piece is masked (Invert the mask to split the other way)",
                none: "Nothing to split: mask the part you want as a new piece first",
                done: "Split the masked part into a new piece",
                clear_mask: true,
            },
        );
    }

    /// Split the active piece in two by `keys` (per triangle: 1 goes to a
    /// new piece, 0 stays). One undo step; subdivision levels are dropped.
    fn split_off(&mut self, keys: &[u32], how: SplitOff) {
        if self.job_blocks_active() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        self.pointer_up();
        let index = self.scene.active_index();
        let piece = &self.scene.pieces[index];
        let parts = piece.mesh.split_by(keys);
        if parts.len() < 2 {
            self.status = if keys.contains(&1) { how.all } else { how.none }.into();
            return;
        }
        let base_name = piece.name.clone();
        let symmetry_center = piece.symmetry_center;
        let multires = piece.multires.is_some();
        // Insert both parts after the original, then remove it (see split_active).
        let mut steps = Vec::new();
        for (k, (key, mut data)) in parts.into_iter().enumerate() {
            if how.clear_mask {
                data.mask.iter_mut().for_each(|m| *m = 0.0);
            }
            let name = if key == 1 {
                // The part split off comes out shown, as its own piece.
                data.hidden = vec![false; data.triangles.len()];
                self.scene.unique_name(&format!("{base_name} {}", how.suffix))
            } else {
                base_name.clone()
            };
            let part = Piece { symmetry_center, ..Piece::new(name, Mesh::from_data(data)) };
            self.scene.pieces.insert(index + 1 + k, part);
            steps.push(Step::Inserted { index: index + 1 + k });
        }
        let removed = self.scene.pieces.remove(index);
        steps.push(Step::Removed { index, piece: Box::new(removed) });
        // Parts come in key order, so the part that stays (key 0) now sits
        // where the original was; it stays active.
        self.scene.set_active(index);
        self.history.record_compound(how.label, steps);
        self.status = if multires {
            format!("{} (subdivision levels were removed; undo restores them)", how.done)
        } else {
            how.done.into()
        };
    }

    /// Join the active piece and every other visible piece into one piece,
    /// as they are: no remesh, nothing welded. Triangles, mask, visibility
    /// and vertex color are kept; each piece's face groups stay apart from
    /// the others'. The joined piece takes the active piece's name and
    /// place. One undo step. Subdivision levels are dropped (the current
    /// level is what's joined). Merge and remesh is the fused alternative.
    pub fn join_visible(&mut self) {
        self.restore_light_pieces(None);
        if self.job.is_some() {
            self.status = "Wait for the running operation to finish first".into();
            return;
        }
        let active = self.scene.active_index();
        let joined: Vec<usize> = (0..self.scene.pieces.len()).filter(|&i| self.scene.pieces[i].visible).collect();
        if joined.len() < 2 || !self.scene.pieces[active].visible {
            self.status = "Join needs the active piece plus at least one more visible piece".into();
            return;
        }
        self.join_pieces(joined, "Join");
    }

    /// Join pieces `joined` (indices, the active one among them) into one,
    /// as they are, in the active piece's place: one undo step labelled
    /// `label`. Used by Join and Merge down.
    pub(crate) fn join_pieces(&mut self, mut joined: Vec<usize>, label: &str) {
        self.restore_light_pieces(None);
        let active = self.scene.active_index();
        joined.sort_unstable();
        joined.dedup();
        if joined.len() < 2 || !joined.contains(&active) {
            return;
        }
        self.pointer_up();
        // The active piece first, so its face groups keep their numbers.
        let order = std::iter::once(active).chain(joined.iter().copied().filter(|&i| i != active));
        let parts: Vec<MeshData> = order.map(|i| self.scene.pieces[i].mesh.to_data()).collect();
        let levels = joined.iter().any(|&i| self.scene.pieces[i].multires.is_some());
        let first = &self.scene.pieces[active];
        let piece = Piece {
            parent: first.parent,
            symmetry_center: first.symmetry_center,
            ..Piece::new(first.name.clone(), Mesh::from_data(MeshData::join(&parts)))
        };
        let id = piece.id;
        // Insert the joined piece after the active one, then remove the
        // originals from the back so the indices stay valid.
        self.scene.pieces.insert(active + 1, piece);
        let mut steps = vec![Step::Inserted { index: active + 1 }];
        for &i in joined.iter().rev() {
            let index = if i > active { i + 1 } else { i };
            let removed = self.scene.pieces.remove(index);
            steps.push(Step::Removed { index, piece: Box::new(removed) });
        }
        if let Some(i) = self.scene.index_of(id) {
            self.scene.set_active(i);
        }
        self.history.record_compound(format!("{label} {} pieces", joined.len()), steps);
        self.status = format!(
            "Joined {} pieces into one{}",
            joined.len(),
            if levels { " (subdivision levels were removed; undo restores them)" } else { "" }
        );
    }

    /// Apply a finished background job. Call once per frame.
    pub fn poll_job(&mut self) -> bool {
        let mut finished = None;
        for (i, doc) in self.documents.iter_mut().enumerate() {
            if let Some(job) = &mut doc.job {
                match job.rx.try_recv() {
                    Ok(result) => {
                        finished = Some((i, result));
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished = Some((i, Err("worker stopped unexpectedly".to_string())));
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
        }
        let Some((idx, result)) = finished else { return false };
        let job = self.documents[idx].job.take().expect("checked");
        let secs = job.started.elapsed().as_secs_f32();
        let target_doc_id = job.doc_id;
        if self.finishing_stamp.as_ref().is_some_and(|preview| preview.doc == target_doc_id) {
            self.finishing_stamp = None;
        }
        let Some(actual_idx) = self.documents.iter().position(|d| d.id == target_doc_id) else {
            // Tab was closed while job ran: safely discarded
            return true;
        };
        let status = self.apply_job_result(actual_idx, job, result, secs);
        if actual_idx == self.active_document {
            self.status = status;
        } else {
            let title = self.documents[actual_idx].title();
            self.status = format!("[{title}] {status}");
        }
        true
    }

    fn install_scene_stamp(&mut self, doc_idx: usize, source: SceneStamp, result: scene_stamp::StampResult) -> String {
        let doc = &mut self.documents[doc_idx];
        let Some(index) = doc.scene.index_of(source.piece) else {
            return "Scene Project cancelled because the piece was removed".into();
        };
        let mesh = &mut doc.scene.pieces[index].mesh;
        if !source.matches(mesh, doc.history.revision()) {
            return "Scene Project cancelled because the project changed".into();
        }
        let scene_stamp::StampResult { mesh: projected, touched, recipe, paints, .. } = result;
        if touched.is_empty() {
            return "Scene Project found no surface to project".into();
        }
        let painted = projected.is_painted();
        doc.history.begin_with(BrushKind::SceneProject.label(), source.piece, mesh, painted || mesh.is_painted());
        for chunk in touched {
            doc.history.touch(mesh, chunk);
        }
        *mesh = projected;
        doc.history.commit();
        let previous = std::mem::replace(&mut self.active_document, doc_idx);
        self.living_record_for(source.piece, BrushKind::SceneProject, recipe);
        self.active_document = previous;
        if paints && doc_idx == previous {
            self.reveal_vertex_color();
        }
        "Scene Project stamp applied".into()
    }

    fn apply_job_result(&mut self, doc_idx: usize, job: Job, result: Result<JobResult, String>, secs: f32) -> String {
        if job.splat_mesh.as_ref().is_some_and(|task| task.cancelled()) {
            return "Scan conversion cancelled".into();
        }
        let is_active = doc_idx == self.active_document;
        match result {
            Ok(JobResult::RigPose { parts, revision }) => {
                crate::rig_pose::finish_pose(&mut self.documents[doc_idx], parts, revision, &job.label)
            }
            Ok(JobResult::SplatBake(done)) => {
                let crate::splat_ui::BakeResult { source, mut baked } = *done;
                let doc = &mut self.documents[doc_idx];
                if !source.matches_host(&doc.scene) {
                    return "Scan bake discarded because the host changed".into();
                }
                let Some(current) = doc.scene.splat_reference.as_mut().filter(|scan| source.matches_scan(scan)) else {
                    return "Scan bake discarded because the reference changed".into();
                };
                baked.placement.visible = current.placement.visible;
                baked.placement.opacity = current.placement.opacity;
                let count = baked.points.len();
                let previous = Some(std::mem::replace(current, baked));
                doc.history.record("Bake Gaussian crop", Step::SplatReference { previous });
                format!("Baked {count} splats from the posed crop")
            }
            Ok(JobResult::SplatBind(done)) => {
                let crate::splat_ui::BindResult { scan, binding, edit, anchored } = *done;
                let doc = &mut self.documents[doc_idx];
                let Some(host) =
                    crate::splat_ui::target(&doc.scene, &binding).filter(|piece| piece.mesh.edit_version() == edit)
                else {
                    return "Scan binding discarded because the host changed".into();
                };
                let name = host.name.clone();
                let Some(current) = doc.scene.splat_reference.as_mut().filter(|s| {
                    Arc::ptr_eq(&s.points, &scan.points) && s.placement == scan.placement && s.binding.is_none()
                }) else {
                    return "Scan binding discarded because the reference changed".into();
                };
                current.binding = Some(binding);
                doc.history.record("Bind Gaussian scan", Step::SplatBinding { previous: None });
                format!("Bound {anchored} splats to {name}")
            }
            Ok(JobResult::SplatMesh { scan, mesh }) => {
                let doc = &mut self.documents[doc_idx];
                let current = doc.scene.splat_reference.as_ref();
                if !current.is_some_and(|s| Arc::ptr_eq(&s.points, &scan.points) && s.placement == scan.placement) {
                    return "Scan conversion discarded because the reference changed".into();
                }
                let name = doc.scene.unique_name(&format!("{} mesh", scan.name));
                let tris = mesh.triangle_count();
                let mut piece = Piece::new(name.clone(), mesh);
                ensure_symmetry_center(&mut piece);
                let at = doc.scene.pieces.len();
                doc.scene.pieces.push(piece);
                doc.scene.set_active(at);
                doc.history.record("Make mesh from Gaussian scan", Step::Inserted { index: at });
                if is_active {
                    self.view.show_vertex_color = true;
                }
                format!("Added {name} ({tris} triangles) in {secs:.1} s")
            }
            Ok(JobResult::MorphBind(binding)) => self.install_morph_binding(doc_idx, binding),
            Ok(JobResult::MorphExported(path)) => format!("Exported animated OxyMorph mix to {}", path.display()),
            Ok(JobResult::ViewportImage(image)) => {
                if is_active && crate::viewport_image::matches(self, &image) {
                    self.viewport_image = Some(*image);
                    "Viewport image displayed".into()
                } else {
                    "Viewport image failed because the view changed while the file loaded".into()
                }
            }
            Ok(JobResult::RetopoContour { surface, generation, revision, ring }) => {
                let previous = std::mem::replace(&mut self.active_document, doc_idx);
                let status = self.retopo_finish_contour(surface, generation, revision, ring);
                self.active_document = previous;
                status
            }
            Ok(JobResult::RetopoStrip(built)) => {
                let previous = std::mem::replace(&mut self.active_document, doc_idx);
                let status = self.retopo_install_strip(built);
                self.active_document = previous;
                status
            }
            Ok(JobResult::SceneStamp { source, result }) => self.install_scene_stamp(doc_idx, *source, *result),
            Ok(JobResult::Relevel { mesh, multires }) => {
                let doc = &mut self.documents[doc_idx];
                let Some(index) = doc.scene.index_of(job.target) else {
                    return format!("{}: the piece was deleted meanwhile", job.label);
                };
                let piece = &mut doc.scene.pieces[index];
                piece.mesh = mesh;
                piece.multires = Some(multires);
                format!("{} ({secs:.1} s)", job.label)
            }
            Ok(JobResult::RebuiltLower { mesh, multires, revision, source_topology, source_edits, source_faces }) => {
                let doc = &mut self.documents[doc_idx];
                let Some(index) = doc.scene.index_of(job.target) else {
                    return format!("{}: the piece was deleted meanwhile", job.label);
                };
                let source = &doc.scene.pieces[index].mesh;
                if revision != doc.history.revision()
                    || source_topology != source.topology_version()
                    || source_edits != source.edit_version()
                    || source_faces != source.face_version()
                {
                    return "Rebuild cancelled because the project was edited while it was running".into();
                }
                let status = Self::install_rebuilt_lower(doc, index, &job.label, mesh, multires);
                format!("{status} in {secs:.1} s")
            }
            Ok(JobResult::Levels { mesh, multires, previous, strokes }) => {
                let doc = &mut self.documents[doc_idx];
                let Some(index) = doc.scene.index_of(job.target) else {
                    return format!("{}: the piece was deleted meanwhile", job.label);
                };
                let piece = &mut doc.scene.pieces[index];
                if let Some((revision, edit_version, _)) = &strokes
                    && (*revision != doc.history.revision() || *edit_version != piece.mesh.edit_version())
                {
                    piece.multires = previous;
                    return "Subdivision cancelled because the project was edited while it was running".into();
                }
                let level = multires.as_ref().map(|m| (m.active(), m.level_count()));
                let tris = mesh.triangle_count();
                let prev_mesh = piece.replace_mesh(mesh);
                piece.multires = multires;
                doc.history.record_topology(&job.label, job.target, prev_mesh, previous);
                if let Some((_, _, records)) = strokes
                    && let Some(entry) = doc.history.newest_id()
                {
                    doc.living.project_level_strokes(entry, &doc.scene.pieces[index], records);
                }
                match level {
                    Some((a, c)) => format!("{}: level {} of {c}, {tris} triangles in {secs:.1} s", job.label, a + 1),
                    None => format!("{}: {tris} triangles in {secs:.1} s", job.label),
                }
            }
            Ok(JobResult::Plugin(done)) => {
                if is_active {
                    self.finish_plugin_job(*done, secs);
                    self.status.clone()
                } else {
                    let prev_active = self.active_document;
                    self.active_document = doc_idx;
                    self.finish_plugin_job(*done, secs);
                    let st = self.status.clone();
                    self.active_document = prev_active;
                    st
                }
            }
            Ok(JobResult::Alpha(alpha)) => {
                let name = alpha.name.clone();
                let n = alpha.size;
                let doc = &mut self.documents[doc_idx];
                doc.add_project_alpha(Arc::new(alpha));
                format!("{name} ({n}×{n}) added to the alphas and selected in {secs:.1} s")
            }
            Ok(JobResult::Resculpt { id, mesh, change }) => {
                if is_active {
                    self.finish_resculpt_job(id, mesh, change);
                    self.status.clone()
                } else {
                    let prev_active = self.active_document;
                    self.active_document = doc_idx;
                    self.finish_resculpt_job(id, mesh, change);
                    let st = self.status.clone();
                    self.active_document = prev_active;
                    st
                }
            }
            Ok(JobResult::FurGuides { groom, coat, source }) => {
                let doc = &mut self.documents[doc_idx];
                let Some(piece) = doc.scene.get_mut(job.target) else {
                    return "Preparing fur guides cancelled because the piece was removed".into();
                };
                if crate::fur::versions(&piece.mesh) != source
                    || !piece.fur.as_ref().is_some_and(|current| Arc::ptr_eq(current, &coat))
                {
                    return "Preparing fur guides cancelled because the coat changed".into();
                }
                let mut updated = (*coat).clone();
                updated.groom = Some(groom);
                piece.fur = Some(Arc::new(updated));
                "Drag on the surface to comb the coat".into()
            }
            Ok(JobResult::Fur { coat, source, rebind }) => {
                let doc = &mut self.documents[doc_idx];
                let Some(piece) = doc.scene.get_mut(job.target) else {
                    return format!("{} cancelled because the piece was removed", job.label);
                };
                if crate::fur::versions(&piece.mesh) != source || piece.multires.is_some() {
                    return format!("{} cancelled because the surface changed", job.label);
                }
                if let Some(before) = &rebind
                    && !piece.fur.as_ref().is_some_and(|current| Arc::ptr_eq(current, before))
                {
                    return "Fur rebind cancelled because the coat changed".into();
                }
                let strands = coat.roots.len();
                let previous = piece.fur.replace(coat);
                doc.history.record(&job.label, Step::Fur { piece: piece.id, previous });
                match rebind {
                    Some(before) => format!("Rebound {strands} of {} strands", before.roots.len()),
                    None => format!("Grew a fur coat with {strands} strands"),
                }
            }
            Ok(JobResult::FurBake { bake, coat, source }) => {
                let doc = &mut self.documents[doc_idx];
                let Some(index) = doc.scene.index_of(job.target) else {
                    return "Fur bake cancelled because the piece was removed".into();
                };
                let piece = &doc.scene.pieces[index];
                if crate::fur::versions(&piece.mesh) != source
                    || !piece.fur.as_ref().is_some_and(|current| Arc::ptr_eq(current, &coat))
                {
                    return "Fur bake cancelled because the surface or coat changed".into();
                }
                let name = doc.scene.unique_name(&format!("{} fur bake", piece.name));
                let mut baked = Piece::new(name, bake.mesh);
                baked.material = piece.material.clone();
                baked.render_material = piece.render_material;
                baked.render_textures = piece.render_textures.clone();
                baked.symmetry_center = piece.symmetry_center;
                let mut steps = Vec::new();
                if piece.visible {
                    steps.push(Step::Visible { piece: piece.id, previous: true });
                    doc.scene.pieces[index].visible = false;
                }
                doc.scene.pieces.insert(index + 1, baked);
                doc.scene.set_active(index + 1);
                steps.push(Step::Inserted { index: index + 1 });
                doc.history.record_compound(&job.label, steps);
                format!("Baked {} tufts at {:.4} diameter", bake.tufts, bake.diameter)
            }
            Ok(JobResult::MadeReal(name, mesh, copies)) => {
                let doc = &mut self.documents[doc_idx];
                let name = doc.scene.unique_name(&name);
                let tris = mesh.triangle_count();
                let mut p = Piece::new(name.clone(), mesh);
                ensure_symmetry_center(&mut p);
                let at = doc.scene.pieces.len();
                doc.scene.pieces.push(p);
                doc.scene.set_active(at);
                doc.history.record("Make surface instances real", Step::Inserted { index: at });
                format!("Made {copies} copies real as {name} ({tris} triangles); the copies and their source are kept")
            }
            Ok(JobResult::Skin { spheres, replace, mesh }) => {
                let prev_active = self.active_document;
                self.active_document = doc_idx;
                let st = self.finish_skin(*spheres, replace, mesh, secs);
                self.active_document = prev_active;
                st
            }
            Ok(JobResult::QuadSkinRetry(edit, error)) => {
                let prev_active = self.active_document;
                self.active_document = doc_idx;
                self.retry_quad_skin(*edit, error.clone());
                self.active_document = prev_active;
                format!("{error}. Existing meshes were not changed. Adjust the spheres or choose Voxel skin.")
            }
            Ok(JobResult::Primitive(name, mesh)) => {
                let doc = &mut self.documents[doc_idx];
                let name = doc.scene.unique_name(&name);
                let tris = mesh.triangle_count();
                let mut p = Piece::new(name.clone(), mesh);
                ensure_symmetry_center(&mut p);
                let at = doc.scene.pieces.len();
                doc.scene.pieces.push(p);
                doc.scene.set_active(at);
                doc.history.record(format!("Add {name}"), Step::Inserted { index: at });
                format!("Added {name} ({tris} triangles)")
            }
            Ok(JobResult::NewPieces(new)) => {
                let doc = &mut self.documents[doc_idx];
                let Some(index) = doc.scene.index_of(job.target) else {
                    return format!("{}: the piece was deleted meanwhile", job.label);
                };
                let mut steps = Vec::new();
                let count = new.len();
                let symmetry_center = doc.scene.pieces[index].symmetry_center;
                for (k, (name, mesh)) in new.into_iter().enumerate() {
                    let at = index + 1 + k;
                    let name = doc.scene.unique_name(&name);
                    doc.scene.pieces.insert(at, Piece { symmetry_center, ..Piece::new(name, mesh) });
                    steps.push(Step::Inserted { index: at });
                }
                doc.scene.set_active(index);
                doc.history.record_compound(job.label.clone(), steps);
                format!("{}: {count} pieces added in {secs:.1} s", job.label)
            }
            Ok(
                result @ (JobResult::Mesh(_)
                | JobResult::Remeshed { .. }
                | JobResult::OutlineSplit { .. }
                | JobResult::ProjectedDetail { .. }),
            ) => {
                let doc = &mut self.documents[doc_idx];
                let Some(target_index) = doc.scene.index_of(job.target) else {
                    return format!("{}: the piece was deleted meanwhile", job.label);
                };
                let mut remesh_scan = None;
                let mesh = match result {
                    JobResult::Mesh(mesh) => mesh,
                    JobResult::Remeshed { mesh, scan } => {
                        if !scan.source.matches_host(&doc.scene) {
                            return "Remesh discarded because the host changed".into();
                        }
                        remesh_scan = Some(*scan);
                        mesh
                    }
                    JobResult::ProjectedDetail { mesh, source, recolored } => {
                        if repair_source(&doc.scene.pieces[target_index].mesh) != source {
                            return "Project detail cancelled because the target changed".into();
                        }
                        if is_active && recolored {
                            self.view.show_vertex_color = true;
                        }
                        mesh
                    }
                    JobResult::OutlineSplit { cut, source } => {
                        let piece = &mut doc.scene.pieces[target_index];
                        if repair_source(&piece.mesh) != source {
                            return "Line Split cancelled because the piece changed".into();
                        }
                        let Some(cut) = cut else { return "No faces in that shape".into() };
                        if is_active {
                            self.view.show_groups = true;
                        }
                        match cut {
                            OutlineSplit::Topology(mesh) => *mesh,
                            OutlineSplit::Groups(groups) => {
                                let previous = piece.mesh.groups().to_vec();
                                let hidden = piece.mesh.hidden().to_vec();
                                piece.mesh.set_groups(groups);
                                doc.history.record_faces(&job.label, piece.id, previous, hidden);
                                return "Line Split: added a face group".into();
                            }
                        }
                    }
                    _ => unreachable!(),
                };
                let tris = mesh.triangle_count();
                let mut steps = Vec::new();
                for id in &job.consumed {
                    if let Some(i) = doc.scene.index_of(*id) {
                        let piece = doc.scene.pieces.remove(i);
                        steps.push(Step::Removed { index: i, piece: Box::new(piece) });
                    }
                }
                let target_index = doc.scene.index_of(job.target).unwrap_or(target_index);
                let target_piece = &mut doc.scene.pieces[target_index];
                let prev = target_piece.replace_mesh(mesh);
                let prev_levels = target_piece.multires.take();
                steps.push(Step::Topology { piece: job.target, previous: prev, previous_multires: prev_levels });
                let mut binding_status = String::new();
                if let Some(update) = remesh_scan
                    && let Some(scan) = doc.scene.splat_reference.as_mut().filter(|s| update.source.matches_scan(s))
                {
                    match update.result {
                        Ok(binding) => {
                            let previous = scan.binding.replace(binding);
                            steps.push(Step::SplatBinding { previous });
                            binding_status.push_str(". Scan binding carried over");
                        }
                        Err(reason) => binding_status = format!(". Scan binding paused. {reason}"),
                    }
                }
                doc.scene.set_active(target_index);
                doc.history.record_compound(job.label.clone(), steps);
                format!("{}: {tris} triangles in {secs:.1} s{binding_status}", job.label)
            }
            Ok(JobResult::ImportRepair(done)) => {
                let ImportRepairResult { piece: id, source, repair } = *done;
                let doc = &mut self.documents[doc_idx];
                let Some(piece) = doc.scene.get_mut(id) else {
                    return "Import repair cancelled because the piece was removed".into();
                };
                if repair_source(&piece.mesh) != source || piece.multires.is_some() {
                    return "Import repair cancelled because the piece changed".into();
                }
                if let Some(mesh) = repair.mesh {
                    let previous = piece.replace_mesh(mesh);
                    doc.history.record_topology(&job.label, id, previous, None);
                }
                if let Some(finding) = doc.import_findings.iter_mut().find(|finding| finding.matches(id)) {
                    let topology = piece.mesh.topology_version();
                    finding.repaired.retain(|(version, _)| *version != topology);
                    finding.repaired.push((topology, repair.report));
                }
                repair.summary
            }
            Ok(JobResult::Imported(read)) => {
                if is_active {
                    let prefix = job.undo_prefix.clone();
                    let n = self.finish_import(read);
                    if !prefix.is_empty() && n > 0 {
                        self.history.prefix_recent_undo(&prefix, n);
                    }
                    self.status.clone()
                } else {
                    let prev_active = self.active_document;
                    self.active_document = doc_idx;
                    let prefix = job.undo_prefix.clone();
                    let n = self.finish_import(read);
                    if !prefix.is_empty() && n > 0 {
                        self.history.prefix_recent_undo(&prefix, n);
                    }
                    let st = self.status.clone();
                    self.active_document = prev_active;
                    st
                }
            }
            Err(e) => format!("{} failed: {e}", job.label),
        }
    }

    // ---- faces and masks ----

    /// Apply a face group / visibility edit to the active piece, undoably.
    /// Ctrl+Shift+W: give the masked faces their own face group, or, with
    /// nothing visible masked, every visible face (one undo step either way).
    pub fn group_from_mask_or_visible(&mut self) {
        if !self.need_piece() {
            return;
        }
        let mesh = &self.scene.active().mesh;
        let masked = (0..mesh.triangle_count())
            .any(|t| !mesh.hidden()[t] && mesh.triangles[t].iter().all(|&v| mesh.mask[v as usize] > 0.5));
        if masked {
            self.edit_faces("Group from mask", Mesh::group_from_mask);
            self.status = "Group from mask: the masked faces are a new face group".into();
        } else {
            self.edit_faces("Group visible", Mesh::group_visible);
            self.status = "Group visible: nothing is masked, so the visible faces are a new face group".into();
        }
    }

    pub fn edit_faces(&mut self, label: &str, f: impl FnOnce(&mut Mesh)) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        let piece = self.scene.active_mut();
        let (groups, hidden) = (piece.mesh.groups().to_vec(), piece.mesh.hidden().to_vec());
        f(&mut piece.mesh);
        let id = piece.id;
        self.history.record_faces(label, id, groups, hidden);
        self.status = label.into();
    }

    fn edit_mask(&mut self, label: &str, f: impl Fn(f32) -> f32) {
        self.edit_mesh_mask(label, |mesh| mesh.mask.iter_mut().for_each(|m| *m = f(*m)));
    }

    /// An editor with one sphere in an 800×600 view, for tests elsewhere in the crate.
    #[cfg(test)]
    #[allow(clippy::field_reassign_with_default)]
    pub(crate) fn for_tests() -> Editor {
        let mut e = Editor::default();
        e.scene = Scene::new(Piece::new("Sphere", oxy_mesh::primitives::icosphere(4, 1.0)));
        e.canvas = [0.0, 0.0, 800.0, 600.0];
        e.camera = Camera::default();
        let bounds = e.scene.bounds();
        e.camera.frame(bounds);
        e
    }

    /// Turn following the mask on or off. Turning it on lets go of a pivot
    /// kept in place (a pivot you placed yourself stays).
    pub fn set_gizmo_pivot_follows(&mut self, on: bool) {
        self.gizmo_pivot_follows = on;
        if on && self.kept_pivot_of.take().is_some() {
            self.custom_gizmo_pivot = None;
            self.gizmo_pivot = None;
        }
        self.status = if on {
            "Gizmo pivot follows the mask".into()
        } else {
            "Gizmo pivot stays put when the mask changes".into()
        };
    }

    /// After an edit that changes the mask on its own (Insert Primitive
    /// masks what was there; Duplicate geometry masks the original): let the
    /// gizmo find its pivot again, if it follows the mask. With following
    /// off, the pivot it was keeping stays where it is (it used to jump
    /// to the inserted primitive, since clearing it made the gizmo find a
    /// new one from the new mask).
    fn forget_followed_pivot(&mut self) {
        self.gizmo_pivot = None;
        if self.gizmo_pivot_follows {
            self.custom_gizmo_pivot = None;
        }
    }

    /// Reset custom gizmo pivot and orientation to the unmasked geometry centre.
    pub fn reset_gizmo_pivot(&mut self) {
        self.kept_pivot_of = None;
        self.custom_gizmo_pivot = None;
        self.custom_gizmo_rotation = None;
        self.gizmo_pivot = None;
        self.status = "Gizmo pivot reset to unmasked centre".into();
    }

    /// Snap gizmo pivot to `point` and align primary (Z) axis to surface `normal`.
    pub fn snap_gizmo_to_surface(&mut self, point: Vec3, normal: Vec3) {
        self.custom_gizmo_pivot = Some(point);
        self.kept_pivot_of = None;
        self.custom_gizmo_rotation = Some(crate::gizmo_ops::basis_from_normal(normal));
        self.gizmo_pivot = None;
        self.status = "Gizmo aligned to surface normal".into();
    }

    /// Duplicate unmasked geometry within the active piece, mask the original geometry,
    /// and record the topology modification in history.
    pub fn duplicate_unmasked_geometry(&mut self) -> bool {
        if !self.need_piece() {
            return false;
        }
        let piece = self.scene.active();
        let weights = pose::weights(&piece.mesh);
        let unmasked_count = weights.iter().filter(|&&w| w > 0.0).count();
        if unmasked_count == 0 {
            self.status = "No unmasked geometry to duplicate".into();
            return false;
        }

        let Some(new_mesh) = piece.mesh.duplicate_unmasked() else {
            self.status = "No unmasked geometry to duplicate".into();
            return false;
        };

        if new_mesh.triangle_count() > triangle_cap(self.max_triangles) {
            self.status = format!(
                "Duplication would exceed maximum triangle limit {} (mesh has {})",
                self.max_triangles,
                new_mesh.triangle_count()
            );
            return false;
        }

        let piece = self.scene.active_mut();
        let id = piece.id;
        let prev_mesh = piece.replace_mesh(new_mesh);
        let prev_multires = piece.multires.take();
        self.history.record_topology("Duplicate geometry", id, prev_mesh, prev_multires);
        self.forget_followed_pivot();
        self.status = "Duplicated unmasked geometry".into();
        true
    }

    /// Insert a primitive shape at surface `anchor` oriented with +Y along `normal`,
    /// scaled by `scale`, respecting active symmetry transforms.
    ///
    /// Pre-existing vertices are 100% masked, the new primitive is unmasked and assigned
    /// a new polygroup ID. Recorded in undo history.
    /// The primitive placed at `anchor`, standing on `normal` and scaled by
    /// `scale`, with a copy for every symmetry transform. Used both for the
    /// live preview while dragging and for the insert on release, so what
    /// you see is what you get.
    pub fn primitive_geometry(
        &self,
        anchor: Vec3,
        normal: Vec3,
        scale: f32,
        shape: oxy_sculpt::InsertShape,
    ) -> oxy_mesh::Mesh {
        let prim_mesh = shape.build_mesh();
        let transforms = self.symmetry.transforms();
        let center = self.symmetry_center();
        let n = normal.normalize_or(Vec3::Y);
        let rot = if n.dot(Vec3::Y) < -0.9999 {
            glam::Quat::from_axis_angle(Vec3::X, std::f32::consts::PI)
        } else {
            glam::Quat::from_rotation_arc(Vec3::Y, n)
        };
        let mut positions = Vec::with_capacity(prim_mesh.positions.len() * transforms.len());
        let mut triangles = Vec::with_capacity(prim_mesh.triangles.len() * transforms.len());
        for sym_m in transforms {
            let is_mirror = sym_m.determinant() < 0.0;
            let base = positions.len() as u32;
            positions
                .extend(prim_mesh.positions.iter().map(|p| center + sym_m * (anchor - center + rot * (*p * scale))));
            triangles.extend(prim_mesh.triangles.iter().map(|t| {
                if is_mirror {
                    [t[0] + base, t[2] + base, t[1] + base]
                } else {
                    [t[0] + base, t[1] + base, t[2] + base]
                }
            }));
        }
        oxy_mesh::Mesh::new(positions, triangles)
    }

    pub fn commit_inserted_primitive(
        &mut self,
        anchor: Vec3,
        normal: Vec3,
        scale: f32,
        shape: oxy_sculpt::InsertShape,
    ) {
        if !self.need_piece() {
            return;
        }
        let piece = self.scene.active();
        let base_mesh = &piece.mesh;
        let prim_mesh = shape.build_mesh();

        let transforms = self.symmetry.transforms();
        let added_tris = prim_mesh.triangle_count() * transforms.len();
        if base_mesh.triangle_count() + added_tris > triangle_cap(self.max_triangles) {
            self.status = format!(
                "Inserting primitive would exceed maximum triangle limit {} (mesh has {})",
                self.max_triangles,
                base_mesh.triangle_count() + added_tris
            );
            return;
        }

        let combined_prim = self.primitive_geometry(anchor, normal, scale, shape);
        let new_mesh = base_mesh.insert_mesh(&combined_prim, glam::Affine3A::IDENTITY);

        let piece = self.scene.active_mut();
        let id = piece.id;
        let prev_mesh = piece.replace_mesh(new_mesh);
        let prev_multires = piece.multires.take();
        self.history.record_topology(format!("Insert {}", shape.label()), id, prev_mesh, prev_multires);
        self.forget_followed_pivot();
        self.status = format!("Inserted {} (pre-existing mesh masked)", shape.label());
    }

    /// Where the transform gizmo is drawn (canvas-local physical px), or
    /// None when it is off or there is nothing to move.
    pub fn gizmo_layout(&mut self) -> Option<pose::Layout> {
        let mode = self.gizmo?;
        let base_pivot = self.gizmo_base_pivot()?;
        // While dragging, the gizmo follows the transformed pivot.
        let (pivot, rot) = match &self.drag {
            Drag::PolyGizmo(g) => g.shown(),
            Drag::MultiGizmo(g) => (g.pivot + g.current.translate, Mat3::IDENTITY),
            Drag::Gizmo(g) => {
                if g.reposition_pivot {
                    (g.pivot + g.current.translate, g.current.linear * g.rotation)
                } else {
                    (g.pivot + g.current.translate, g.rotation)
                }
            }
            // Several pieces turn about the world axes.
            _ if self.poly_edit.is_none() && self.gizmo_pieces().len() > 1 => (base_pivot, Mat3::IDENTITY),
            _ if self.poly_edit.is_some() => (base_pivot, self.poly_gizmo_rotation()),
            _ => (base_pivot, self.custom_gizmo_rotation.unwrap_or(Mat3::IDENTITY)),
        };
        let size = self.canvas_size();
        let center = self.camera.project(pivot, size)?;
        let length = pose::HANDLE_PT * self.pixels_per_point * self.camera.world_per_pixel(pivot, size.y);
        let axis_dirs = [rot * Vec3::X, rot * Vec3::Y, rot * Vec3::Z];
        let ends = axis_dirs.map(|a| self.camera.project(pivot + a * length, size));
        let axes = ends.map(|e| e.filter(|e| e.distance(center) > 12.0 * self.pixels_per_point));
        let combined = mode == GizmoMode::Combined;
        // Plane squares for Move and Scale, hidden when seen edge-on.
        let planes: [Option<Vec2>; 3] = std::array::from_fn(|a| {
            if mode == GizmoMode::Rotate {
                return None;
            }
            let (b, c) = pose::plane_axes(a);
            let (u, v) = (ends[b]? - center, ends[c]? - center);
            let area = (u.x * v.y - u.y * v.x).abs();
            (area > 0.2 * u.length() * v.length() && u.length() > 1.0 && v.length() > 1.0)
                .then(|| self.camera.project(pivot + (axis_dirs[b] + axis_dirs[c]) * length * pose::PLANE_AT, size))
                .flatten()
        });
        // Rotate: rings around each axis, and an outer ring for the view
        // axis. The combined gizmo draws its rings a little inside the
        // arrow tips, so the tips stay free to grab.
        let ring_at = if combined { pose::COMBINED_RING_AT } else { 1.0 };
        let rings = (mode == GizmoMode::Rotate || combined).then(|| {
            let toward = if self.camera.orthographic {
                -self.camera.forward()
            } else {
                (self.camera.eye() - pivot).normalize_or(-self.camera.forward())
            };
            let step = std::f32::consts::TAU / pose::RING_SAMPLES as f32;
            let ring = |a: usize| {
                let (b, c) = pose::plane_axes(a);
                let (u, v) = (axis_dirs[b], axis_dirs[c]);
                let at = |t: f32| pivot + (u * t.cos() + v * t.sin()) * length * ring_at;
                let points: Vec<(Vec2, bool)> = (0..pose::RING_SAMPLES)
                    .map(|k| {
                        let w = at(k as f32 * step);
                        let s = self.camera.project(w, size).unwrap_or(center);
                        (s, (w - pivot).dot(toward) >= -0.05 * length)
                    })
                    .collect();
                let tangents: Vec<Vec2> = (0..pose::RING_SAMPLES)
                    .map(|k| {
                        let t = k as f32 * step;
                        let h = 0.01;
                        match (self.camera.project(at(t + h), size), self.camera.project(at(t - h), size)) {
                            (Some(p1), Some(p0)) => (p1 - p0) / (2.0 * h),
                            _ => Vec2::ZERO,
                        }
                    })
                    .collect();
                (points, tangents)
            };
            let (p0, t0) = ring(0);
            let (p1, t1) = ring(1);
            let (p2, t2) = ring(2);
            let length_px = pose::HANDLE_PT * self.pixels_per_point;
            pose::Rings { points: [p0, p1, p2], tangents: [t0, t1, t2], view_radius: length_px * 1.25 }
        });
        let (axes, planes) = if mode == GizmoMode::Rotate { ([None; 3], [None; 3]) } else { (axes, planes) };
        // The combined gizmo's scale cubes along each axis, and the even
        // scale circle round the centre.
        let cubes: [Option<Vec2>; 3] = std::array::from_fn(|a| {
            if !combined || axes[a].is_none() {
                return None;
            }
            self.camera.project(pivot + axis_dirs[a] * length * pose::CUBE_AT, size)
        });
        let scale_ring = combined.then_some(pose::SCALE_RING_PT * self.pixels_per_point);
        Some(pose::Layout { pivot, center, axes, planes, axis_dirs, length, rings, cubes, scale_ring })
    }

    /// The gizmo pivot when not dragging: the one you placed, or the mask
    /// edge / centre of what moves (cached per edit).
    pub(crate) fn gizmo_base_pivot(&mut self) -> Option<Vec3> {
        // In Poly Edit: the middle of the picked elements (none: no gizmo).
        if self.poly_edit.is_some() {
            return self.poly_gizmo_pivot();
        }
        // Several pieces picked: the middle of them all.
        if !self.piece_pick.is_empty() && self.gizmo_pieces().len() > 1 {
            return self.multi_gizmo_pivot();
        }
        let id = self.scene.try_active()?.id;
        // A pivot kept for another piece doesn't apply to this one.
        if self.kept_pivot_of.is_some_and(|k| k != id) {
            self.custom_gizmo_pivot = None;
            self.kept_pivot_of = None;
        }
        if let Some(p) = self.custom_gizmo_pivot {
            return Some(p);
        }
        if !self.gizmo_pivot_follows {
            // Found once, then kept: masking more or less doesn't move it.
            let mesh = &self.scene.active().mesh;
            let p = pose::pivot(mesh, &pose::weights(mesh));
            if p.is_some() {
                self.custom_gizmo_pivot = p;
                self.kept_pivot_of = Some(id);
            }
            return p;
        }
        let key = (self.scene.active().id, self.history.revision(), self.scene.active().mesh.vertex_count());
        match self.gizmo_pivot {
            Some((k, p)) if k == key => p,
            _ => {
                let mesh = &self.scene.active().mesh;
                let p = pose::pivot(mesh, &pose::weights(mesh));
                self.gizmo_pivot = Some((key, p));
                p
            }
        }
    }

    /// Start dragging a gizmo handle under `p` (window physical px).
    fn start_gizmo_drag(&mut self, p: Vec2) -> bool {
        let Some(layout) = self.gizmo_layout() else { return false };
        let local = self.canvas_local(p);
        let Some(handle) = layout.pick(local, pose::PICK_PT * self.pixels_per_point) else { return false };
        if self.job_blocks_active() {
            self.status = "Wait for the background job to finish before transforming this piece".into();
            return true;
        }

        let m = self.brush_roles();
        let is_ctrl = m.ctrl || self.modifiers.ctrl;
        let is_alt = m.alt || self.modifiers.alt;

        // Ctrl + Gizmo Drag: duplicate unmasked geometry
        if is_ctrl {
            let before = self.history.revision();
            if !self.duplicate_unmasked_geometry() {
                return true;
            }
            if self.history.revision() != before {
                self.gizmo_session_note_step();
            }
        }

        // What this handle does: for the combined gizmo, its own operation.
        let (mode, handle) = pose::operation(self.gizmo.unwrap_or(GizmoMode::Move), handle);
        let world_per_px = self.camera.world_per_pixel(layout.pivot, self.canvas_size().y);
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();

        // If Alt is held, we are repositioning the gizmo pivot without modifying mesh vertices.
        let reposition_pivot = is_alt;
        if !reposition_pivot {
            doc.history.begin(mode.label(), piece.id, &piece.mesh);
            for c in 0..piece.mesh.chunks.len() as u32 {
                doc.history.touch(&piece.mesh, c);
            }
        }

        let weights = pose::weights(&piece.mesh);
        let screen_axis = match (mode, handle) {
            // Rotate: the ring's tangent where it was grabbed, or (outer
            // ring) where it was grabbed relative to the pivot.
            (GizmoMode::Rotate, Handle::Axis(a)) => layout.rings.as_ref().and_then(|r| r.tangent_at(a, local)),
            (GizmoMode::Rotate, Handle::Center) => Some(local - layout.center),
            (_, Handle::Axis(a)) => layout.axes[a].map(|e| e - layout.center),
            _ => None,
        };
        let screen_plane = match handle {
            Handle::Plane(a) => {
                let (b, c) = pose::plane_axes(a);
                let size = self.canvas_size();
                let end = |i: usize| self.camera.project(layout.pivot + layout.axis_dirs[i] * layout.length, size);
                end(b).zip(end(c)).map(|(u, v)| (u - layout.center, v - layout.center))
            }
            _ => None,
        };
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        let mut affected_chunk_flags = vec![false; piece.mesh.chunks.len()];
        let mut has_soft_weights = false;
        for (v, &w) in weights.iter().enumerate() {
            if w > 0.0 {
                affected_chunk_flags[piece.mesh.vertex_chunk(v as u32) as usize] = true;
                if w < 1.0 {
                    has_soft_weights = true;
                }
            }
        }
        let affected_chunks: Vec<u32> =
            affected_chunk_flags.iter().enumerate().filter_map(|(c, &aff)| aff.then_some(c as u32)).collect();
        let original_chunk_aabbs: Vec<oxy_mesh::Aabb> = piece.mesh.chunks.iter().map(|c| c.aabb).collect();
        let current_rot = doc.custom_gizmo_rotation.unwrap_or(Mat3::IDENTITY);
        let original = piece.mesh.positions.clone();
        let original_normals = piece.mesh.normals.clone();
        // Moving the pivot itself (Alt) doesn't mirror anything.
        let mirror = if reposition_pivot { pose::GizmoMirror::NONE } else { self.gizmo_mirror() };

        self.drag = Drag::Gizmo(Box::new(GizmoDrag {
            mode,
            handle,
            start: p,
            pivot: layout.pivot,
            rotation: current_rot,
            axis_dirs: layout.axis_dirs,
            reposition_pivot,
            original,
            original_normals,
            original_chunk_aabbs,
            affected_chunks,
            has_soft_weights,
            weights,
            screen_axis,
            screen_plane,
            length: layout.length,
            world_per_px,
            current: pose::Transform::IDENTITY,
            queued_pos: None,
            mirror,
        }));
        if reposition_pivot {
            self.status = "Repositioning gizmo pivot (Alt held)".into();
        } else if is_ctrl {
            self.status = "Duplicated unmasked geometry: drag to transform".into();
        }
        true
    }

    /// Turn the gizmo on in `mode`, or off if it is already in that mode.
    pub fn toggle_gizmo(&mut self, mode: GizmoMode) {
        if self.gizmo != Some(mode) && !self.need_piece() {
            return;
        }
        self.gizmo = if self.gizmo == Some(mode) { None } else { Some(mode) };
        self.status = match self.gizmo {
            Some(m) => {
                format!("{} gizmo: drag an axis handle or the centre. Mask parts to hold them still.", m.label())
            }
            None => "Gizmo off".into(),
        };
    }

    /// Run a vertex color operation on the active piece, undoably.
    pub fn edit_color(&mut self, label: &str, f: impl FnOnce(&mut Mesh)) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        doc.history.begin_with(label, piece.id, &piece.mesh, true);
        for c in 0..piece.mesh.chunks.len() as u32 {
            doc.history.touch(&piece.mesh, c);
        }
        f(&mut piece.mesh);
        piece.mesh.mark_all_dirty();
        self.history.commit();
        self.status = label.into();
        if label != "Clear color" {
            self.reveal_vertex_color();
        }
    }

    /// View > Show vertex color: show or hide the colors over the material.
    pub fn toggle_vertex_color(&mut self) {
        self.view.show_vertex_color = !self.view.show_vertex_color;
        self.status = if self.view.show_vertex_color {
            "Showing vertex color".into()
        } else {
            "Vertex color hidden (it's kept): View > Shading > Show vertex color shows it again".into()
        };
    }

    /// Painting with vertex color hidden would show nothing: show it again,
    /// and say so.
    pub(crate) fn reveal_vertex_color(&mut self) {
        if !self.view.show_vertex_color {
            self.view.show_vertex_color = true;
            self.status = format!("{} (vertex color shown again)", self.status);
        }
    }

    /// Run a 2-manifold topology check on the active piece.
    pub fn check_manifold(&self) -> oxy_mesh::topo::ManifoldReport {
        match self.scene.try_active() {
            Some(p) => oxy_mesh::topo::check_manifold(&p.mesh),
            None => oxy_mesh::topo::ManifoldReport {
                is_manifold: true,
                boundary_edge_count: 0,
                non_manifold_edge_count: 0,
                degenerate_triangle_count: 0,
            },
        }
    }

    /// The active piece's topology report, computed again only when its
    /// triangles have changed (or another piece is active).
    pub fn manifold_report(&mut self) -> oxy_mesh::topo::ManifoldReport {
        let Some(piece) = self.scene.try_active() else {
            return self.check_manifold();
        };
        let key = (piece.id, piece.mesh.topology_version());
        match &self.diagnostics_cache {
            Some((k, r)) if *k == key => r.clone(),
            _ => {
                let r = self.check_manifold();
                self.diagnostics_cache = Some((key, r.clone()));
                r
            }
        }
    }

    /// Clean zero-area and degenerate triangles on the active piece, undoably.
    pub fn clean_mesh(&mut self) -> usize {
        if !self.need_piece() {
            return 0;
        }
        self.pointer_up();
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        doc.history.begin("Clean mesh", piece.id, &piece.mesh);
        for c in 0..piece.mesh.chunks.len() as u32 {
            doc.history.touch(&piece.mesh, c);
        }
        let removed = piece.mesh.clean_degenerate_triangles();
        if removed > 0 {
            doc.history.commit();
            self.status = format!("Removed {removed} degenerate triangles");
        } else {
            doc.history.cancel();
            self.status = "Mesh is already clean (0 degenerate triangles)".into();
        }
        removed
    }

    /// Run a mask operation on the active piece, undoably.
    pub fn edit_mesh_mask(&mut self, label: &str, f: impl FnOnce(&mut Mesh)) {
        if !self.need_piece() {
            return;
        }
        if !matches!(self.drag, Drag::Select { .. }) {
            self.pointer_up();
        }
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        doc.history.begin(label, piece.id, &piece.mesh);
        for c in 0..piece.mesh.chunks.len() as u32 {
            doc.history.touch(&piece.mesh, c);
        }
        f(&mut piece.mesh);
        piece.mesh.mark_all_dirty();
        doc.history.commit();
        self.status = label.into();
    }

    /// Mask the visible border of the active piece (issue #170): the edge of
    /// an open surface and the edge of what's left visible when part of it
    /// is hidden. Everything else that's visible is unmasked.
    pub fn mask_border(&mut self) {
        self.mask_feature(
            "Mask border",
            Mesh::mask_border,
            "No border: this piece is closed and nothing is hidden (hide part of it, or open it, first)",
        );
    }

    /// Mask the points where face groups meet on the active piece (issue
    /// #170). Everything else that's visible is unmasked.
    pub fn mask_group_borders(&mut self) {
        self.mask_feature(
            "Mask group borders",
            Mesh::mask_group_borders,
            "No group borders: everything visible is in one face group",
        );
    }

    /// Run a mask command that returns how many points it masked, as one
    /// undo step; when it masks nothing, leave the mask as it was and say why.
    fn mask_feature(&mut self, label: &str, f: impl FnOnce(&mut Mesh) -> usize, nothing: &str) {
        if !self.need_piece() {
            return;
        }
        self.pointer_up();
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        let before = piece.mesh.mask.clone();
        doc.history.begin(label, piece.id, &piece.mesh);
        for c in 0..piece.mesh.chunks.len() as u32 {
            doc.history.touch(&piece.mesh, c);
        }
        let n = f(&mut piece.mesh);
        if n == 0 {
            piece.mesh.mask = before;
            doc.history.cancel();
            self.status = nothing.into();
            return;
        }
        piece.mesh.mark_all_dirty();
        doc.history.commit();
        self.status = format!("{label}: {n} points masked");
    }

    /// Swap masked and unmasked on the visible surface. Hidden points keep
    /// their mask, so hiding part of a piece and inverting works on the
    /// visible part only.
    pub fn invert_mask(&mut self) {
        self.edit_visible_mask("Invert mask", |m| 1.0 - m);
    }

    /// Mask the whole visible surface (hidden points keep their mask).
    pub fn fill_mask(&mut self) {
        self.edit_visible_mask("Fill mask", |_| 1.0);
    }

    /// Change the mask of every visible point with `f`, as one undo step.
    fn edit_visible_mask(&mut self, label: &str, f: impl Fn(f32) -> f32) {
        self.edit_mesh_mask(label, |mesh| {
            for v in 0..mesh.vertex_count() {
                if !mesh.is_vertex_hidden(v as u32) {
                    mesh.mask[v] = f(mesh.mask[v]);
                }
            }
        });
    }

    pub fn clear_mask(&mut self) {
        self.edit_mask("Clear mask", |_| 0.0);
    }

    /// Frame every visible piece.
    /// Show or hide just the settings panel (#260). With every panel hidden
    /// (Tab), it brings them back with the settings panel showing.
    pub fn toggle_settings_panel(&mut self) {
        if !self.show_panels {
            self.show_panels = true;
            self.show_inspector = true;
        } else {
            self.show_inspector = !self.show_inspector;
        }
        self.status = if self.show_inspector {
            "Settings panel shown".into()
        } else {
            let key = self.keymap.primary(crate::keymap::CommandId::ToggleSettingsPanel);
            if key.is_empty() {
                "Settings panel hidden: the view strip's top button shows it".into()
            } else {
                format!("Settings panel hidden: {key} or the view strip's top button shows it")
            }
        };
    }

    pub fn frame(&mut self) {
        if self.frame_oxymorph() {
            return;
        }
        self.orbit_pivot = None;
        let bounds = self.scene.bounds();
        self.camera.frame(bounds);
    }

    /// Centre and frame the active piece (F), or every visible piece when
    /// the active one is hidden.
    pub fn frame_active(&mut self) {
        if self.viewing_shot().is_some() {
            self.frame_shot();
            return;
        }
        if self.frame_oxymorph() {
            return;
        }
        self.orbit_pivot = None;
        let draft = self.plugin_draft_bounds();
        if !draft.is_empty() {
            self.camera.frame(draft);
            self.status = "Framed the draft".into();
            return;
        }
        let Some(piece) = self.scene.try_active() else {
            // Nothing to fit: leave the camera where it is.
            return;
        };
        let visible = piece.visible && piece.mesh.triangle_count() > 0;
        let bounds = piece.mesh.bounds();
        let name = piece.name.clone();
        if visible {
            self.camera.frame(bounds);
            self.status = format!("Framed {name}");
        } else {
            self.frame();
            self.status = "Framed all visible pieces".into();
        }
    }

    fn frame_oxymorph(&mut self) -> bool {
        let Some(bounds) = self.oxymorph_compare_bounds() else { return false };
        self.orbit_pivot = None;
        self.camera.target = bounds.center();
        // All panes have the same height and view scale. Fit the narrower
        // source pane using the bounds projected onto the camera axes.
        let [_, _, w, h] = crate::oxymorph::ComparePane::A.rect(self.canvas_full);
        let aspect = (w / h.max(1.0)).max(0.05);
        let half = bounds.extent() * 0.5;
        let forward = self.camera.forward();
        let up = self.camera.up();
        let right = forward.cross(up);
        let fit_height = half.dot(up.abs()).max(half.dot(right.abs()) / aspect);
        let depth = if self.camera.orthographic { 0.0 } else { half.dot(forward.abs()) };
        self.camera.distance = (fit_height / (0.9 * (self.camera.fov_y * 0.5).tan()) + depth).clamp(1e-3, 1e5);
        self.status = "Framed A, Mix and B".into();
        true
    }

    pub fn adjust_radius(&mut self, factor: f32) {
        if self.radius_on_model && self.brush_radius_world > 0.0 {
            // Scale the size on the model; the on-screen size follows.
            let range = self.world_radius_range();
            let world = (self.brush_radius_world * factor).clamp(*range.start(), *range.end());
            let k = world / self.brush_radius_world;
            self.brush_radius_world = world;
            self.brush_radius_pt *= k;
            self.radius_pt_derived = self.brush_radius_pt;
            return;
        }
        self.brush_radius_pt = (self.brush_radius_pt * factor).clamp(2.0, 1000.0);
    }

    /// Open the slider for `kind` under the pointer, or close it if it is
    /// already open (pressing the key again).
    pub fn toggle_pointer_slider(&mut self, kind: SliderKind) -> CommandEffect {
        if self.pointer_slider.is_some_and(|s| s.kind == kind) {
            self.pointer_slider = None;
        } else if let Some(pos) = self.pointer {
            self.quick_menu = None;
            self.pointer_slider = Some(PointerSlider { kind, pos });
        }
        CommandEffect::None
    }

    /// Where the brush cursor's inner ring goes, as a fraction of the
    /// radius: about where the falloff is at half strength. Focal shift
    /// moves it out (firmer) or in (softer).
    pub fn focal_ring(&self) -> f32 {
        0.5f32.powf(1.0 / oxy_sculpt::shift_exponent(self.focal_shift))
    }

    pub fn adjust_strength(&mut self, delta: f32) {
        let k = self.brush_kind;
        let s = self.strength_mut(k);
        *s = (*s + delta).clamp(0.01, 1.0);
    }

    /// Run a keymap command. File commands are returned for the platform layer
    /// to show a dialog; everything else happens here.
    pub fn perform_command(&mut self, id: CommandId) -> CommandEffect {
        use CommandEffect as E;
        use CommandId as C;
        match id {
            C::Open => E::Open,
            C::Import => E::Import,
            C::Save => E::Save,
            C::SaveAs => E::SaveAs,
            C::Export => E::Export,
            C::Undo => {
                self.undo();
                E::None
            }
            C::Redo => {
                self.redo();
                E::None
            }
            C::UndoPiece => {
                self.undo_piece();
                E::None
            }
            C::LastStrokeAsCurve => {
                self.reopen_last_stroke(LastStrokeAs::Curve);
                E::None
            }
            C::ReplayLastStroke => {
                self.replay_last_stroke();
                E::None
            }
            C::RedoPiece => {
                self.redo_piece();
                E::None
            }
            C::CopyPiece => {
                self.copy_pieces();
                E::None
            }
            C::PastePiece => {
                self.paste_pieces();
                E::None
            }
            C::CommandPalette => {
                self.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Everything));
                E::None
            }
            C::BrushFinder => {
                self.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Brushes));
                E::None
            }
            C::QuickMenu => {
                if let Some(pos) = self.pointer {
                    self.quick_menu = Some(QuickMenu { pos, held: false });
                }
                E::None
            }
            C::Cancel => {
                self.cancel_drag();
                E::None
            }
            C::Brush1
            | C::Brush2
            | C::Brush3
            | C::Brush4
            | C::Brush5
            | C::Brush6
            | C::Brush7
            | C::Brush8
            | C::Brush9
            | C::Brush0 => {
                // While Poly Edit is open, the first four pick what it works
                // on: faces, edges, points, Auto (RFC 0023).
                if self.poly_edit.is_some()
                    && let Some(slot) = id.brush_slot().filter(|&s| s < 4)
                {
                    self.set_poly_mode(crate::polyedit::ElementMode::ALL[slot]);
                    return E::None;
                }
                // Shelf slots are 1–9 then 0, the same order as the number keys.
                let n = match id.brush_slot() {
                    Some(9) => 0,
                    Some(slot) => slot as u32 + 1,
                    None => 0,
                };
                if let Some(k) = self.brush_for_number_key(n) {
                    self.brush_kind = k;
                    self.status = format!("{} brush", k.label());
                }
                E::None
            }
            C::RadiusDown => {
                self.adjust_radius(1.0 / 1.15);
                E::None
            }
            C::RadiusUp => {
                self.adjust_radius(1.15);
                E::None
            }
            C::StrengthDown => {
                self.adjust_strength(-0.05);
                E::None
            }
            C::StrengthUp => {
                self.adjust_strength(0.05);
                E::None
            }
            C::SizeSlider => self.toggle_pointer_slider(SliderKind::Size),
            C::StrengthSlider => self.toggle_pointer_slider(SliderKind::Strength),
            C::PaintSlider => self.toggle_pointer_slider(SliderKind::PaintStrength),
            C::FocalSlider => self.toggle_pointer_slider(SliderKind::FocalShift),
            C::SymmetryX => {
                self.symmetry.x = !self.symmetry.x;
                self.status = format!("X symmetry {}", if self.symmetry.x { "on" } else { "off" });
                E::None
            }
            C::SelectionLasso => {
                if self.brush_kind.is_curve_cut() {
                    self.cut_shape = self.cut_shape.next();
                    self.select_curve = None;
                    self.status = format!("Cutter: {}", self.cut_shape.label().to_lowercase());
                } else if self.brush_kind == BrushKind::PaintGroups {
                    self.group_paint_shape = match self.group_paint_shape {
                        None => Some(SelectShape::Rectangle),
                        Some(SelectShape::Curve) => None,
                        Some(shape) => Some(shape.next()),
                    };
                    self.select_curve = None;
                    self.status =
                        format!("Paint Groups: {}", self.group_paint_shape.map_or("Freehand", SelectShape::label));
                } else {
                    self.selection_shape = self.selection_shape.next();
                    self.select_curve = None;
                    self.status = format!("Selection: {}", self.selection_shape.label().to_lowercase());
                }
                E::None
            }
            C::GizmoCycle => {
                // One gizmo for all three: arrows move, rings turn, cubes
                // scale. The gizmo bar still offers each on its own.
                self.gizmo = match self.gizmo {
                    None => Some(GizmoMode::Combined),
                    Some(_) => None,
                };
                self.status = match self.gizmo {
                    Some(_) => "Transform gizmo: arrows move, rings turn, cubes scale (the same key hides it)".into(),
                    None => "Gizmo off".into(),
                };
                E::None
            }
            C::GizmoMove => {
                self.toggle_gizmo(GizmoMode::Move);
                E::None
            }
            C::GizmoRotate => {
                self.toggle_gizmo(GizmoMode::Rotate);
                E::None
            }
            C::GizmoScale => {
                self.toggle_gizmo(GizmoMode::Scale);
                E::None
            }
            C::DrawMode => {
                self.gizmo = None;
                self.status = "Draw mode (sculpt)".into();
                E::None
            }
            C::Frame => {
                self.frame_active();
                E::None
            }
            C::ZoomIn => {
                self.zoom_view(1.0);
                E::None
            }
            C::ZoomOut => {
                self.zoom_view(-1.0);
                E::None
            }
            C::FrameAll => {
                self.frame();
                E::None
            }
            C::ViewFront => {
                self.camera.snap(0.0, 0.0);
                self.status = "Front view".into();
                E::None
            }
            C::ViewBack => {
                self.camera.snap(std::f32::consts::PI, 0.0);
                self.status = "Back view".into();
                E::None
            }
            C::ViewLeft => {
                self.camera.snap(-std::f32::consts::FRAC_PI_2, 0.0);
                self.status = "Left view".into();
                E::None
            }
            C::ViewRight => {
                self.camera.snap(std::f32::consts::FRAC_PI_2, 0.0);
                self.status = "Right view".into();
                E::None
            }
            C::ViewTop => {
                self.camera.snap(0.0, 1.55);
                self.status = "Top view".into();
                E::None
            }
            C::ViewBottom => {
                self.camera.snap(0.0, -1.55);
                self.status = "Bottom view".into();
                E::None
            }
            C::Orthographic => {
                self.camera.orthographic = !self.camera.orthographic;
                E::None
            }
            C::ShowGroups => {
                self.view.show_groups = !self.view.show_groups;
                E::None
            }
            C::Wireframe => {
                self.view.wireframe = !self.view.wireframe;
                E::None
            }
            C::WireGroups => {
                let active = self.view.wireframe || self.view.show_groups;
                self.view.wireframe = !active;
                self.view.show_groups = !active;
                self.status = format!("Wireframe + groups {}", if !active { "on" } else { "off" });
                E::None
            }
            C::TogglePanels => {
                // Tab is held to extend edges in the retopology tool.
                if self.retopo.is_none() {
                    self.show_panels = !self.show_panels;
                }
                E::None
            }
            C::ToggleSettingsPanel => {
                // Like Tab, Shift+Tab belongs to the retopology tool while it's open.
                if self.retopo.is_none() {
                    self.toggle_settings_panel();
                }
                E::None
            }
            C::Shortcuts => {
                self.show_shortcuts = !self.show_shortcuts;
                E::None
            }
            C::ShowMask => {
                self.view.show_mask = !self.view.show_mask;
                E::None
            }
            C::ClearMask => {
                self.clear_mask();
                E::None
            }
            C::InvertMask => {
                self.invert_mask();
                E::None
            }
            C::FillMask => {
                self.fill_mask();
                E::None
            }
            C::PolyRepeat => {
                self.poly_repeat();
                E::None
            }
            C::MaskGroup => {
                self.mask_group_under_pointer();
                E::None
            }
            C::Solo => {
                self.solo_active();
                E::None
            }
            C::AddLevel => {
                self.add_level();
                E::None
            }
            C::LevelUp => {
                self.step_level(1);
                E::None
            }
            C::LevelDown => {
                self.step_level(-1);
                E::None
            }
            C::Remesh => {
                self.remesh_active();
                E::None
            }
            C::GrowVisible => {
                self.edit_faces("Grow visible", |m| m.grow_visible(true));
                E::None
            }
            C::GrowAllVisible => {
                self.edit_faces("Grow all visibility", Mesh::grow_all_visible);
                E::None
            }
            C::GrowAllMask => {
                self.edit_mesh_mask("Grow all mask", Mesh::grow_all_mask);
                E::None
            }
            C::ShrinkVisible => {
                self.edit_faces("Shrink visible", |m| m.grow_visible(false));
                E::None
            }
            C::GroupVisible => {
                self.edit_faces("Group visible", oxy_mesh::Mesh::group_visible);
                E::None
            }
            C::GroupFromMask => {
                self.group_from_mask_or_visible();
                E::None
            }
            C::Guide => {
                self.guide.open = !self.guide.open;
                E::None
            }
            C::Preferences => {
                self.open_settings(SettingsTab::General);
                E::None
            }
            C::NewTab => {
                self.request_new_tab();
                E::None
            }
            C::CloseTab => {
                self.request_close_tab(self.active_document);
                E::None
            }
            C::NextTab => {
                self.next_tab();
                E::None
            }
            C::PrevTab => {
                self.prev_tab();
                E::None
            }
            C::ReopenClosedTab => {
                self.reopen_closed_tab();
                E::None
            }
            C::Tab1 => {
                self.jump_to_tab(0);
                E::None
            }
            C::Tab2 => {
                self.jump_to_tab(1);
                E::None
            }
            C::Tab3 => {
                self.jump_to_tab(2);
                E::None
            }
            C::Tab4 => {
                self.jump_to_tab(3);
                E::None
            }
            C::Tab5 => {
                self.jump_to_tab(4);
                E::None
            }
            C::Tab6 => {
                self.jump_to_tab(5);
                E::None
            }
            C::Tab7 => {
                self.jump_to_tab(6);
                E::None
            }
            C::Tab8 => {
                self.jump_to_tab(7);
                E::None
            }
            C::Tab9 => {
                self.jump_to_tab(8);
                E::None
            }
        }
    }
}

/// The cut plane and its copies under the symmetry transforms (mirror and
/// radial), so a cut on one side is repeated on the others. Copies that land
/// on a plane already in the list (a cut drawn exactly on the mirror plane
/// maps onto itself) are skipped: cutting the same plane from the other side
/// would remove or flatten both halves.
/// Even triangles all over (the analytic cylinder and cone have long
/// slivers and fan-shaped caps, which sculpt badly): a quick voxel remesh.
/// Edges come out very slightly rounded.
fn sculptable(coarse: Mesh) -> Mesh {
    sculptable_at(coarse, 110)
}

/// [`sculptable`] at a chosen remesh resolution.
pub(crate) fn sculptable_at(coarse: Mesh, resolution: u32) -> Mesh {
    let opts = RemeshOptions { resolution: resolution.clamp(8, 320), smooth_passes: 1, ..Default::default() };
    oxy_topo::voxel_remesh(&[&coarse], opts).unwrap_or(coarse)
}

/// Give `piece` a symmetry centre from its shape if it has none yet.
/// The scale for an import of size `imported` into a scene of size `scene`
/// (largest bounding-box side of each), or `None` to keep it as it is.
///
/// Mesh files carry no units: an STL in millimetres arrives tens of times
/// larger than the 1-unit starting sphere, a model in metres or inches can
/// be far smaller. When the import is more than 8× larger or smaller than
/// the scene, it is scaled by the power of ten (a unit conversion, like mm
/// to cm) that brings it closest to the scene's size.
/// Sizes offered for Capture from view, in pixels (square).
pub const CAPTURE_SIZES: [u32; 5] = [256, 512, 1024, 2048, 4096];

/// View depth of the nearest visible surface under each cell of a
/// `res`-square grid of the viewport with its top-left at `corner`, `side`
/// px wide, sampled at each cell's centre; `None` where nothing is.
///
/// The visible triangles are rasterized into a depth buffer rather than
/// ray-cast per cell: a 4096² capture of a 1.3M-triangle sculpt cast 16.7M
/// rays (about two minutes on four cores), while rasterizing touches each
/// triangle once. Depth is interpolated as 1/z across a triangle in a
/// perspective view (exact for perspective projection) and linearly in an
/// orthographic one. Both windings count, as for a ray; hidden faces and
/// triangles reaching behind the camera are skipped.
fn capture_depth(meshes: &[Mesh], camera: &Camera, size: Vec2, corner: Vec2, side: f32, res: u32) -> Vec<Option<f32>> {
    use rayon::prelude::*;
    let view_proj = camera.view_projection(size.x / size.y);
    let (eye, forward, ortho) = (camera.eye(), camera.forward(), camera.orthographic);
    let scale = res as f32 / side;
    // Every visible triangle in capture-pixel space: (x, y, view depth).
    let tris: Vec<[Vec3; 3]> = meshes
        .par_iter()
        .flat_map_iter(|m| {
            let projected: Vec<Option<Vec3>> = m
                .positions
                .iter()
                .map(|&p| {
                    let clip = view_proj * p.extend(1.0);
                    (clip.w > 1e-6).then(|| {
                        let ndc = clip.truncate() / clip.w;
                        let screen = Vec2::new((ndc.x + 1.0) * 0.5 * size.x, (1.0 - ndc.y) * 0.5 * size.y);
                        ((screen - corner) * scale).extend((p - eye).dot(forward))
                    })
                })
                .collect();
            m.triangles
                .iter()
                .zip(m.hidden())
                .filter(|(_, hidden)| !**hidden)
                .filter_map(move |(t, _)| {
                    Some([projected[t[0] as usize]?, projected[t[1] as usize]?, projected[t[2] as usize]?])
                })
                .collect::<Vec<_>>()
        })
        .collect();
    const BAND: u32 = 32;
    let bands: Vec<Vec<f32>> = (0..res.div_ceil(BAND))
        .into_par_iter()
        .map(|band| {
            let (y0, y1) = (band * BAND, ((band + 1) * BAND).min(res));
            let mut depth = vec![f32::INFINITY; ((y1 - y0) * res) as usize];
            for [a, b, c] in &tris {
                let lo = a.min(*b).min(*c);
                let hi = a.max(*b).max(*c);
                // Pixel centres at i + 0.5 inside the triangle's bounds.
                let (px0, px1) = ((lo.x - 0.5).ceil().max(0.0), (hi.x - 0.5).floor().min(res as f32 - 1.0));
                let (py0, py1) = ((lo.y - 0.5).ceil().max(y0 as f32), (hi.y - 0.5).floor().min(y1 as f32 - 1.0));
                if px0 > px1 || py0 > py1 {
                    continue;
                }
                let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
                if area.abs() < 1e-12 {
                    continue;
                }
                let inv_area = 1.0 / area;
                let (za, zb, zc) = if ortho { (a.z, b.z, c.z) } else { (1.0 / a.z, 1.0 / b.z, 1.0 / c.z) };
                for y in py0 as u32..=py1 as u32 {
                    let fy = y as f32 + 0.5;
                    for x in px0 as u32..=px1 as u32 {
                        let fx = x as f32 + 0.5;
                        let wa = ((b.x - fx) * (c.y - fy) - (b.y - fy) * (c.x - fx)) * inv_area;
                        let wb = ((c.x - fx) * (a.y - fy) - (c.y - fy) * (a.x - fx)) * inv_area;
                        let wc = 1.0 - wa - wb;
                        if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                            continue;
                        }
                        // Preserve a constant depth exactly on flat faces.
                        let z = za + wb * (zb - za) + wc * (zc - za);
                        let z = if ortho { z } else { 1.0 / z };
                        let d = &mut depth[((y - y0) * res + x) as usize];
                        if z < *d {
                            *d = z;
                        }
                    }
                }
            }
            depth
        })
        .collect();
    bands.into_iter().flatten().map(|z| z.is_finite().then_some(z)).collect()
}

/// Resolve depth to height, supersampling only the projected silhouette.
/// Four subpixel rays at a coverage transition soften the edge while keeping
/// interior detail at full resolution and avoiding a larger depth buffer.
fn capture_alpha_values(
    meshes: &[Mesh],
    camera: &Camera,
    size: Vec2,
    corner: Vec2,
    side: f32,
    res: u32,
) -> Option<Vec<f32>> {
    use rayon::prelude::*;

    let depth = capture_depth(meshes, camera, size, corner, side, res);
    let (near, far) = depth.iter().flatten().fold((f32::MAX, f32::MIN), |(lo, hi), &z| (lo.min(z), hi.max(z)));
    if near > far {
        return None;
    }
    let range = (far - near).max(1e-6);
    let height = |z: f32| 1.0 - 0.9 * ((z - near) / range).clamp(0.0, 1.0);
    let pixel = side / res as f32;
    let row = res as usize;
    let eye = camera.eye();
    let forward = camera.forward();
    Some(
        depth
            .par_iter()
            .enumerate()
            .map(|(index, value)| {
                let x = index % row;
                let y = index / row;
                let covered = value.is_some();
                let edge = (x > 0 && depth[index - 1].is_some() != covered)
                    || (x + 1 < row && depth[index + 1].is_some() != covered)
                    || (y > 0 && depth[index - row].is_some() != covered)
                    || (y + 1 < row && depth[index + row].is_some() != covered);
                if !edge {
                    return value.map_or(0.0, height);
                }

                let origin = corner + Vec2::new(x as f32, y as f32) * pixel;
                [(0.25, 0.25), (0.25, 0.75), (0.75, 0.25), (0.75, 0.75)]
                    .into_iter()
                    .map(|(dx, dy)| {
                        let (o, d) = camera.ray(origin + Vec2::new(dx, dy) * pixel, size);
                        meshes
                            .iter()
                            .filter_map(|mesh| mesh.raycast(o, d))
                            .map(|hit| (hit.point - eye).dot(forward))
                            .min_by(f32::total_cmp)
                            .map_or(0.0, height)
                    })
                    .sum::<f32>()
                    * 0.25
            })
            .collect(),
    )
}

/// Imports whose files add up to this many bytes or more are read off the
/// UI thread, on the same job the status bar already shows. Smaller ones
/// finish inline, so a couple of small files don't flash a progress line.
const IMPORT_BACKGROUND_BYTES: u64 = 1024 * 1024;

fn import_runs_on_worker(paths: &[PathBuf]) -> bool {
    // A small glTF descriptor can reference a much larger external buffer.
    if paths.iter().any(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gltf"))) {
        return true;
    }
    let bytes = paths.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum::<u64>();
    bytes >= IMPORT_BACKGROUND_BYTES
}

/// Case-insensitive file name, then the full path. Native file dialogs
/// and drag-and-drop lists do not promise click order, so a batch is
/// imported in the order a file list sorted by name would show.
fn order_import_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths = paths.to_vec();
    let key = |p: &Path| {
        p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_else(|| p.to_string_lossy().to_lowercase())
    };
    paths.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| a.cmp(b)));
    paths
}

fn read_imports(paths: &[PathBuf]) -> ImportRead {
    let mut loaded = Vec::new();
    let mut failed = Vec::new();
    for path in paths {
        match oxy_io::import_pieces(path) {
            Ok(parts) if !parts.is_empty() => {
                let parts = parts
                    .into_iter()
                    .map(|(name, mesh)| {
                        let inspection = oxy_mesh::topo::inspect_import(&mesh);
                        ImportedPart { name, mesh, inspection }
                    })
                    .collect();
                loaded.push(LoadedImport { path: path.clone(), parts });
            }
            Ok(_) => failed.push((path.clone(), "contains no pieces".into())),
            Err(e) => failed.push((path.clone(), e.to_string())),
        }
    }
    ImportRead { loaded, failed }
}

fn format_import_failures(failed: &[(PathBuf, String)]) -> String {
    failed
        .iter()
        .map(|(path, err)| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            format!("{name} ({err})")
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn import_status(
    files: usize,
    only_path: Option<&Path>,
    tris: usize,
    pieces: usize,
    failed: &[(PathBuf, String)],
    factor: Option<f32>,
) -> String {
    let piece_note = if pieces == 1 { String::new() } else { format!(", {pieces} pieces") };
    let what = if files == 1 {
        only_path.map(|p| p.display().to_string()).unwrap_or_else(|| "1 file".into())
    } else {
        format!("{files} files")
    };
    let mut status = match factor {
        Some(factor) if files == 1 => format!(
            "Imported {what} ({tris} triangles{piece_note}), scaled by {factor} to match the scene: its file uses other units. Undo once to keep its original size."
        ),
        Some(factor) => format!(
            "Imported {what} ({tris} triangles{piece_note}), scaled by {factor} to match the scene. Every file in the batch uses that one factor, taken from the batch's overall size (or the factor already chosen for this project), so the files keep their sizes relative to each other. Undo once to keep the original sizes."
        ),
        None => format!("Imported {what} ({tris} triangles{piece_note})"),
    };
    if !failed.is_empty() {
        status.push_str(". Could not read ");
        status.push_str(&format_import_failures(failed));
    }
    status
}

/// Longest side of a box, or 0 when it is empty (an empty scene, or a
/// mesh with no positions).
fn aabb_span(b: oxy_mesh::Aabb) -> f32 {
    if b.is_empty() { 0.0 } else { (b.max - b.min).max_element() }
}

/// A project, add-on or link manifest, which a drop opens rather than
/// imports as mesh pieces.
fn opens_as_document(path: &Path) -> bool {
    let ext = |e: &str| path.extension().is_some_and(|x| x.eq_ignore_ascii_case(e));
    ext(format::EXTENSION) || ext(oxy_plugin::addon::EXTENSION) || crate::bridge::is_manifest(path)
}

pub(crate) fn import_unit_scale(imported: f32, scene: f32) -> Option<f32> {
    const OUT_OF_SCALE: f32 = 8.0;
    if !(imported.is_finite() && scene.is_finite() && imported > 0.0 && scene > 0.0) {
        return None;
    }
    let ratio = imported / scene;
    if (1.0 / OUT_OF_SCALE..=OUT_OF_SCALE).contains(&ratio) {
        return None;
    }
    Some(10f32.powi(-(ratio.log10().round() as i32)))
}

fn ensure_symmetry_center(piece: &mut Piece) {
    if piece.symmetry_center.is_none() {
        piece.symmetry_center = Some(oxy_sculpt::estimate_symmetry_center(&piece.mesh.positions));
    }
}

fn symmetric_planes(
    transforms: &[glam::Mat3],
    center: Vec3,
    point: Vec3,
    normal: Vec3,
    size: f32,
) -> Vec<(Vec3, Vec3)> {
    let eps = (size * 1e-5).max(1e-7);
    let mut planes: Vec<(Vec3, Vec3)> = Vec::new();
    for m in transforms {
        let (p, n) = (center + *m * (point - center), (*m * normal).normalize_or(normal));
        let same = planes.iter().any(|&(q, k)| k.dot(n).abs() > 0.9999 && (p - q).dot(k).abs() < eps);
        if !same {
            planes.push((p, n));
        }
    }
    if planes.is_empty() {
        planes.push((point, normal));
    }
    planes
}
/// The triangle limit as a number to compare against: the setting's 0
/// means unlimited (Settings > Subdivision limit), not "no triangles".
pub(crate) fn triangle_cap(max_triangles: usize) -> usize {
    if max_triangles == 0 { usize::MAX } else { max_triangles }
}

/// How [`Editor::split_off`] names, labels and reports a split.
struct SplitOff {
    label: &'static str,
    /// Added to the piece's name for the part split off.
    suffix: &'static str,
    /// Status when every face would go, or none would.
    all: &'static str,
    none: &'static str,
    done: &'static str,
    /// Leave both parts unmasked (the mask chose the split).
    clear_mask: bool,
}

/// Human base meshes from Blender's Human Base Meshes bundle v1.4.0
/// (CC0 1.0, blender.org): the realistic female and male bodies, about
/// 10,600 quads each, with the bundle's face sets as face groups. Built
/// with `scripts/blend_meshes.py` and the `oxy-cli` `base_mesh` example;
/// see `crates/oxy-app/assets/base_meshes/README.md`.
const HUMAN_FEMALE: &[u8] = include_bytes!("../assets/base_meshes/human_female.oxb");
const HUMAN_MALE: &[u8] = include_bytes!("../assets/base_meshes/human_male.oxb");

/// The mesh of a bundled base-mesh project.
fn base_mesh(bytes: &[u8]) -> Mesh {
    let scene = oxy_doc::format::decode(bytes).expect("bundled base meshes are valid projects (tested)");
    scene.pieces.into_iter().next().expect("one piece").into_piece().mesh
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    #[test]
    fn presentation_material_and_camera_edits_are_undoable() {
        let mut ed = editor();
        ed.layout = crate::settings::UiLayout::Workspaces;
        ed.workspace.selected = crate::workspace::Workspace::Presentation;
        ed.canvas_full = [0.0, 0.0, 800.0, 600.0];
        let sculpt = ed.camera;
        let piece = ed.scene.active().id;
        let viewport_material = ed.scene.active().material.clone();
        let initial = ed.scene.active().render_material;
        let chrome = oxy_mesh::render_material::RenderMaterial { metallic: 1.0, roughness: 0.12, ..initial };
        ed.set_render_material(piece, chrome, true);
        ed.undo_scene();
        assert_eq!(ed.scene.active().render_material, initial);
        ed.redo_scene();
        assert_eq!(ed.scene.active().render_material, chrome);
        assert_eq!(ed.scene.active().material, viewport_material);
        ed.duplicate_active(None);
        assert_eq!(ed.scene.active().render_material, chrome);

        ed.create_shot(false);
        let shot = ed.scene.cameras.clone();
        ed.pointer = Some(Vec2::new(400.0, 300.0));
        ed.pointer_down(PointerButton::Primary);
        assert!(!ed.pointer_moved(Vec2::new(425.0, 320.0)));
        ed.pointer_up();
        assert_eq!(ed.scene.cameras, shot);
        ed.shot_unlocked = true;
        ed.pointer_down(PointerButton::Primary);
        assert!(ed.pointer_moved(Vec2::new(460.0, 330.0)));
        assert!(ed.pointer_moved(Vec2::new(475.0, 347.0)));
        ed.pointer_up();
        let moved = ed.scene.cameras.clone();
        assert_ne!(moved, shot);
        ed.undo_scene();
        assert_eq!(ed.scene.cameras, shot);
        ed.redo_scene();
        assert_eq!(ed.scene.cameras, moved);
        assert_eq!(ed.camera, sculpt);
    }

    #[test]
    fn presentation_camera_focus_and_framing_leave_the_sculpt_view_alone() {
        let mut e = editor();
        e.layout = crate::settings::UiLayout::Workspaces;
        e.workspace.selected = crate::workspace::Workspace::Presentation;
        e.canvas_full = [40.0, 60.0, 800.0, 600.0];
        let sculpt = e.camera;
        e.create_shot(false);
        let mut shot = e.scene.cameras.active().unwrap().clone();
        shot.output = [1080, 1920];
        shot.focal_mm = 65.0;
        e.change_shot(shot, false);
        let (camera, gate) = e.shot_render(e.canvas_full).unwrap();
        assert_eq!(gate, [271.25, 60.0, 337.5, 600.0]);
        assert_eq!(camera.eye(), sculpt.eye(), "changing lens or aspect keeps camera position");
        e.shot_focus_pick = true;
        e.pointer = Some(Vec2::new(440.0, 360.0));
        e.pointer_down(PointerButton::Primary);
        let depth = e.scene.cameras.active().unwrap().focus_depth;
        assert!(depth > 0.0 && depth < sculpt.distance);
        e.undo_scene();
        assert_eq!(e.scene.cameras.active().unwrap().focus_depth, sculpt.distance);
        e.redo_scene();
        assert_eq!(e.scene.cameras.active().unwrap().focus_depth, depth);
        e.frame_shot();
        e.orbit_by(Vec2::new(22.0, 14.0));
        e.zoom_camera(1.0);
        assert_eq!(e.camera, sculpt);

        let expected = e.scene.cameras.clone();
        let path = std::env::temp_dir().join(format!("oxy-presentation-camera-{}.oxb", std::process::id()));
        oxy_doc::format::save(&e.scene_data(), &path).unwrap();
        let mut reopened = editor();
        reopened.open(&path);
        assert_eq!(reopened.scene.cameras, expected);
        std::fs::remove_file(path).unwrap();
    }

    use super::*;

    #[test]
    fn split_view_swaps_cameras_per_active_pane() {
        let mut e = editor();
        e.canvas_full = [0.0, 0.0, 800.0, 400.0];
        e.set_split(crate::split_view::SplitLayout::LeftRight);
        assert!(e.split.is_split());
        e.camera.yaw = 1.0;
        e.camera_other.yaw = -1.0;
        e.activate_pane(1);
        assert_eq!(e.active_pane, 1);
        assert!((e.camera.yaw - (-1.0)).abs() < 1e-5);
        assert!((e.camera_other.yaw - 1.0).abs() < 1e-5);
        assert!((e.canvas[0] - 402.0).abs() < 2.0, "right pane x {:?}", e.canvas);
        e.activate_pane(0);
        assert!((e.camera.yaw - 1.0).abs() < 1e-5);
        e.set_split(crate::split_view::SplitLayout::Off);
        assert!(!e.split.is_split());
        assert_eq!(e.canvas, e.canvas_full);
    }

    #[test]
    fn split_view_press_reaches_inactive_pane_and_divider() {
        use crate::split_view::{SplitLayout, pane_rects};

        for layout in [SplitLayout::LeftRight, SplitLayout::TopBottom] {
            let mut e = editor();
            e.canvas_full = [20.0, 30.0, 800.0, 600.0];
            e.set_split(layout);
            let [x, y, w, h] = pane_rects(layout, e.canvas_full, e.split_ratio)[1];
            e.pointer = Some(Vec2::new(x + w * 0.5, y + h * 0.5));
            assert!(!e.pointer_in_canvas());
            assert!(e.pointer_in_full_canvas());
            e.pointer_down(PointerButton::Middle);
            assert_eq!(e.active_pane, 1);
            assert!(matches!(e.drag, Drag::Orbit));
            e.pointer_up();

            let [x, y, w, h] = e.canvas_full;
            e.pointer = Some(Vec2::new(x + w * 0.5, y + h * 0.5));
            assert!(e.pointer_in_full_canvas());
            e.pointer_down(PointerButton::Primary);
            assert!(e.split_dragging);
        }
    }

    #[test]
    fn hierarchy_commands_select_join_and_merge_a_branch() {
        // #414: Select, Join and Merge + remesh hierarchy from the Pieces
        // list's right-click menu.
        let tree = || {
            let mut e = editor();
            let ball = |name: &str, x: f32| {
                let mut m = primitives::icosphere(2, 0.5).to_data();
                m.positions.iter_mut().for_each(|p| p.x += x);
                Piece::new(name, Mesh::from_data(m))
            };
            let mut scene = Scene::new(ball("Body", 0.0));
            scene.pieces.push(ball("Arm", 0.8));
            scene.pieces.push(ball("Hand", 1.6));
            scene.pieces.push(ball("Hat", -0.8));
            e.replace_document(scene, None);
            let id = |e: &Editor, n: &str| e.scene.pieces.iter().find(|p| p.name == n).unwrap().id;
            let (body, arm, hand) = (id(&e, "Body"), id(&e, "Arm"), id(&e, "Hand"));
            assert!(e.set_piece_parent(arm, Some(body)));
            assert!(e.set_piece_parent(hand, Some(arm)));
            e
        };
        let index = |e: &Editor, n: &str| e.scene.pieces.iter().position(|p| p.name == n).unwrap();

        let mut e = tree();
        e.select_hierarchy(index(&e, "Body"));
        let mut names: Vec<String> = e
            .selected_piece_ids()
            .iter()
            .map(|&id| e.scene.pieces[e.scene.index_of(id).unwrap()].name.clone())
            .collect();
        names.sort();
        assert_eq!(names, ["Arm", "Body", "Hand"], "the branch, not the hat");

        let mut e = tree();
        e.join_hierarchy(index(&e, "Body"));
        let names: Vec<&str> = e.scene.pieces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(e.scene.pieces.len(), 2, "body, arm and hand joined: {names:?}");
        assert!(names.contains(&"Hat"));
        e.undo();
        assert_eq!(e.scene.pieces.len(), 4, "one undo step");

        let mut e = tree();
        e.merge_hierarchy(index(&e, "Arm"));
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 3, "arm and hand fused into one");
    }

    #[test]
    fn duplicates_keep_subdivision_levels() {
        // #366: Duplicate and Mirror duplicate dropped the levels.
        let mut e = editor();
        let offset = Vec3::new(2.0, 3.0, 4.0);
        let mut data = primitives::icosphere(2, 1.0).to_data();
        data.positions.iter_mut().for_each(|p| *p += offset);
        let piece = Piece { symmetry_center: Some(offset), ..Piece::new("Ball", Mesh::from_data(data)) };
        e.replace_document(Scene::new(piece), None);
        e.add_level();
        wait_job(&mut e);
        e.add_level();
        wait_job(&mut e);
        e.step_level(-1);
        wait_job(&mut e);
        let (levels, active) = (e.scene.active().multires.as_ref().unwrap().level_count(), 1);
        for (axis, expected) in [
            (None, offset),
            (Some(Axis::X), Vec3::new(-2.0, 3.0, 4.0)),
            (Some(Axis::Y), Vec3::new(2.0, -3.0, 4.0)),
            (Some(Axis::Z), Vec3::new(2.0, 3.0, -4.0)),
        ] {
            e.scene.set_active(0);
            e.duplicate_active(axis);
            let copy = e.scene.active();
            let mr = copy.multires.as_ref().expect("the copy keeps its levels");
            assert_eq!((mr.level_count(), mr.active()), (levels, active), "axis {axis:?}");
            assert!(mr.is_bound_to(&copy.mesh));
            assert!((copy.mesh.bounds().center() - expected).length() < 1e-4, "axis {axis:?}");
            assert_eq!(copy.symmetry_center, Some(expected));
            assert!(copy.mesh.signed_volume() > 0.0, "faces point out");
        }
        // The copy can step up and down like the original.
        e.step_level(1);
        wait_job(&mut e);
        assert_eq!(e.multires_level(), Some((2, 3)));
    }

    #[test]
    fn a_long_lens_then_zooming_in_never_puts_the_camera_inside_the_model() {
        // #419: at 200 mm, zooming in toward the orbit target (the model's
        // centre) passed the camera through the front of the model, and
        // going back to 50 mm kept it inside.
        let mut e = Editor::default();
        e.canvas = [0.0, 0.0, 800.0, 600.0];
        e.frame();
        let bounds = e.scene.active().mesh.bounds();
        let (centre, radius) = (bounds.center(), bounds.extent().max_element() * 0.5);
        let outside = |e: &Editor| (e.camera.eye() - centre).length() > radius;
        e.set_focal_mm(200.0);
        for _ in 0..80 {
            e.scroll(1.0);
            assert!(outside(&e), "zoomed into the model: eye {:?}", e.camera.eye());
        }
        e.set_focal_mm(50.0);
        assert!(outside(&e), "a shorter lens put the camera inside the model");
        for _ in 0..40 {
            e.scroll(1.0);
            assert!(outside(&e));
        }
        // Far out, zooming in a little doesn't move the orbit centre.
        let mut far = Editor::default();
        far.canvas = [0.0, 0.0, 800.0, 600.0];
        far.frame();
        let target = far.camera.target;
        far.scroll(1.0);
        assert_eq!(far.camera.target, target);
    }

    #[test]
    fn export_without_an_extension_takes_the_chosen_type() {
        let p = Path::new("/tmp/robot");
        assert_eq!(ExportFormat::Stl.with_default_extension(p), Path::new("/tmp/robot.stl"));
        assert_eq!(ExportFormat::Threemf.with_default_extension(p), Path::new("/tmp/robot.3mf"));
        let typed = Path::new("/tmp/robot.obj");
        assert_eq!(ExportFormat::Stl.with_default_extension(typed), typed, "a typed extension wins");
    }

    fn editor() -> Editor {
        let mut e = Editor::default();
        e.scene = Scene::new(Piece::new("Sphere", primitives::icosphere(4, 1.0)));
        e.canvas = [0.0, 0.0, 800.0, 600.0];
        e.camera = Camera::default();
        let bounds = e.scene.bounds();
        e.camera.frame(bounds);
        e
    }

    #[test]
    fn retopo_strip_preview_resizes_and_commits_as_one_edit() {
        use crate::retopo::DrawMode;
        let mut e = editor();
        e.start_retopo();
        e.retopo.as_mut().unwrap().mode = DrawMode::Strip;

        let start = Vec2::new(325.0, 300.0);
        e.pointer = Some(start);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(395.0, 285.0));
        e.pointer_moved(Vec2::new(475.0, 300.0));
        e.pointer_released();

        let r = e.retopo.as_ref().unwrap();
        let preview = r.strip.as_ref().and_then(|p| p.rows.as_ref()).unwrap_or_else(|| panic!("{}", e.status));
        assert_eq!(preview.len(), 13);
        let width = preview[0].sides[0].distance(preview[0].sides[1]);
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(!e.can_undo());

        let r = e.retopo.as_mut().unwrap();
        r.strip_segments = 6;
        r.strip_width = 16.0;
        e.retopo_refresh_strip();
        let r = e.retopo.as_ref().unwrap();
        let preview = r.strip.as_ref().and_then(|p| p.rows.as_ref()).unwrap_or_else(|| panic!("{}", e.status));
        assert_eq!(preview.len(), 7);
        assert!(preview[0].sides[0].distance(preview[0].sides[1]) < width);

        e.retopo_apply_strip();
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 6, "{}", e.status);
        assert!(e.retopo.as_ref().unwrap().strip.is_none());
        assert_eq!(e.scene.pieces.len(), 2);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(!e.can_undo());
        e.redo();
        assert_eq!(e.retopo_cage().unwrap().quad_count(), 6);
    }

    #[test]
    fn retopo_strip_can_cancel_and_rejects_a_stale_surface() {
        use crate::retopo::DrawMode;
        let mut e = editor();
        e.start_retopo();
        e.retopo.as_mut().unwrap().mode = DrawMode::Strip;
        let draw = |ed: &mut Editor| {
            ed.pointer = Some(Vec2::new(325.0, 300.0));
            ed.pointer_down(PointerButton::Primary);
            ed.pointer_moved(Vec2::new(475.0, 300.0));
            ed.pointer_released();
        };
        draw(&mut e);
        assert!(e.retopo_cancel_strip());
        e.retopo_apply_strip();
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(!e.can_undo());

        draw(&mut e);
        assert!(e.retopo.as_ref().unwrap().strip.as_ref().unwrap().rows.is_some());
        let mesh = &mut e.scene.active_mut().mesh;
        mesh.set_hidden(vec![true; mesh.triangle_count()]);
        e.retopo_apply_strip();
        assert!(e.retopo.as_ref().unwrap().strip.is_none());
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(!e.can_undo());
    }

    #[test]
    fn opening_screenshot_export_keeps_the_scene_and_view() {
        use crate::snapshot::{Area, Format, Options};
        let mut e = editor();
        let before = e.camera;
        e.open_screenshot_export();
        assert_eq!(e.screenshot_options, Some(Options { area: Area::Viewport, format: Format::Png }));
        assert!(!e.is_modified());
        assert!(!e.can_undo());
        assert_eq!(e.camera.eye(), before.eye());
        assert_eq!(e.camera.target, before.target);
    }

    fn center(e: &mut Editor) {
        e.pointer = Some(Vec2::new(400.0, 300.0));
    }

    #[test]
    fn oxymorph_session_belongs_to_its_project() {
        let mut e = editor();
        e.oxymorph_open();
        assert!(e.oxymorph.is_some());
        let a = e.active_document;
        let b = e.new_tab("sphere");
        assert_ne!(a, b);
        assert!(e.oxymorph.is_none());
        e.switch_tab(a);
        assert!(e.oxymorph.is_some());
    }

    #[test]
    fn oxymorph_project_resumes_a_pinned_mix_after_meshes_are_reordered() {
        use crate::oxymorph::ComparePane;
        use oxy_mesh::{morph::MixBrush, multires::Multires};

        let dir = std::env::temp_dir().join(format!("oxy-morph-round-trip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mix.oxb");
        let mut e = editor();
        e.canvas_full = [35.0, 55.0, 1000.0, 480.0];
        let base = primitives::icosphere(3, 1.0);
        let mut levels = Multires::new(&base);
        let mesh = Mesh::from_data(levels.add_level(&base));
        levels.bind(&mesh);
        e.scene = Scene::new(Piece { multires: Some(levels), ..Piece::new("A", mesh) });
        e.oxymorph_open();
        e.oxymorph_fork();
        // Rotation changes the spatial sort when the file loads. A also
        // saves in subdivision order, which differs from its runtime order.
        let shifted: Vec<_> =
            e.scene.active().mesh.positions.iter().map(|p| Vec3::new(p.z, p.y, -p.x) + Vec3::X * 0.2).collect();
        e.scene.active_mut().mesh.replace_positions(shifted);
        e.oxymorph_set_compare(true);
        e.camera.yaw = 0.21;
        assert!(e.save(&path), "{}", e.status);
        assert!(!e.is_modified());
        let revision = e.history.revision();
        e.oxymorph.as_mut().unwrap().set_brush(Some(MixBrush::KeepB));
        let [x, y, w, h] = e.canvas;
        e.pointer = Some(Vec2::new(x + w * 0.5, y + h * 0.5));
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::OxyMorphPaint));
        e.pointer_up();
        assert_eq!(e.history.revision(), revision);
        assert!(e.is_modified(), "paint-only edits must prompt for saving");
        assert!(e.documents[e.active_document].needs_autosave());
        assert!(e.save(&path), "{}", e.status);

        let saved = format::load(&path).unwrap();
        let morph = saved.oxymorph.as_ref().unwrap();
        let (a_src, b_src) = (&saved.pieces[morph.a as usize].mesh, &saved.pieces[morph.b as usize].mesh);
        let expected: Vec<_> = morph
            .weights
            .iter()
            .zip(&a_src.positions)
            .enumerate()
            .map(|(v, (&pins, &a))| pins.position(a, morph.binding.sample(v, &b_src.positions), morph.mix))
            .collect();
        let pinned = morph.weights.iter().position(|weight| weight.pins()[1] == 1.0).unwrap();
        let mut reopened = editor();
        reopened.canvas_full = e.canvas_full;
        assert!(reopened.open_project_now(&path), "{}", reopened.status);
        let (pane, [a, b]) = reopened.oxymorph_comparison().unwrap();
        assert_eq!(pane, ComparePane::Mix);
        assert_eq!(reopened.camera.yaw, 0.21);
        assert!(reopened.scene.get(a).unwrap().multires.is_some());
        assert!(!reopened.is_modified(), "opening a mix is not an edit");
        let a_order = reopened.scene.get(a).unwrap().mesh.source_vertices().to_vec();
        let a_index = a_order.iter().position(|&v| v as usize == pinned).unwrap();
        let oxy_doc::MorphBinding::Exact(indices) = &morph.binding else { panic!("fork should keep an exact match") };
        let b_saved = indices[pinned];
        let b_mesh = &mut reopened.scene.get_mut(b).unwrap().mesh;
        let b_index = b_mesh.source_vertices().iter().position(|&v| v == b_saved).unwrap();
        for (&rendered, &v) in reopened.oxymorph_preview_mesh_mut().unwrap().positions.iter().zip(&a_order) {
            assert_eq!(rendered, expected[v as usize]);
        }
        let b_mesh = &mut reopened.scene.get_mut(b).unwrap().mesh;
        b_mesh.positions[b_index] += Vec3::Y * 0.13;
        b_mesh.update_after_move(&[b_index as u32]);
        let moved = b_mesh.positions[b_index];
        reopened.oxymorph_refresh_comparison();
        assert_eq!(reopened.oxymorph_preview_mesh_mut().unwrap().positions[a_index], moved);

        let mut bad = saved;
        let bad_morph = bad.oxymorph.as_mut().unwrap();
        let oxy_doc::MorphBinding::Exact(indices) = &mut bad_morph.binding else { panic!("expected an exact match") };
        indices[1] = indices[0];
        format::save(&bad, &path).unwrap();
        assert!(reopened.open_project_now(&path), "{}", reopened.status);
        assert!(reopened.oxymorph.is_none());
        assert_eq!(reopened.scene.pieces.len(), 2);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn oxymorph_comparison_routes_sculpting_pin_paint_and_undo() {
        use crate::oxymorph::ComparePane;
        use oxy_mesh::morph::MixBrush;

        let mut e = editor();
        e.canvas_full = [35.0, 55.0, 1000.0, 480.0];
        let a = e.scene.active().id;
        let original = e.scene.active().mesh.positions.clone();
        let topology = e.scene.active().mesh.topology_version();
        e.oxymorph_open();
        e.oxymorph_fork();
        let b = e.scene.active().id;
        e.scene.get_mut(a).unwrap().visible = false;
        e.symmetry.x = false;
        e.brush_kind = BrushKind::Draw;
        e.dyntopo = true;
        e.oxymorph_set_compare(true);
        let center_of = |pane: ComparePane, full| {
            let [x, y, w, h] = pane.rect(full);
            Vec2::new(x + w / 2.0, y + h / 2.0)
        };
        let mix_at = center_of(ComparePane::Mix, e.canvas_full);
        let a_at = center_of(ComparePane::A, e.canvas_full);
        let b_at = center_of(ComparePane::B, e.canvas_full);

        e.oxymorph.as_mut().unwrap().set_brush(Some(MixBrush::KeepB));
        e.pointer = Some(mix_at);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::OxyMorphPaint));
        e.pointer_up();
        assert!(e.oxymorph_can_history(false).unwrap());
        let pinned_before = e.oxymorph_preview_mesh_mut().unwrap().positions.clone();

        e.pointer = Some(b_at);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Stroke { dyn_topo: None, .. }));
        assert_eq!(e.scene.active().id, b);
        e.pointer_moved(b_at + Vec2::new(10.0, 0.0));
        e.flush_drag();
        assert_eq!(e.oxymorph_comparison(), Some((ComparePane::B, [a, b])));
        e.oxymorph_refresh_comparison();
        let painted_b = e.scene.active().mesh.positions.clone();
        let live = &e.oxymorph_preview_mesh_mut().unwrap().positions;
        assert!(live.iter().zip(&painted_b).zip(&original).any(|((mix, b), orig)| mix == b && b != orig));
        assert_ne!(live, &pinned_before);
        assert_eq!(e.scene.active().mesh.topology_version(), topology);
        e.pointer_up();
        e.undo();
        assert_eq!(e.scene.get(b).unwrap().mesh.positions, original);
        assert!(e.dyntopo, "comparison does not change the user's setting");

        e.pointer = Some(a_at);
        e.pointer_down(PointerButton::Primary);
        assert_eq!(e.scene.active().id, a);
        assert!(matches!(e.drag, Drag::Stroke { .. }), "comparison shows hidden endpoints");
        e.pointer_up();
        assert_ne!(e.scene.get(a).unwrap().mesh.positions, original);
        assert_eq!(e.scene.get(b).unwrap().mesh.positions, original);
        assert!(!e.scene.get(a).unwrap().visible);

        e.oxymorph_refresh_comparison();
        e.oxymorph_focus(ComparePane::Mix);
        assert_eq!(e.canvas, ComparePane::Mix.rect(e.canvas_full));
        let revision = e.history.revision();
        e.undo();
        assert_eq!(e.history.revision(), revision);
        assert!(e.oxymorph_can_history(true).unwrap());
    }

    #[test]
    fn oxymorph_comparison_uses_one_camera_and_restores_existing_layout() {
        use crate::{oxymorph::ComparePane, split_view::SplitLayout};

        let mut e = editor();
        e.canvas_full = [50.0, 20.0, 800.0, 600.0];
        e.set_split(SplitLayout::TopBottom);
        e.oxymorph_open();
        e.oxymorph_fork();
        e.oxymorph_set_compare(true);
        let initial_yaw = e.camera.yaw;
        e.oxymorph_focus(ComparePane::A);
        e.orbit_by(Vec2::new(20.0, 0.0));
        let yaw = e.camera.yaw;
        assert_ne!(yaw, initial_yaw);
        e.oxymorph_focus(ComparePane::B);
        assert_eq!(e.camera.yaw, yaw);
        assert_eq!(e.canvas, ComparePane::B.rect(e.canvas_full));
        let project = e.active_document;
        let tab = e.add_tab("sphere");
        assert!(e.oxymorph_comparison().is_none());
        e.switch_tab(project);
        assert_eq!(e.oxymorph_comparison().unwrap().0, ComparePane::B);
        assert_eq!(e.camera.yaw, yaw);
        e.oxymorph_set_compare(false);
        assert_eq!(e.split, SplitLayout::TopBottom);
        assert_eq!(e.canvas, [50.0, 20.0, 800.0, 298.0]);
        assert_ne!(tab, project);
    }

    #[test]
    fn oxymorph_drag_is_one_undo_step_and_escape_cancels() {
        use oxy_mesh::morph::MixBrush;

        let mut e = editor();
        let a = e.scene.active().id;
        let original = e.scene.active().mesh.positions.clone();
        e.oxymorph_open();
        e.oxymorph_fork();
        let b = e.scene.active().id;
        let shifted: Vec<_> = original.iter().map(|p| *p + Vec3::X * 0.15).collect();
        e.scene.active_mut().mesh.replace_positions(shifted.clone());
        e.oxymorph_refresh();
        let unpainted = e.preview_mesh_mut().unwrap().positions.clone();
        assert!(!e.can_undo());
        e.oxymorph.as_mut().unwrap().set_brush(Some(MixBrush::KeepB));
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::OxyMorphPaint));
        for x in [416.0, 435.0, 460.0] {
            assert!(e.pointer_moved(Vec2::new(x, 300.0)));
        }
        e.pointer_released();
        let painted = e.preview_mesh_mut().unwrap().positions.clone();
        assert_ne!(painted, unpainted);
        assert!(painted.iter().zip(&shifted).any(|(p, b)| p == b));
        assert!(painted.iter().zip(&unpainted).any(|(p, u)| p == u));
        let revision = e.history.revision();
        e.undo();
        assert_eq!(e.preview_mesh_mut().unwrap().positions, unpainted);
        assert!(!e.can_undo());
        assert!(e.can_redo());
        e.redo();
        assert_eq!(e.preview_mesh_mut().unwrap().positions, painted);

        e.oxymorph.as_mut().unwrap().set_brush(Some(MixBrush::Erase));
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        assert_ne!(e.preview_mesh_mut().unwrap().positions, painted);
        e.cancel_drag();
        assert_eq!(e.preview_mesh_mut().unwrap().positions, painted);
        assert_eq!(e.scene.get(a).unwrap().mesh.positions, original);
        assert_eq!(e.scene.get(b).unwrap().mesh.positions, shifted);
        assert_eq!(e.history.revision(), revision);
    }

    /// An editor with the bundled in-app plugins loaded from a temporary
    /// folder named `tag`, and the slot of plugin `name`.
    fn with_bundled_plugins(tag: &str, name: &str) -> (Editor, usize, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("oxy-app-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::wasm_plugins::install_examples(&dir);
        let mut e = editor();
        e.load_wasm_plugins_from(&dir);
        assert!(e.wasm_plugin_errors.is_empty(), "{:?}", e.wasm_plugin_errors);
        let slot = e.wasm_plugins.iter().position(|p| p.name == name).expect("bundled plugin");
        (e, slot, dir)
    }

    #[test]
    fn viewport_xray_preserves_sculpt_and_retopology_hits() {
        let mut ed = editor();
        let pixel = Vec2::new(400.0, 300.0);
        let (origin, direction) = ed.camera.ray(pixel, ed.canvas_size());
        let (piece, hit) = ed.pick_piece(origin, direction).unwrap();
        let sculpt_hit = ed.surface_hit_at(pixel).unwrap().point;
        ed.start_retopo();
        let retopo_hit = ed.retopo_surface_at(pixel).unwrap();
        ed.view.xray = true;
        ed.view.xray_opacity = 0.0;
        let (shown_piece, shown_hit) = ed.pick_piece(origin, direction).unwrap();
        assert_eq!((shown_piece, shown_hit.point), (piece, hit.point));
        assert_eq!(ed.surface_hit_at(pixel).unwrap().point, sculpt_hit);
        assert_eq!(ed.retopo_surface_at(pixel), Some(retopo_hit));
        ed.scene.active_mut().visible = false;
        assert!(ed.pick_piece(origin, direction).is_none());
    }

    #[test]
    fn alt_click_picks_the_front_piece_when_both_pieces_hit() {
        let mut e = editor();
        center(&mut e);
        let (origin, direction) = e.camera.ray(e.canvas_local(e.pointer.unwrap()), e.canvas_size());
        let original = e.scene.active().id;
        let mesh = primitives::icosphere(2, 0.4);
        let hit = e.scene.active().mesh.raycast(origin, direction).unwrap();
        let offset = hit.point - direction * 0.2;
        let mut front = Piece::new("Front", mesh);
        front.mesh.replace_positions(front.mesh.positions.iter().map(|&point| point + offset).collect());
        let front_id = front.id;
        e.add_piece(front, "Add foreground piece");
        let back = e.scene.index_of(original).unwrap();
        e.scene.set_active(back);
        e.modifiers.alt = true;
        let revision = e.history.revision();
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert_eq!(e.scene.active().id, front_id);
        assert_eq!(e.history.revision(), revision, "selection creates no brush edit");
    }

    #[test]
    fn plugin_preview_shows_the_result_and_accept_applies_it_once() {
        let (mut e, slot, dir) = with_bundled_plugins("preview", "Group by Height");
        let before = e.scene.active().mesh.clone();
        let revision = e.history.revision();
        // A preview command opens the panel and runs without touching the piece.
        e.run_wasm_plugin(slot, 0);
        assert!(e.wasm_plugins[slot].show_panel);
        wait_job(&mut e);
        assert_eq!(e.scene.active().mesh.groups(), before.groups(), "nothing applied yet");
        assert_eq!(e.history.revision(), revision);
        let shown = e.preview_mesh_mut().expect("the preview is drawn").groups().to_vec();
        assert_eq!(e.preview_in_place(), Some(e.scene.active().id), "in place of the piece");
        let bands = |g: &[u32]| g.iter().copied().collect::<std::collections::BTreeSet<_>>().len();
        assert_eq!(bands(&shown), 4, "four bands by default");
        // Changing a setting runs it again with the new value.
        e.wasm_plugins[slot].plugin.as_mut().unwrap().params[1] = 6.0;
        e.update_plugin_previews();
        wait_job(&mut e);
        let shown = e.preview_mesh_mut().unwrap().groups().to_vec();
        assert_eq!(bands(&shown), 6);
        // Accept applies exactly that, as one undo step; the preview goes.
        e.accept_plugin_preview(slot);
        assert!(e.wasm_plugins[slot].preview.is_none());
        assert_eq!(bands(e.scene.active().mesh.groups()), 6);
        assert_eq!(e.history.undo_labels().last(), Some("Plugin: Group by Height — Group in bands"));
        assert_eq!(e.history.undo_labels().count(), 1);
        e.undo();
        assert_eq!(e.scene.active().mesh.groups(), before.groups());
        // Cancel leaves the piece as it was.
        e.run_wasm_plugin(slot, 0);
        wait_job(&mut e);
        e.cancel_plugin_preview(slot);
        assert!(e.preview_mesh_mut().is_none());
        assert_eq!(e.scene.active().mesh.groups(), before.groups());
        // Editing the piece some other way drops the preview.
        e.run_wasm_plugin(slot, 0);
        wait_job(&mut e);
        e.add_primitive("cube");
        e.update_plugin_previews();
        assert!(e.wasm_plugins[slot].preview.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_topology_edits_undo_to_the_old_mesh_and_levels() {
        let (mut e, slot, dir) = with_bundled_plugins("topo", "Flip Faces");
        e.add_level();
        wait_job(&mut e);
        let levels = e.multires_level().expect("a subdivision level");
        let before = e.scene.active().mesh.clone();
        e.scene.active_mut().mesh.mask[0] = 0.75;
        e.run_wasm_plugin(slot, 0);
        wait_job(&mut e);
        let m = &e.scene.active().mesh;
        assert_eq!(m.triangle_count(), before.triangle_count());
        // Every face points the other way.
        let n = |m: &Mesh, t: usize| {
            let [a, b, c] = m.triangles[t].map(|v| m.positions[v as usize]);
            (b - a).cross(c - a).normalize()
        };
        let centre = |m: &Mesh, t: usize| m.triangles[t].iter().map(|&v| m.positions[v as usize]).sum::<Vec3>() / 3.0;
        assert!(n(m, 0).dot(centre(m, 0)) < 0.0, "faces inward now");
        assert!(m.mask.contains(&0.75), "the mask was kept");
        assert_eq!(e.multires_level(), None, "a topology change drops the levels");
        e.undo();
        assert_eq!(e.multires_level(), Some(levels), "undo brings them back");
        let m = &e.scene.active().mesh;
        assert!(n(m, 0).dot(centre(m, 0)) > 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_vertex_and_face_edits_are_one_undo_step() {
        let dir = std::env::temp_dir().join(format!("oxy-app-wasm3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("both")).unwrap();
        std::fs::write(
            dir.join("both/plugin.json"),
            r#"{"name":"Both","api":3,"capabilities":["read_mesh","edit_mesh"],"commands":[{"id":"go"}]}"#,
        )
        .unwrap();
        // Masks every vertex fully and puts every triangle in group 3.
        std::fs::write(
            dir.join("both/plugin.wat"),
            r#"(module
              (import "oxybrush" "active_piece" (func $active (result i32)))
              (import "oxybrush" "vertex_count" (func $vc (param i32) (result i32)))
              (import "oxybrush" "triangle_count" (func $tc (param i32) (result i32)))
              (import "oxybrush" "write_mask" (func $wm (param i32 i32 i32) (result i32)))
              (import "oxybrush" "write_groups" (func $wg (param i32 i32 i32) (result i32)))
              (memory (export "memory") 64)
              (func (export "run") (param i32)
                (local $p i32) (local $n i32) (local $t i32) (local $i i32)
                (local.set $p (call $active))
                (local.set $n (call $vc (local.get $p)))
                (local.set $t (call $tc (local.get $p)))
                (block $d (loop $l
                  (br_if $d (i32.ge_u (local.get $i) (local.get $n)))
                  (f32.store (i32.add (i32.const 1024) (i32.mul (local.get $i) (i32.const 4))) (f32.const 1))
                  (local.set $i (i32.add (local.get $i) (i32.const 1)))
                  (br $l)))
                (local.set $i (i32.const 0))
                (block $d (loop $l
                  (br_if $d (i32.ge_u (local.get $i) (local.get $t)))
                  (i32.store (i32.add (i32.const 2000000) (i32.mul (local.get $i) (i32.const 4))) (i32.const 3))
                  (local.set $i (i32.add (local.get $i) (i32.const 1)))
                  (br $l)))
                (drop (call $wm (local.get $p) (i32.const 1024) (local.get $n)))
                (drop (call $wg (local.get $p) (i32.const 2000000) (local.get $t)))))"#,
        )
        .unwrap();
        let mut e = editor();
        e.load_wasm_plugins_from(&dir);
        let before = e.scene.active().mesh.clone();
        e.run_wasm_plugin(0, 0);
        wait_job(&mut e);
        let m = &e.scene.active().mesh;
        assert!(m.mask.iter().all(|&v| v == 1.0) && m.groups().iter().all(|&g| g == 3), "{}", e.status);
        assert_eq!(e.history.undo_labels().count(), 1, "one step");
        e.undo();
        let m = &e.scene.active().mesh;
        assert_eq!(m.mask, before.mask);
        assert_eq!(m.groups(), before.groups());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_settings_are_remembered_and_a_stopped_command_changes_nothing() {
        let (mut e, slot, dir) = with_bundled_plugins("params", "Group by Height");
        e.wasm_plugins[slot].plugin.as_mut().unwrap().params[1] = 7.0;
        e.remember_plugin_params(slot);
        let text = e.settings().to_text();
        assert!(text.contains("plugin_param = group_height/bands: 7"), "{text}");
        // Next session: restored on load; a value out of range is clamped,
        // garbage is ignored.
        let mut s = crate::settings::Settings::from_text(&text);
        s.plugin_params.insert("group_height/axis".into(), vec![99.0]);
        s.plugin_params.insert("group_height/bands".into(), vec![7.0]);
        let mut next = editor();
        next.apply_settings(&s);
        next.load_wasm_plugins_from(&dir);
        let pl = next.wasm_plugins[slot].plugin.as_ref().unwrap();
        assert_eq!(pl.params[1], 7.0);
        assert_eq!(pl.params[0], 2.0, "clamped to the last option");
        let text = text + "plugin_param = group_height/bands: not a number\n";
        assert_eq!(
            crate::settings::Settings::from_text(&text).plugin_params.get("group_height/bands"),
            Some(&vec![7.0])
        );
        // A command that was stopped: its edits are discarded.
        let before = e.scene.active().mesh.groups().to_vec();
        let plugin = e.wasm_plugins[slot].plugin.take().unwrap();
        let mut result = oxy_plugin::RunResult { cancelled: true, ..Default::default() };
        result.groups.push((0, vec![9; before.len()]));
        let job = crate::wasm_plugins::PluginJob {
            doc_id: e.documents[e.active_document].id,
            slot,
            plugin,
            label: "Plugin: Group by Height — Group in bands".into(),
            pieces: vec![e.scene.active().id],
            result: Ok(result),
            viewport_image: None,
            preview: None,
        };
        e.finish_plugin_job(job, 0.1);
        assert_eq!(e.scene.active().mesh.groups(), before.as_slice());
        assert!(e.status.contains("stopped"), "{}", e.status);
        assert!(e.wasm_plugins[slot].plugin.is_some(), "the plugin is back");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wasm_plugin_api2_masks_paints_adds_pieces_and_undoes() {
        let dir = std::env::temp_dir().join(format!("oxy-app-wasm2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tint")).unwrap();
        std::fs::write(
            dir.join("tint/plugin.json"),
            r#"{"name":"Tint","api":2,"capabilities":["read_mesh","edit_mesh","add_pieces"],
                "commands":[{"id":"go","label":"Tint and tag"}]}"#,
        )
        .unwrap();
        // Masks every vertex 0.5, paints it red, and adds a one-triangle piece.
        std::fs::write(
            dir.join("tint/plugin.wat"),
            r#"(module
              (import "oxybrush" "active_piece" (func $active (result i32)))
              (import "oxybrush" "vertex_count" (func $vc (param i32) (result i32)))
              (import "oxybrush" "write_mask" (func $wm (param i32 i32 i32) (result i32)))
              (import "oxybrush" "write_colors" (func $wc (param i32 i32 i32) (result i32)))
              (import "oxybrush" "add_piece" (func $ap (param i32 i32 i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 64)
              (data (i32.const 0) "Tag")
              (data (i32.const 16) "\00\00\00\00\00\00\00\00\00\00\00\00\00\00\80\3f\00\00\00\00\00\00\00\00\00\00\00\00\00\00\80\3f\00\00\00\00")
              (data (i32.const 64) "\00\00\00\00\01\00\00\00\02\00\00\00")
              (func (export "run") (param i32)
                (local $p i32) (local $n i32) (local $i i32)
                (local.set $p (call $active))
                (local.set $n (call $vc (local.get $p)))
                (block $d (loop $l
                  (br_if $d (i32.ge_u (local.get $i) (local.get $n)))
                  (f32.store (i32.add (i32.const 1024) (i32.mul (local.get $i) (i32.const 4))) (f32.const 0.5))
                  (f32.store (i32.add (i32.const 2000000) (i32.mul (local.get $i) (i32.const 12))) (f32.const 1))
                  (local.set $i (i32.add (local.get $i) (i32.const 1)))
                  (br $l)))
                (drop (call $wm (local.get $p) (i32.const 1024) (local.get $n)))
                (drop (call $wc (local.get $p) (i32.const 2000000) (local.get $n)))
                (drop (call $ap (i32.const 0) (i32.const 3) (i32.const 16) (i32.const 3) (i32.const 64) (i32.const 1)))))"#,
        )
        .unwrap();
        let mut e = editor();
        e.load_wasm_plugins_from(&dir);
        assert!(e.wasm_plugin_errors.is_empty(), "{:?}", e.wasm_plugin_errors);
        // Its command is in the command palette.
        let entries = crate::palette::entries(&e, crate::palette::PaletteMode::Everything);
        assert!(entries.iter().any(|x| x.label == "Plugin: Tint — Tint and tag"));
        e.run_wasm_plugin(0, 0);
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 2, "{}", e.status);
        assert_eq!(e.scene.active().name, "Tag");
        let sphere = &e.scene.pieces[0].mesh;
        assert!(sphere.mask.iter().all(|&m| (m - 0.5).abs() < 1e-6));
        assert!(sphere.color.iter().all(|c| c.distance(Vec3::X) < 1e-6));
        // Two undo steps: the new piece, then the mask and paint together.
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        e.undo();
        let sphere = &e.scene.pieces[0].mesh;
        assert!(sphere.mask.iter().all(|&m| m == 0.0));
        assert!(!sphere.is_painted());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oxyaddon_files_install_wasm_and_python_plugins() {
        let root = std::env::temp_dir().join(format!("oxy-app-addon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (plugins, src) = (root.join("plugins"), root.join("src"));
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        // A Python add-on, packed and installed by opening it.
        std::fs::write(
            src.join("plugin.json"),
            r#"{"name":"Stats","kind":"python","entry":"stats.py","version":"1.2"}"#,
        )
        .unwrap();
        std::fs::write(src.join("stats.py"), "print('hi')\n").unwrap();
        let file = root.join("stats.oxyaddon");
        std::fs::write(&file, oxy_plugin::addon::pack(&src).unwrap()).unwrap();
        let mut e = editor();
        e.install_addon_into(&file, &plugins);
        assert!(e.status.starts_with("Installed Stats 1.2 (Python plugin)"), "{}", e.status);
        let py = e.plugins.iter().find(|p| p.name == "Stats").expect("listed with the Python plugins");
        assert_eq!(py.path, plugins.join("stats").join("stats.py"));
        // A WebAssembly add-on shows up as an in-app plugin.
        crate::wasm_plugins::install_examples(&root.join("wasm"));
        let wasm_file = root.join("squash.oxyaddon");
        std::fs::write(&wasm_file, oxy_plugin::addon::pack(&root.join("wasm/squash")).unwrap()).unwrap();
        e.install_addon_into(&wasm_file, &plugins);
        assert!(e.status.contains("(in-app plugin)"), "{}", e.status);
        assert!(e.wasm_plugins.iter().any(|p| p.name == "Squash"));
        assert!(!e.wasm_plugins.iter().any(|p| p.name == "Stats"), "Python add-ons aren't loaded as WebAssembly");
        // A broken file says why and installs nothing.
        std::fs::write(root.join("bad.oxyaddon"), b"nope").unwrap();
        e.install_addon_into(&root.join("bad.oxyaddon"), &plugins);
        assert!(e.status.starts_with("Could not install the add-on"), "{}", e.status);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn character_draft_updates_commits_undoes_and_cancels() {
        let dir = std::env::temp_dir().join(format!("oxy-app-workspace-addon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = include_bytes!("../../../examples/plugins/oxycharacter/OxyCharacter.oxyaddon");
        let addon = dir.join("character.oxyaddon");
        let plugins = dir.join("plugins");
        std::fs::write(&addon, archive).unwrap();
        let mut e = editor();
        e.workspace.selected = crate::workspace::Workspace::Paint;
        e.plugin_params.insert("oxycharacter/pose".into(), vec![3.0]);
        e.install_addon_into(&addon, &plugins);
        assert!(e.wasm_plugin_errors.is_empty(), "{:?}", e.wasm_plugin_errors);
        assert_eq!(e.layout, crate::settings::UiLayout::Standard);
        assert_eq!(e.workspace.addon(), None);
        assert!(e.status.contains("Open workspace"));
        let slot = e.wasm_plugins.iter().position(|p| p.workspace.as_deref() == Some("Character")).unwrap();
        crate::menu_model::activate(
            &mut e,
            &egui::Context::default(),
            crate::menu_model::MenuId::PluginWorkspace(slot),
        );
        assert_eq!(e.layout, crate::settings::UiLayout::Workspaces);
        assert_eq!(e.workspace.addon(), Some("oxycharacter"));
        assert!(e.workspace.is_open(crate::workspace::Panel::Addon));
        e.workspace.select_addon(None);
        e.install_addon_into(&addon, &plugins);
        assert_eq!(e.workspace.addon(), Some("oxycharacter"));
        assert_eq!(e.scene.pieces.len(), 1, "opening a workspace never runs its commands");
        let plugin = e.wasm_plugins[slot].plugin.as_mut().unwrap();
        assert_eq!(
            e.status,
            format!("Installed OxyCharacter {} and opened the Character workspace", plugin.manifest.version)
        );
        let pages: Vec<_> = plugin.manifest.workspace_pages.iter().map(|page| page.label.as_str()).collect();
        assert_eq!(pages, ["Body", "Pose", "Wardrobe"]);
        let pose = plugin.manifest.params.iter().position(|param| param.id == "pose").unwrap();
        assert_eq!(plugin.params[pose], 0.0, "a pose from older settings must not carry over");
        let mut set = |id, value| {
            let index = plugin.manifest.params.iter().position(|param| param.id == id).unwrap();
            plugin.params[index] = value;
        };
        set("height", 2.0);
        set("tee", 1.0);
        set("pose", 3.0);
        set("bone", 1.0);
        set("rotate_x", 15.0);
        e.remember_plugin_params(slot);
        assert!(!e.plugin_params.contains_key("oxycharacter/pose"));
        e.run_wasm_plugin(slot, 0);
        assert_eq!(e.wasm_plugins[slot].workspace.as_deref(), Some("Character"), "tab stays while the plugin runs");
        e.install_addon_into(&addon, &plugins);
        assert!(e.status.contains("Wait for the running plugin"));
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.history.undo_labels().count(), 0);
        let draft = e.plugin_draft();
        assert_eq!(draft.iter().map(|piece| piece.name.as_str()).collect::<Vec<_>>(), ["T-shirt", "OxyCharacter Body"]);
        let original = draft.last().unwrap().mesh.positions.clone();
        let plugin = e.wasm_plugins[slot].plugin.as_mut().unwrap();
        let height = plugin.manifest.params.iter().position(|param| param.id == "height").unwrap();
        plugin.params[height] = 1.8;
        use crate::wasm_plugins::{DraftChoice, DraftNavigation};
        e.navigate_from_draft(DraftNavigation::Workspace(crate::workspace::Workspace::Paint));
        e.resolve_draft_navigation(DraftChoice::Apply);
        assert_eq!(e.scene.pieces.len(), 1, "Apply cannot use stale settings");
        assert!(e.pending_draft_navigation.is_some());
        assert_eq!(e.workspace.addon(), Some("oxycharacter"));
        e.resolve_draft_navigation(DraftChoice::Stay);
        assert!(e.pending_draft_navigation.is_none());
        e.update_plugin_previews();
        assert_eq!(e.plugin_draft().last().unwrap().mesh.positions, original, "keep showing the current body");
        wait_job(&mut e);
        let final_body = e.plugin_draft().last().unwrap().mesh.positions.clone();
        assert_ne!(final_body, original);
        assert_eq!(e.scene.pieces.len(), 1);
        e.accept_plugin_preview(slot);
        e.accept_plugin_preview(slot);
        assert!(e.plugin_draft().is_empty());
        assert_eq!(e.scene.active().name, "OxyCharacter Body", "{}", e.status);
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.scene.pieces.iter().any(|piece| piece.name == "T-shirt"));
        let mesh = &e.scene.active().mesh;
        assert_eq!(mesh.triangle_count(), 26_756);
        assert_eq!(mesh.positions, final_body, "Apply commits exactly the displayed mesh");
        assert_eq!(e.history.undo_labels().count(), 1);
        let plugin = e.wasm_plugins[slot].plugin.as_ref().unwrap();
        for (param, &value) in plugin.manifest.params.iter().zip(&plugin.params) {
            match param.id.as_str() {
                "pose" | "bone" | "rotate_x" | "rotate_y" | "rotate_z" => assert_eq!(value, param.default),
                "height" => assert_eq!(value, 1.8),
                "tee" => assert_eq!(value, 1.0),
                _ => {}
            }
        }
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        e.redo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert_eq!(e.scene.active().name, "OxyCharacter Body");
        e.new_tab("empty");
        e.run_wasm_plugin(slot, 0);
        wait_job(&mut e);
        assert!(e.scene.pieces.is_empty(), "starting on an empty project keeps Pieces empty");
        assert_eq!(e.plugin_draft().len(), 2);
        assert!(!e.plugin_draft_bounds().is_empty());
        let neutral = e.plugin_draft();
        let mesh = &neutral.last().unwrap().mesh;
        let top = mesh.positions.iter().map(|v| v.y).fold(f32::NEG_INFINITY, f32::max);
        let bottom = mesh.positions.iter().map(|v| v.y).fold(f32::INFINITY, f32::min);
        assert!((top - bottom - 1.8).abs() < 1e-5, "the new neutral body retains the selected height");
        let empty_tab = e.active_document;
        e.jump_to_tab(0);
        assert_eq!(e.active_document, empty_tab, "switching projects asks before leaving the draft");
        e.resolve_draft_navigation(DraftChoice::Discard);
        assert_eq!(e.active_document, 0);
        assert!(e.wasm_plugins[slot].preview.is_none());
        assert!(e.plugin_draft().is_empty());
        assert!(e.documents[empty_tab].scene.pieces.is_empty());
        assert_eq!(e.documents[empty_tab].history.undo_labels().count(), 0);
        assert!(e.remove_plugin_in(&plugins.join("oxycharacter"), &plugins), "{}", e.status);
        assert_eq!(e.workspace.addon(), None);
        assert_eq!(e.workspace.selected, crate::workspace::Workspace::Paint);
        assert_eq!(e.scene.active().name, "OxyCharacter Body");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn applied_character_reposes_sculpt_detail_and_outfit_after_reopening() {
        let dir = std::env::temp_dir().join(format!("oxy-applied-rig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let addon = dir.join("character.oxyaddon");
        std::fs::write(&addon, include_bytes!("../../../examples/plugins/oxycharacter/OxyCharacter.oxyaddon")).unwrap();
        let mut ed = editor();
        ed.new_tab("empty");
        ed.install_addon_into(&addon, &dir.join("plugins"));
        assert!(ed.wasm_plugin_errors.is_empty(), "{:?}", ed.wasm_plugin_errors);
        let slot = ed.wasm_plugins.iter().position(|p| p.workspace.as_deref() == Some("Character")).unwrap();
        ed.open_addon_workspace(slot);
        let plugin = ed.wasm_plugins[slot].plugin.as_mut().unwrap();
        let tee = plugin.manifest.params.iter().position(|param| param.id == "tee").unwrap();
        plugin.params[tee] = 1.0;
        ed.run_wasm_plugin(slot, 0);
        wait_job(&mut ed);
        ed.accept_plugin_preview(slot);
        let body = ed.scene.active();
        assert_eq!(body.name, "OxyCharacter Body", "{}", ed.status);
        let body_id = body.id;
        let shirt = &ed.scene.pieces[0];
        assert_eq!(shirt.name, "T-shirt");
        assert_eq!(shirt.parent, Some(body_id));
        assert!(shirt.follows_parent_pose && shirt.rig.as_ref().unwrap().fits(&shirt.mesh));
        let rig = body.rig.as_ref().expect("applied body retains the guest rig");
        assert!(rig.fits(&body.mesh));
        let arm = rig.names().position(|name| name == "upperarm01.L").unwrap();
        let mut angles = rig.angles().to_vec();
        angles[arm] = Vec3::Z * 45.0;
        let mut posed_rig = rig.clone();
        assert!(posed_rig.set_angles(angles.clone()));
        let rest = body.mesh.positions.clone();
        let posed = rig.reposed(&posed_rig, &rest).unwrap();

        // Pick a moving upper-arm point near the torso and sculpt a small
        // offset into the existing mesh, without replacing its topology.
        let shoulder = rest
            .iter()
            .zip(&posed)
            .enumerate()
            .filter(|(_, (before, after))| (0.12..0.34).contains(&before.x.abs()) && before.distance(**after) > 0.02)
            .max_by(|(_, (a, _)), (_, (b, _))| a.y.total_cmp(&b.y))
            .map(|(index, _)| index)
            .expect("upper-arm pose moves the shoulder region");
        let delta = Vec3::new(0.002, 0.004, 0.007);
        let body = ed.scene.active_mut();
        body.mesh.positions[shoulder] += delta;
        body.mesh.update_after_move(&[shoulder as u32]);
        let edited = body.mesh.positions.clone();
        // An ordinary child of the body remains a separate piece for posing.
        let prop = Piece { parent: Some(body_id), ..Piece::new("Prop", primitives::icosphere(1, 0.1)) };
        ed.scene.pieces.push(prop);
        ed.scene.pieces[0].visible = false;
        let bytes = oxy_doc::format::encode(&ed.scene_data());

        let mut reopened = editor();
        let scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        reopened.replace_document(scene, None);
        let loaded = reopened.scene.active();
        let shoulder = loaded.mesh.source_vertices().iter().position(|&v| v as usize == shoulder).unwrap();
        let original_index = loaded.mesh.source_vertices()[shoulder] as usize;
        assert_eq!(loaded.mesh.positions[shoulder], edited[original_index]);
        assert!(loaded.rig.as_ref().unwrap().fits(&loaded.mesh));
        let before = loaded.mesh.positions.clone();
        let faces = loaded.mesh.triangles.clone();
        let shirt_id = reopened.scene.pieces[0].id;
        let shirt = reopened.scene.get(shirt_id).unwrap();
        assert_eq!(shirt.parent, Some(loaded.id));
        assert!(shirt.follows_parent_pose && !shirt.visible);
        let shirt_before = shirt.mesh.positions.clone();
        let prop_before = reopened.scene.pieces[2].mesh.positions.clone();

        reopened.pose_rig(angles.clone());
        wait_job(&mut reopened);
        assert_eq!(reopened.status, "Rig pose applied");
        let body = reopened.scene.active();
        assert_eq!(body.mesh.triangles, faces);
        assert_eq!(body.rig.as_ref().unwrap().angles(), angles);
        let moved = body.mesh.positions[shoulder];
        let carried = moved - posed[original_index];
        assert!(carried.length() > 0.002, "sculpt detail remains after posing");
        assert!(carried.distance(delta) > 0.0002, "the sculpt offset rotates with the shoulder");
        assert!(before[shoulder].distance(moved) > 0.02);
        let after = body.mesh.positions.clone();
        let shirt = reopened.scene.get(shirt_id).unwrap();
        let shirt_after = shirt.mesh.positions.clone();
        assert!(shirt_before.iter().zip(&shirt_after).any(|(a, b)| a.distance(*b) > 0.02));
        assert_eq!(shirt.rig.as_ref().unwrap().angles(), angles);
        assert!(!shirt.visible);
        assert_eq!(reopened.scene.pieces[2].mesh.positions, prop_before);

        reopened.undo();
        assert_eq!(reopened.scene.active().mesh.positions, before);
        assert!(reopened.scene.active().rig.as_ref().unwrap().angles().iter().all(|&angle| angle == Vec3::ZERO));
        let shirt = reopened.scene.get(shirt_id).unwrap();
        assert_eq!(shirt.mesh.positions, shirt_before);
        assert!(shirt.rig.as_ref().unwrap().angles().iter().all(|&angle| angle == Vec3::ZERO));
        reopened.redo();
        assert_eq!(reopened.scene.active().mesh.positions, after);
        assert_eq!(reopened.scene.active().rig.as_ref().unwrap().angles(), angles);

        assert_eq!(reopened.scene.get(shirt_id).unwrap().mesh.positions, shirt_after);
        let encoded = oxy_doc::format::encode(&reopened.scene_data());
        let decoded = Scene::from_data(oxy_doc::format::decode(&encoded).unwrap()).unwrap();
        assert_eq!(decoded.active().rig.as_ref().unwrap().angles(), angles);
        assert_eq!(decoded.pieces[0].rig.as_ref().unwrap().angles(), angles);

        // Saving a rebuilt garment retains its attachment, so reopening
        // cannot silently move the body and leave an invalid garment behind.
        reopened.scene.get_mut(shirt_id).unwrap().mesh = primitives::icosphere(1, 0.5);
        let encoded = oxy_doc::format::encode(&reopened.scene_data());
        reopened.replace_document(Scene::from_data(oxy_doc::format::decode(&encoded).unwrap()).unwrap(), None);
        let shirt = &reopened.scene.pieces[0];
        let shirt_id = shirt.id;
        assert!(shirt.follows_parent_pose && shirt.rig.is_none());
        assert_eq!(shirt.parent, Some(reopened.scene.active().id));
        let reset = vec![Vec3::ZERO; angles.len()];
        reopened.pose_rig(reset.clone());
        assert!(reopened.job.is_none());
        assert!(reopened.status.contains("T-shirt needs its original rig"));
        assert_eq!(reopened.scene.active().rig.as_ref().unwrap().angles(), angles);
        assert!(reopened.scene.set_parent(shirt_id, None));
        reopened.pose_rig(reset);
        wait_job(&mut reopened);
        assert_eq!(reopened.status, "Rig pose applied");

        let body = reopened.scene.active_mut();
        body.mesh = primitives::icosphere(2, 1.0);
        reopened.pose_rig(vec![Vec3::ZERO; angles.len()]);
        assert!(reopened.job.is_none());
        assert!(reopened.status.contains("original topology"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wasm_plugin_runs_in_the_background_and_undoes() {
        let dir = std::env::temp_dir().join(format!("oxy-app-wasm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::wasm_plugins::install_examples(&dir);
        let mut e = editor();
        e.load_wasm_plugins_from(&dir);
        assert!(e.wasm_plugin_errors.is_empty(), "{:?}", e.wasm_plugin_errors);
        let slot = e.wasm_plugins.iter().position(|p| p.name == "Squash").expect("example installed");
        let before = e.scene.active().mesh.positions.clone();
        let height = |m: &Mesh| m.positions.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        e.wasm_plugins[slot].plugin.as_mut().unwrap().params[0] = 0.5;
        e.run_wasm_plugin(slot, 0);
        assert!(e.wasm_plugins[slot].plugin.is_none(), "running on a worker");
        assert!(e.job_blocks_active(), "the piece is locked while it runs");
        wait_job(&mut e);
        assert!(e.wasm_plugins[slot].plugin.is_some(), "handed back");
        assert!(e.status.contains("Squashed toward the middle"), "{}", e.status);
        let top = before.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        let after = height(&e.scene.active().mesh);
        assert!((after - 0.5 * top).abs() < 0.02, "half as tall: {top} -> {after}");
        assert!(e.history.undo_labels().any(|l| l == "Plugin: Squash — Squash"));
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
        // Its overlay draws while the panel is open.
        e.wasm_plugins[slot].show_panel = true;
        e.update_plugin_overlays();
        assert_eq!(e.wasm_plugins[slot].lines.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_plugins_install_load_and_run_and_user_plugins_can_be_removed() {
        let dir = std::env::temp_dir().join(format!("oxy-app-bundled-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        crate::wasm_plugins::install_examples(&dir);
        let mut e = editor();
        e.load_wasm_plugins_from(&dir);
        assert!(e.wasm_plugin_errors.is_empty(), "{:?}", e.wasm_plugin_errors);
        assert_eq!(e.wasm_plugins.len(), oxy_plugin::BUNDLED.len());
        // Every command of every bundled plugin runs and leaves an undoable scene.
        for slot in 0..e.wasm_plugins.len() {
            let commands = e.wasm_plugins[slot].plugin.as_ref().unwrap().manifest.commands.len();
            for k in 0..commands {
                let pieces = e.scene.pieces.len();
                let labels = e.history.undo_labels().count();
                e.run_wasm_plugin(slot, k);
                wait_job(&mut e);
                let name = e.wasm_plugins[slot].name.clone();
                assert!(!e.status.contains("stopped") && !e.status.contains("skipped"), "{name}: {}", e.status);
                if e.history.undo_labels().count() > labels {
                    e.undo();
                }
                assert_eq!(e.scene.pieces.len(), pieces, "{name} undone");
            }
        }
        // Mask by Height leaves the lower half masked.
        let slot = e.wasm_plugins.iter().position(|p| p.name == "Mask by Height").unwrap();
        e.run_wasm_plugin(slot, 0);
        wait_job(&mut e);
        let m = &e.scene.active().mesh;
        let below = (0..m.vertex_count()).filter(|&v| m.positions[v].y < -0.2).all(|v| m.mask[v] == 1.0);
        let above = (0..m.vertex_count()).filter(|&v| m.positions[v].y > 0.2).all(|v| m.mask[v] == 0.0);
        assert!(below && above);
        // Array adds pieces as one undo step.
        let slot = e.wasm_plugins.iter().position(|p| p.name == "Array").unwrap();
        e.run_wasm_plugin(slot, 0);
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 4, "{}", e.status);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);

        // A plugin you installed can be removed; bundled ones can't (they come back).
        std::fs::create_dir_all(dir.join("mine")).unwrap();
        std::fs::write(dir.join("mine/plugin.json"), r#"{"name":"Mine","api":1,"commands":[{"id":"go"}]}"#).unwrap();
        std::fs::write(
            dir.join("mine/plugin.wat"),
            r#"(module (memory (export "memory") 1) (func (export "run") (param i32)))"#,
        )
        .unwrap();
        e.load_wasm_plugins_from(&dir);
        assert!(e.wasm_plugins.iter().any(|p| p.name == "Mine"));
        assert!(Editor::removable_target(&dir.join("squash"), &dir).is_none());
        assert!(!e.remove_plugin_in(&dir.join("squash"), &dir));
        assert!(dir.join("squash").exists());
        assert!(Editor::removable_target(&dir.join("../etc"), &dir).is_none(), "nothing outside the folder");
        assert!(e.remove_plugin_in(&dir.join("mine"), &dir), "{}", e.status);
        assert!(!dir.join("mine").exists());
        assert!(!e.wasm_plugins.iter().any(|p| p.name == "Mine"));
        // A loose Python script, and a Python add-on (its folder goes).
        std::fs::write(dir.join("tool.py"), "# Name: Tool\n").unwrap();
        std::fs::create_dir_all(dir.join("addon")).unwrap();
        std::fs::write(dir.join("addon/main.py"), "# Name: Addon\n").unwrap();
        assert!(e.remove_plugin_in(&dir.join("tool.py"), &dir));
        assert!(e.remove_plugin_in(&dir.join("addon/main.py"), &dir));
        assert!(!dir.join("tool.py").exists() && !dir.join("addon").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn brush_settings_are_remembered_between_sessions() {
        let mut e = editor();
        e.remember_brushes = true;
        e.brush_kind = BrushKind::ClayStrips;
        e.brush_radius_pt = 77.0;
        e.focal_shift = 0.4;
        e.stroke_mode = StrokeMode::Line;
        *e.strength_mut(BrushKind::ClayStrips) = 0.66;
        *e.strength_mut(BrushKind::Smooth) = 0.12;
        e.pressure_gamma = 1.7;
        // Saved to the settings file and read back at the next start.
        let text = e.settings().to_text();
        let mut next = editor();
        next.apply_settings(&crate::settings::Settings::from_text(&text));
        assert_eq!(next.brush_kind, BrushKind::ClayStrips);
        assert_eq!(next.brush_radius_pt, 77.0);
        assert_eq!(next.focal_shift, 0.4);
        assert_eq!(next.stroke_mode, StrokeMode::Line);
        assert_eq!(next.strength(BrushKind::ClayStrips), 0.66);
        assert_eq!(next.strength(BrushKind::Smooth), 0.12, "each brush keeps its own strength");
        assert_eq!(next.pressure_gamma, 1.7);
        assert!(!next.status.contains("preset"), "restoring says nothing: {}", next.status);
        // An older settings file (no brush lines) keeps the defaults.
        let mut old = editor();
        let before = (old.brush_kind, old.brush_radius_pt);
        let stripped: String = text
            .lines()
            .filter(|l| !l.starts_with("brush =") && !l.starts_with("brush_strengths"))
            .map(|l| format!("{l}\n"))
            .collect();
        old.apply_settings(&crate::settings::Settings::from_text(&stripped));
        assert_eq!((old.brush_kind, old.brush_radius_pt), before);
    }

    #[test]
    fn vertex_color_can_be_hidden_and_painting_shows_it_again() {
        let mut e = editor();
        assert!(e.view.show_vertex_color, "shown by default");
        e.toggle_vertex_color();
        assert!(!e.view.show_vertex_color);
        // Hiding is only a view: nothing in the scene or the history changes.
        let revision = e.history.revision();
        e.toggle_vertex_color();
        e.toggle_vertex_color();
        assert_eq!(e.history.revision(), revision);
        // Clearing color leaves it hidden; filling or painting shows it again.
        e.edit_color("Clear color", Mesh::clear_color);
        assert!(!e.view.show_vertex_color);
        e.edit_color("Fill color", |m| m.fill_color(Vec3::new(1.0, 0.0, 0.0), 1.0));
        assert!(e.view.show_vertex_color);
        assert!(e.status.contains("shown again"), "{}", e.status);
        e.toggle_vertex_color();
        e.brush_kind = BrushKind::Paint;
        e.pointer = Some(Vec2::new(430.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(440.0, 300.0));
        e.pointer_up();
        assert!(e.view.show_vertex_color, "a Paint stroke shows the colors");
        // Remembered with the other view settings.
        e.view.show_vertex_color = false;
        let text = e.settings().to_text();
        let mut next = editor();
        next.apply_settings(&crate::settings::Settings::from_text(&text));
        assert!(!next.view.show_vertex_color);
    }

    #[test]
    fn gravity_is_per_brush_used_by_strokes_and_remembered() {
        let mut e = editor();
        e.remember_brushes = true;
        e.brush_kind = BrushKind::Clay;
        *e.gravity_mut(BrushKind::Clay) = 0.6;
        *e.gravity_mut(BrushKind::Smooth) = 0.2;
        // Each brush keeps its own; the others stay off.
        assert_eq!(e.gravity(BrushKind::Draw), 0.0);
        assert_eq!(e.new_stroke(BrushKind::Clay, false, 0.2, 0.0).settings().gravity, 0.6);
        assert_eq!(e.new_stroke(BrushKind::Draw, false, 0.2, 0.0).settings().gravity, 0.0);
        // A stroke with it sags the surface compared with the same stroke without.
        let sum_y = |e: &Editor| e.scene.active().mesh.positions.iter().map(|p| p.y).sum::<f32>();
        let stroke = |e: &mut Editor| {
            e.pointer = Some(Vec2::new(430.0, 300.0));
            e.pointer_down(PointerButton::Primary);
            for i in 1..=10 {
                e.pointer_moved(Vec2::new(430.0, 300.0 + i as f32 * 3.0));
            }
            e.pointer_up();
        };
        let y0 = sum_y(&e);
        stroke(&mut e);
        let with = y0 - sum_y(&e);
        e.undo();
        *e.gravity_mut(BrushKind::Clay) = 0.0;
        stroke(&mut e);
        let without = y0 - sum_y(&e);
        assert!(with > without + 1e-3, "sagged {with} vs {without}");
        *e.gravity_mut(BrushKind::Clay) = 0.6;
        // In presets (brush codes)...
        let preset = e.capture_preset("Drape");
        assert_eq!(preset.gravity, 0.6);
        *e.gravity_mut(BrushKind::Clay) = 0.0;
        e.apply_preset(&preset);
        assert_eq!(e.gravity(BrushKind::Clay), 0.6);
        // ...and in the settings file for the next start.
        let text = e.settings().to_text();
        let mut next = editor();
        next.apply_settings(&crate::settings::Settings::from_text(&text));
        assert_eq!(next.gravity(BrushKind::Clay), 0.6);
        assert_eq!(next.gravity(BrushKind::Smooth), 0.2);
        assert_eq!(next.gravity(BrushKind::Draw), 0.0);
    }

    #[test]
    fn wall_check_marks_are_undoable_and_keep_the_paint() {
        let mut e = editor();
        // Paint the piece, then check its walls with a threshold so high
        // that every point is "thin".
        e.edit_color("Fill color", |m| m.fill_color(Vec3::new(0.0, 0.0, 1.0), 1.0));
        let painted = e.scene.active().mesh.color.clone();
        e.print_scale_mm_per_unit = 1.0;
        e.print_wall_thickness_mm = 10.0;
        e.analyze_print_wall_thickness();
        assert_ne!(e.scene.active().mesh.color, painted, "thin points are marked");
        assert_eq!(e.history.undo_labels().last(), Some("Mark thin walls"));
        e.undo();
        assert_eq!(e.scene.active().mesh.color, painted, "Undo puts the paint back");
        // The check's threshold and Hollow's wall are separate settings.
        e.print_hollow_thickness_mm = 3.0;
        assert_eq!(e.print_wall_thickness_mm, 10.0);
    }

    #[test]
    fn boolean_subtract_uses_up_the_other_piece_and_undoes_in_one_step() {
        let mut e = editor();
        let mut moved = primitives::icosphere(3, 0.6).to_data();
        moved.positions.iter_mut().for_each(|p| p.x += 0.7);
        let mut scene = Scene::new(Piece::new("Ball", primitives::icosphere(3, 1.0)));
        scene.pieces.push(Piece::new("Bite", Mesh::from_data(moved)));
        e.replace_document(scene, None);
        e.scene.set_active(0);
        e.remesh_resolution = 48;
        let tool = e.scene.pieces[1].id;
        let before = e.scene.active().mesh.bounds();
        e.boolean_operation(tool, oxy_topo::BooleanOp::Difference);
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 1, "the other piece is used up");
        assert_eq!(e.scene.active().name, "Ball");
        let after = e.scene.active().mesh.bounds();
        assert!(after.max.x < before.max.x - 0.05, "the bite is taken out of the +X side: {after:?}");
        e.undo();
        assert_eq!(e.scene.pieces.len(), 2, "Undo brings both pieces back");
        // Combining a piece with itself is refused.
        let me = e.scene.active().id;
        e.boolean_operation(me, oxy_topo::BooleanOp::Union);
        assert!(e.job.is_none());
    }

    #[test]
    fn diagnostics_report_is_cached_until_the_triangles_change() {
        let mut e = editor();
        let first = e.manifold_report();
        assert_eq!(e.manifold_report(), first);
        let key = e.diagnostics_cache.as_ref().unwrap().0;
        e.subdivide(true);
        let _ = e.manifold_report();
        assert_ne!(e.diagnostics_cache.as_ref().unwrap().0, key, "new triangles, new report");
    }

    #[test]
    fn remembering_brush_settings_can_be_turned_off() {
        let defaults = editor();
        assert!(!defaults.front_faces_only);
        let mut e = editor();
        e.brush_kind = BrushKind::ClayStrips;
        e.brush_radius_pt = 77.0;
        *e.strength_mut(BrushKind::Smooth) = 0.12;
        e.remember_brushes = false;
        // Off: nothing about the brushes is written...
        let text = e.settings().to_text();
        assert!(text.contains("remember_brushes = false"));
        assert!(!text.lines().any(|l| l.starts_with("brush =") || l.starts_with("brush_strengths")), "{text}");
        // ...and the next session starts with the defaults, still off.
        let mut next = editor();
        next.apply_settings(&crate::settings::Settings::from_text(&text));
        assert!(!next.remember_brushes);
        assert_eq!((next.brush_kind, next.brush_radius_pt), (defaults.brush_kind, defaults.brush_radius_pt));
        assert_eq!(next.strength(BrushKind::Smooth), defaults.strength(BrushKind::Smooth));
        // A settings file saved while it was on, read with it now off (the
        // line edited by hand): the stored brush isn't applied either.
        e.remember_brushes = true;
        let on = e.settings().to_text().replace("remember_brushes = true", "remember_brushes = false");
        let mut later = editor();
        later.apply_settings(&crate::settings::Settings::from_text(&on));
        assert_eq!(later.brush_kind, defaults.brush_kind);
        // Off by default, also for files without the line.
        assert!(!Editor::default().remember_brushes);
        assert!(!crate::settings::Settings::from_text("ui_scale = 1.0\n").remember_brushes);
    }

    #[test]
    fn remesh_estimate_is_close_to_the_result() {
        let mut e = editor();
        for res in [64, 128] {
            e.remesh_resolution = res;
            let estimate = e.remesh_estimate() as f32;
            let opts = RemeshOptions { resolution: res, smooth_passes: 1, ..Default::default() };
            let real = oxy_topo::voxel_remesh(&[&e.scene.active().mesh], opts).unwrap().triangle_count() as f32;
            assert!((estimate / real - 1.0).abs() < 0.15, "res {res}: estimate {estimate}, real {real}");
        }
    }

    #[test]
    fn a_click_with_a_directional_alpha_stamps_on_release() {
        let mut e = editor();
        e.alpha = e.alphas.iter().position(|alpha| alpha.name == "Stripes");
        assert!(e.alpha.is_some());
        e.alpha_follow_stroke = true;
        e.alpha_rotation_deg = 45.0;
        e.symmetry = Symmetry::default();
        center(&mut e);
        let before = e.scene.active().mesh.positions.clone();
        e.pointer_down(PointerButton::Primary);
        assert_eq!(e.scene.active().mesh.positions, before);
        e.pointer_released();
        assert_ne!(e.scene.active().mesh.positions, before);
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    #[test]
    fn captured_alphas_are_saved_with_the_project() {
        let dir = std::env::temp_dir().join(format!("oxy-alpha-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stamps.oxb");
        let mut e = editor();
        let builtins = e.alphas.len();
        e.capture_alpha_size = 256;
        e.capture_alpha();
        wait_job(&mut e);
        assert!(e.is_modified(), "a new alpha is unsaved work");
        assert!(e.save(&path));
        assert!(!e.is_modified());
        let captured = e.alphas.last().unwrap().clone();
        // A fresh start opens the project with its alpha.
        let mut f = editor();
        f.open_project_now(&path);
        assert_eq!(f.alphas.len(), builtins + 1);
        let back = f.alphas.last().unwrap();
        assert_eq!((back.name.as_str(), back.size), ("Capture 1", 256));
        assert!(back.data.iter().zip(&captured.data).all(|(a, b)| (a - b).abs() < 1e-4), "same pixels");
        assert!(!f.is_modified(), "opening isn't an edit");
        // Opening it again doesn't duplicate it, and the next capture is number 2.
        f.open_project_now(&path);
        assert_eq!(f.alphas.len(), builtins + 1);
        f.capture_alpha();
        wait_job(&mut f);
        assert_eq!(f.alphas.last().unwrap().name, "Capture 2");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rasterized_capture_depth_matches_ray_casting() {
        let mut e = editor();
        e.add_primitive("cube");
        let mut data = e.scene.pieces[1].mesh.to_data();
        data.positions.iter_mut().for_each(|p| *p = *p * 0.4 + Vec3::new(0.6, 0.2, 0.5));
        e.scene.pieces[1].mesh = Mesh::from_data(data);
        let meshes: Vec<Mesh> = e.scene.pieces.iter().map(|p| p.mesh.clone()).collect();
        for ortho in [false, true] {
            e.camera.orthographic = ortho;
            let (size, res) = (e.canvas_size(), 64);
            let side = size.x.min(size.y);
            let corner = (size - Vec2::splat(side)) * 0.5;
            let raster = capture_depth(&meshes, &e.camera, size, corner, side, res);
            let (mut agree, mut covered) = (0, 0);
            for (k, r) in raster.iter().enumerate() {
                let (i, j) = (k as u32 % res, k as u32 / res);
                let px = corner + Vec2::new(i as f32 + 0.5, j as f32 + 0.5) * (side / res as f32);
                let (o, d) = e.camera.ray(px, size);
                let ray = meshes
                    .iter()
                    .filter_map(|m| m.raycast(o, d))
                    .map(|h| (h.point - o).dot(e.camera.forward()))
                    .min_by(f32::total_cmp);
                match (r, ray) {
                    (Some(a), Some(b)) => {
                        covered += 1;
                        // Same surface; the ray's depth counts from its own origin.
                        let b = b + (o - e.camera.eye()).dot(e.camera.forward());
                        if (a - b).abs() < 2e-3 * b.abs().max(1.0) {
                            agree += 1;
                        }
                    }
                    (None, None) => {}
                    // Silhouette pixels may differ by a hair.
                    _ => covered += 1,
                }
            }
            assert!(covered > 500, "ortho {ortho}: the model is in view");
            assert!(agree * 100 >= covered * 97, "ortho {ortho}: {agree} of {covered} pixels agree");
        }
    }

    #[test]
    fn captured_alpha_antialiases_silhouettes_without_blurring_the_interior() {
        let camera = Camera { orthographic: true, ..Default::default() };
        let mesh = Mesh::new(
            vec![
                Vec3::new(-0.73, -0.61, 0.0),
                Vec3::new(0.66, -0.61, 0.0),
                Vec3::new(0.66, 0.75, 0.0),
                Vec3::new(-0.73, 0.75, 0.0),
            ],
            vec![[0, 1, 2], [0, 2, 3]],
        );
        let data = capture_alpha_values(&[mesh], &camera, Vec2::splat(64.0), Vec2::ZERO, 64.0, 64).unwrap();
        assert_eq!(data[0], 0.0);
        assert!(data[32 * 64 + 32] > 0.9);
        assert!(data.iter().any(|&v| v > 0.1 && v < 0.9), "the silhouette has partial coverage");
    }

    #[test]
    fn capture_alpha_makes_a_depth_image_of_the_view() {
        let mut e = editor();
        assert_eq!(e.capture_alpha_size, 1024, "default size");
        e.capture_alpha_size = 256;
        let count = e.alphas.len();
        e.capture_alpha();
        assert!(e.job.is_some(), "cast on a worker thread");
        wait_job(&mut e);
        assert_eq!(e.alphas.len(), count + 1);
        assert_eq!(e.alpha, Some(count), "the capture is selected");
        let a = e.alphas.last().unwrap().clone();
        assert_eq!(a.name, "Capture 1");
        assert_eq!(a.size, 256);
        assert!(e.status.contains("Capture 1 (256×256)"), "{}", e.status);
        // The sphere's nearest point (the middle) is white; it falls off toward its edge.
        let at = |x: f32, y: f32| a.sample(Vec2::new(x, y));
        assert!(at(0.0, 0.0) > 0.95, "centre {}", at(0.0, 0.0));
        // Cropped to the model: it fills the image, with only a thin empty margin.
        assert!(at(0.0, 0.0) > at(0.6, 0.0) && at(0.6, 0.0) > 0.0);
        assert!(at(0.9, 0.0) > 0.0 || at(0.85, 0.0) > 0.0, "the sphere reaches near the edge");
        assert_eq!(at(0.99, 0.99), 0.0, "the corners are empty space");
        assert!((at(0.6, 0.0) - at(-0.6, 0.0)).abs() < 0.02, "symmetric");
        // The chosen size is used, and the export round-trips through a PNG.
        e.capture_alpha_size = 512;
        e.capture_alpha();
        wait_job(&mut e);
        let big = e.alphas.last().unwrap().clone();
        assert_eq!(big.size, 512);
        assert!((big.sample(Vec2::ZERO) - a.sample(Vec2::ZERO)).abs() < 0.02, "same picture, more pixels");
        let dir = std::env::temp_dir().join(format!("oxy-capture-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        e.export_alpha(&dir.join("capture"));
        assert!(e.status.starts_with("Exported Capture 2 (512×512)"), "{}", e.status);
        let back = crate::support::load_alpha_png(&dir.join("capture.png")).unwrap();
        assert_eq!(back.size, 512);
        assert!((back.sample(Vec2::new(0.3, 0.2)) - big.sample(Vec2::new(0.3, 0.2))).abs() < 0.01);
        std::fs::remove_dir_all(dir).ok();
        // Nothing visible: nothing captured.
        e.scene.active_mut().visible = false;
        e.capture_alpha();
        assert!(e.job.is_none());
        assert_eq!(e.alphas.len(), count + 2);
        assert!(e.status.starts_with("Nothing to capture"));
    }

    #[test]
    fn symmetrize_makes_the_piece_symmetric_in_one_undo_step() {
        let mut e = editor();
        // Push the +X side out so the halves differ, with a centre off the origin.
        for p in &mut e.scene.active_mut().mesh.positions {
            if p.x > 0.3 {
                p.x *= 1.4;
            }
        }
        e.scene.active_mut().symmetry_center = Some(Vec3::new(0.05, 0.0, 0.0));
        let before = e.scene.active().mesh.positions.clone();
        let reach = |e: &Editor| {
            let xs = e.scene.active().mesh.positions.iter().map(|p| p.x);
            (xs.clone().fold(f32::MAX, f32::min), xs.fold(f32::MIN, f32::max))
        };
        let (lo, hi) = reach(&e);
        e.symmetrize(0, true);
        wait_job(&mut e);
        let (lo2, hi2) = reach(&e);
        assert!((hi2 - hi).abs() < 1e-3, "the +X half is kept");
        assert!(((0.05 - lo2) - (hi2 - 0.05)).abs() < 1e-3, "and mirrored about the centre: {lo2} {hi2}");
        assert!(lo2 < lo - 0.1, "the −X half grew to match");
        assert!(oxy_mesh::topo::boundary_loops(&e.scene.active().mesh.triangles).is_empty(), "welded shut");
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before, "one undo step");
        // Keeping the other side mirrors the unchanged half instead.
        e.symmetrize(0, false);
        wait_job(&mut e);
        let (lo3, hi3) = reach(&e);
        assert!((lo3 - lo).abs() < 1e-3 && hi3 < hi - 0.1, "{lo3} {hi3}");
        // A plane past the whole piece leaves nothing to keep.
        e.scene.active_mut().symmetry_center = Some(Vec3::new(5.0, 0.0, 0.0));
        e.symmetrize(0, true);
        assert!(e.job.is_none());
        assert!(e.status.starts_with("Nothing to keep"), "{}", e.status);
    }

    #[test]
    fn project_detail_snaps_the_active_piece_onto_another_visible_piece() {
        let mut e = editor();
        // High-detail sphere stays as the source; a smaller cube is the target.
        let source_id = e.scene.active().id;
        e.scene.active_mut().mesh.color.fill(Vec3::X);
        e.add_piece(Piece::new("Cage", primitives::cube(2, 0.6)), "Add Cage");
        let cage_i = e.scene.pieces.iter().position(|p| p.name == "Cage").unwrap();
        e.scene.set_active(cage_i);
        let before = e.scene.active().mesh.positions.clone();
        let tris = e.scene.active().mesh.triangle_count();
        e.project_detail();
        wait_job(&mut e);
        assert_eq!(e.scene.active().mesh.triangle_count(), tris, "topology stays");
        let after = &e.scene.active().mesh.positions;
        assert!(after.iter().zip(&before).any(|(a, b)| (*a - *b).length() > 0.05), "vertices moved");
        for v in after {
            assert!((v.length() - 1.0).abs() < 0.08, "on the unit sphere: {}", v.length());
        }
        assert!(!e.scene.active().mesh.is_painted(), "color transfer is off by default");
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before, "one undo step");
        // Hidden sources are skipped for Project detail; Project onto still works.
        e.scene.get_mut(source_id).unwrap().visible = false;
        e.project_detail();
        assert!(e.job.is_none());
        assert!(e.status.starts_with("Show another piece"), "{}", e.status);
        e.project_detail_color = true;
        e.view.show_vertex_color = false;
        e.scene.active_mut().mesh.mask[0] = 1.0;
        let before = e.scene.active().mesh.to_data();
        e.project_detail_onto(Some(source_id));
        wait_job(&mut e);
        let after = e.scene.active().mesh.to_data();
        assert_eq!(after.positions[0], before.positions[0]);
        assert_eq!(after.color[0], Vec3::ONE);
        assert_eq!(after.mask, before.mask);
        assert_eq!(after.triangles, before.triangles);
        assert_eq!(after.groups, before.groups);
        for v in &after.positions[1..] {
            assert!((v.length() - 1.0).abs() < 0.08, "{}", v.length());
        }
        assert!(after.color[1..].iter().all(|v| v.distance(Vec3::X) < 1e-5));
        assert!(e.view.show_vertex_color);
        e.undo();
        assert_eq!(e.scene.active().mesh.to_data().positions, before.positions);
        assert!(!e.scene.active().mesh.is_painted());
        e.redo();
        assert_eq!(e.scene.active().mesh.to_data().color, after.color);

        e.add_level();
        wait_job(&mut e);
        e.scene.active_mut().mesh.mask.fill(1.0);
        let revision = e.history.revision();
        e.project_detail_onto(Some(source_id));
        assert!(e.job.is_none());
        assert!(e.status.contains("fully masked"));
        assert!(e.scene.active().multires.is_some());
        assert_eq!(e.history.revision(), revision);
    }

    #[test]
    fn brush_size_on_the_model_follows_the_zoom() {
        let mut e = Editor::for_tests();
        let centre = Vec2::new(400.0, 300.0);
        e.pointer = Some(centre);
        e.brush_radius_pt = 50.0;
        // On screen (default): zooming leaves the on-screen size alone.
        e.camera.zoom(3.0);
        e.sync_model_radius();
        assert_eq!(e.brush_radius_pt, 50.0);
        e.camera.zoom(-3.0);
        // Switching keeps the circle the size it is.
        e.set_radius_on_model(true);
        assert!((e.brush_radius_pt - 50.0).abs() < 1e-3, "{}", e.brush_radius_pt);
        let world = e.brush_radius_world;
        assert!(world > 0.0);
        let at = |e: &Editor| {
            let (o, d) = e.camera.ray(e.canvas_local(centre), e.canvas_size());
            e.pick_piece(o, d).unwrap().1.point
        };
        let on_model = |e: &Editor| e.world_radius(at(e), e.brush_radius_pt);
        let before = on_model(&e);
        // Zoom in: the circle grows on screen, the size on the model stays.
        e.camera.zoom(4.0);
        e.sync_model_radius();
        assert!(e.brush_radius_pt > 60.0, "bigger on screen: {}", e.brush_radius_pt);
        assert!((e.brush_radius_world - world).abs() < 1e-6);
        assert!((on_model(&e) - before).abs() < before * 1e-3, "same on the model");
        // A press measures it too, so a stroke starts at the same size.
        e.camera.zoom(-6.0);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        // (The stroke raised the surface a little, which moves where it's measured.)
        assert!((on_model(&e) - before).abs() < before * 0.03, "{} vs {before}", on_model(&e));
        // [ and ] scale the size on the model.
        e.adjust_radius(2.0);
        assert!((e.brush_radius_world - world * 2.0).abs() < 1e-5);
        e.sync_model_radius();
        assert!((e.brush_radius_world - world * 2.0).abs() < 1e-5, "the next frame keeps it");
        // So does the on-screen size changed some other way (S slider).
        e.brush_radius_pt *= 0.5;
        e.sync_model_radius();
        assert!((e.brush_radius_world - world).abs() < world * 1e-3);
        // Remembered between sessions with the brush settings.
        e.remember_brushes = true;
        let s = e.settings();
        assert!(s.radius_on_model && s.brush_radius_world > 0.0);
        let mut next = Editor::for_tests();
        next.apply_settings(&s);
        next.pointer = Some(centre);
        next.sync_model_radius();
        assert!((next.brush_radius_world - e.brush_radius_world).abs() < 1e-6, "the size on the model is kept");
        // Back to on screen: the circle stays, and stops following the zoom.
        e.set_radius_on_model(false);
        let pt = e.brush_radius_pt;
        e.camera.zoom(2.0);
        e.sync_model_radius();
        assert_eq!(e.brush_radius_pt, pt);
    }

    #[test]
    fn group_from_mask_or_else_what_is_visible() {
        let mut e = Editor::for_tests();
        assert_eq!(
            e.keymap.command_for(crate::keymap::Chord::parse("ctrl+shift+w").unwrap()),
            Some(CommandId::GroupFromMask)
        );
        assert_eq!(e.keymap.command_for(crate::keymap::Chord::parse("ctrl+w").unwrap()), Some(CommandId::CloseTab));
        // A mask on the top half: just those faces get a new group.
        {
            let m = &mut e.scene.active_mut().mesh;
            for v in 0..m.vertex_count() {
                m.mask[v] = if m.positions[v].y > 0.2 { 1.0 } else { 0.0 };
            }
        }
        e.perform_command(CommandId::GroupFromMask);
        let m = &e.scene.active().mesh;
        let top: Vec<u32> = (0..m.triangle_count())
            .filter(|&t| m.triangles[t].iter().all(|&v| m.positions[v as usize].y > 0.2))
            .map(|t| m.groups()[t])
            .collect();
        let bottom = m.groups()[(0..m.triangle_count())
            .find(|&t| m.triangles[t].iter().all(|&v| m.positions[v as usize].y < 0.0))
            .unwrap()];
        assert!(top.iter().all(|&g| g == top[0]) && top[0] != bottom, "masked faces in their own group");
        assert!(e.status.starts_with("Group from mask"), "{}", e.status);
        e.undo();
        assert!(e.scene.active().mesh.groups().iter().all(|&g| g == bottom), "one undo step");
        // Nothing masked: everything visible becomes one new group.
        e.clear_mask();
        e.perform_command(CommandId::GroupFromMask);
        let g = e.scene.active().mesh.groups();
        assert!(g.iter().all(|&x| x == g[0]) && g[0] != bottom);
        assert!(e.status.starts_with("Group visible"), "{}", e.status);
    }

    #[test]
    fn a_brush_key_from_the_shelf_shows_on_the_brush_and_says_what_it_replaces() {
        let mut e = Editor::for_tests();
        let c = crate::keymap::Chord::parse("ctrl+s").unwrap();
        e.give_brush_key(BrushKind::Clay, c);
        assert!(e.status.contains(&format!("Clay brush: {}", c.label())), "{}", e.status);
        assert!(e.status.contains("no longer does Save"), "{}", e.status);
        assert_eq!(e.number_key(BrushKind::Clay), Some(c.label()));
        e.give_brush_key(BrushKind::Inflate, c);
        assert!(e.status.contains("taken from Clay"), "{}", e.status);
        // Clay goes back to its shelf number key.
        assert_eq!(e.number_key(BrushKind::Clay).as_deref(), Some("2"));
        e.pick_brush_from_key(BrushKind::Inflate);
        assert_eq!(e.brush_kind, BrushKind::Inflate);
    }

    #[test]
    fn shift_tab_hides_just_the_settings_panel_and_is_remembered() {
        let mut e = Editor::for_tests();
        assert!(e.show_panels && e.show_inspector);
        let chord = crate::keymap::Chord::parse("shift+tab").unwrap();
        assert_eq!(e.keymap.command_for(chord), Some(CommandId::ToggleSettingsPanel));
        e.perform_command(CommandId::ToggleSettingsPanel);
        assert!(e.show_panels && !e.show_inspector, "only the settings panel goes");
        assert!(!e.settings().settings_panel, "and stays hidden after a restart");
        e.perform_command(CommandId::ToggleSettingsPanel);
        assert!(e.show_inspector);
        // After Tab hid everything, Shift+Tab brings the panels back with
        // the settings panel showing.
        e.show_inspector = false;
        e.perform_command(CommandId::TogglePanels);
        assert!(!e.show_panels);
        e.perform_command(CommandId::ToggleSettingsPanel);
        assert!(e.show_panels && e.show_inspector);
    }

    #[test]
    fn zoom_keys_move_the_view_not_the_interface() {
        let mut e = Editor::for_tests();
        let (d0, scale) = (e.camera.distance, e.ui_scale);
        e.perform_command(CommandId::ZoomIn);
        assert!(e.camera.distance < d0, "closer");
        e.perform_command(CommandId::ZoomOut);
        assert!((e.camera.distance - d0).abs() < 1e-4 * d0, "back where it was");
        // The wheel's invert setting is for the wheel only.
        e.keymap.invert_wheel_zoom = true;
        e.perform_command(CommandId::ZoomIn);
        assert!(e.camera.distance < d0);
        assert_eq!(e.ui_scale, scale);
    }

    #[test]
    fn invert_and_fill_mask_leave_hidden_parts_alone() {
        let mut e = Editor::for_tests();
        let hidden: Vec<bool> = {
            let m = &e.scene.active().mesh;
            m.triangles.iter().map(|t| t.iter().all(|&v| m.positions[v as usize].y > 0.2)).collect()
        };
        e.scene.active_mut().mesh.set_hidden(hidden);
        let n = e.scene.active().mesh.vertex_count();
        let hidden_v: Vec<bool> = (0..n).map(|v| e.scene.active().mesh.is_vertex_hidden(v as u32)).collect();
        assert!(hidden_v.contains(&true) && hidden_v.contains(&false));
        e.invert_mask();
        let m = &e.scene.active().mesh;
        for (v, &h) in hidden_v.iter().enumerate() {
            assert_eq!(m.mask[v], if h { 0.0 } else { 1.0 }, "point {v}");
        }
        e.clear_mask();
        e.fill_mask();
        let m = &e.scene.active().mesh;
        for (v, &h) in hidden_v.iter().enumerate() {
            assert_eq!(m.mask[v], if h { 0.0 } else { 1.0 }, "point {v}");
        }
        e.undo();
        assert!(e.scene.active().mesh.mask.iter().all(|&m| m == 0.0), "one undo step");
    }

    #[test]
    fn mask_border_and_group_borders_are_undoable_and_say_when_there_is_none() {
        let mut e = editor();
        e.scene.active_mut().mesh.mask[0] = 0.5;
        // A closed sphere in one group: nothing to mask, and the mask is untouched.
        e.mask_border();
        assert!(e.status.starts_with("No border"), "{}", e.status);
        e.mask_group_borders();
        assert!(e.status.starts_with("No group borders"), "{}", e.status);
        assert_eq!(e.scene.active().mesh.mask[0], 0.5);
        // Hide the top: the edge of the visible part gets masked, in one undo step.
        let hidden: Vec<bool> = {
            let m = &e.scene.active().mesh;
            m.triangles.iter().map(|t| t.iter().all(|&v| m.positions[v as usize].y > 0.0)).collect()
        };
        e.scene.active_mut().mesh.set_hidden(hidden);
        e.mask_border();
        assert!(e.status.starts_with("Mask border:"), "{}", e.status);
        assert!(e.scene.active().mesh.mask.contains(&1.0));
        e.undo();
        assert_eq!(e.scene.active().mesh.mask[0], 0.5, "undo restores the old mask");
        assert!(!e.scene.active().mesh.mask.contains(&1.0));
        // Two groups: their meeting line gets masked.
        e.edit_faces("Show all", Mesh::show_all);
        let groups = {
            let m = &e.scene.active().mesh;
            m.triangles.iter().map(|t| u32::from(m.positions[t[0] as usize].x > 0.0)).collect()
        };
        e.scene.active_mut().mesh.set_groups(groups);
        e.mask_group_borders();
        assert!(e.status.starts_with("Mask group borders:"), "{}", e.status);
    }

    /// Move vertex 0 of piece `i` by `d` as one undo step.
    fn nudge_piece(e: &mut Editor, i: usize, label: &str, d: Vec3) {
        let doc = &mut e.documents[e.active_document];
        let id = doc.scene.pieces[i].id;
        let mesh = &doc.scene.pieces[i].mesh;
        doc.history.begin(label, id, mesh);
        doc.history.touch(mesh, 0);
        let mesh = &mut doc.scene.pieces[i].mesh;
        mesh.positions[0] += d;
        mesh.update_after_move(&[0]);
        doc.history.commit();
    }

    #[test]
    fn undo_on_this_piece_skips_the_others_and_the_setting_makes_it_the_default() {
        let mut e = editor();
        e.duplicate_active(None);
        let head = 0;
        e.scene.set_active(head);
        let (h0, t0) = (e.scene.pieces[0].mesh.positions[0], e.scene.pieces[1].mesh.positions[0]);
        nudge_piece(&mut e, 0, "Head stroke", Vec3::X);
        nudge_piece(&mut e, 1, "Hat stroke", Vec3::Y);
        // The normal undo takes back the hat; on this piece, the head.
        e.undo_piece();
        assert_eq!(e.scene.pieces[0].mesh.positions[0], h0, "{}", e.status);
        assert_eq!(e.scene.pieces[1].mesh.positions[0], t0 + Vec3::Y, "the hat keeps its stroke");
        assert!(e.status.starts_with("Undid Head stroke on"), "{}", e.status);
        e.undo_piece();
        assert!(e.status.starts_with("Nothing more to undo on"), "{}", e.status);
        e.redo_piece();
        assert_eq!(e.scene.pieces[0].mesh.positions[0], h0 + Vec3::X);
        // With the setting on, plain Undo works on the active piece.
        e.undo_per_piece = true;
        e.undo();
        assert_eq!(e.scene.pieces[0].mesh.positions[0], h0);
        assert_eq!(e.scene.pieces[1].mesh.positions[0], t0 + Vec3::Y);
        // And the whole-scene undo is still there.
        e.undo_scene();
        assert_eq!(e.scene.pieces[1].mesh.positions[0], t0);
        // A change that also changed other pieces, with newer changes after
        // it, is refused: Join removed the head, then the hat was sculpted.
        e.undo_per_piece = false;
        e.redo_scene();
        e.join_visible();
        let joined = e.scene.active_index();
        nudge_piece(&mut e, joined, "Joined stroke", Vec3::Z);
        e.undo_piece();
        assert!(e.status.starts_with("Undid Joined stroke"), "{}", e.status);
        e.undo_piece();
        assert!(
            e.status.starts_with("Nothing more to undo on"),
            "the join itself needs the whole-scene undo: {}",
            e.status
        );
        assert_eq!(e.scene.pieces.len(), 1, "nothing changed");
    }

    #[test]
    fn close_holes_fills_cut_openings_in_one_undo_step() {
        let mut e = editor();
        e.close_holes();
        assert_eq!(e.status, "No holes to close: the piece is already closed");
        // Cut a hole: hide the top cap and delete it.
        let hidden: Vec<bool> = {
            let m = &e.scene.active().mesh;
            m.triangles.iter().map(|t| t.iter().all(|&v| m.positions[v as usize].y > 0.7)).collect()
        };
        e.scene.active_mut().mesh.set_hidden(hidden);
        e.delete_hidden();
        let open = e.scene.active().mesh.triangle_count();
        assert!(!topo::boundary_loops(&e.scene.active().mesh.triangles).is_empty());
        e.close_holes();
        assert_eq!(e.status, "Closed 1 hole");
        let m = &e.scene.active().mesh;
        assert!(m.triangle_count() > open);
        assert!(topo::boundary_loops(&m.triangles).is_empty(), "still open");
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), open);
    }

    #[test]
    fn uvs_survive_sculpting_and_a_rebuild_that_drops_them_says_so() {
        let mut e = editor();
        // Give the sphere UVs (a spherical mapping), then cut a hole.
        let mut d = e.scene.active().mesh.to_data();
        d.uv = d
            .triangles
            .iter()
            .map(|t| {
                t.map(|v| {
                    let p = d.positions[v as usize];
                    oxy_mesh::Vec2::new(p.x.atan2(p.z), p.y)
                })
            })
            .collect();
        e.scene.active_mut().mesh = Mesh::from_data(d);
        e.watch_uvs();
        let hidden: Vec<bool> = {
            let m = &e.scene.active().mesh;
            m.triangles.iter().map(|t| t.iter().all(|&v| m.positions[v as usize].y > 0.7)).collect()
        };
        e.scene.active_mut().mesh.set_hidden(hidden);
        e.delete_hidden();
        e.watch_uvs();
        assert!(e.scene.active().mesh.has_uvs(), "deleting faces keeps the rest's UVs");
        assert!(e.toast.is_none());
        // A stroke moves points; the UVs stay.
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(430.0, 300.0));
        e.pointer_up();
        e.watch_uvs();
        assert!(e.scene.active().mesh.has_uvs());
        assert!(e.toast.is_none());
        // Close holes adds faces without UVs: they're dropped, and it says so.
        e.close_holes();
        e.watch_uvs();
        assert!(!e.scene.active().mesh.has_uvs());
        assert!(e.toast.as_ref().is_some_and(|t| t.text.contains("no UVs")), "{:?}", e.toast.as_ref().map(|t| &t.text));
        // Undo brings them back, with no second note.
        e.toast = None;
        e.undo();
        e.watch_uvs();
        assert!(e.scene.active().mesh.has_uvs());
        assert!(e.toast.is_none());
    }

    #[test]
    fn tube_brush_adds_the_tube_into_the_active_piece() {
        let mut e = editor();
        e.brush_kind = BrushKind::Tube;
        let before = e.scene.active().mesh.clone();
        let draw = |e: &mut Editor| {
            let path: Vec<Vec2> = (0..=30).map(|i| Vec2::new(400.0 + i as f32 * 9.0, 300.0 - i as f32 * 3.0)).collect();
            e.pointer = Some(path[0]);
            e.pointer_down(PointerButton::Primary);
            for &p in &path[1..] {
                e.pointer_moved(p);
            }
            e.pointer_up();
        };
        draw(&mut e);
        let into = e.tube.as_ref().expect("the brush draws a tube").into;
        assert_eq!(into, Some(e.scene.active().id), "aimed at the active piece");
        // A press away from the tube doesn't sculpt with the Tube brush.
        e.pointer = Some(Vec2::new(300.0, 420.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(320.0, 430.0));
        e.pointer_up();
        assert_eq!(e.scene.active().mesh.positions, before.positions);
        assert_eq!(e.history.undo_labels().count(), 0);

        e.accept_tube();
        assert_eq!(e.scene.pieces.len(), 1, "no new piece");
        let m = &e.scene.active().mesh;
        assert!(m.triangle_count() > before.triangle_count());
        let old_group = before.groups()[0];
        assert!(m.groups().iter().any(|&g| g != old_group), "the tube has its own face group");
        assert!(e.status.starts_with("Tube added to Sphere"), "{}", e.status);
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), before.triangle_count());

        // The window's checkbox can send it to a new piece instead.
        draw(&mut e);
        e.tube.as_mut().unwrap().into = None;
        e.accept_tube();
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn tube_editing_orbits_from_empty_space_makes_corners_and_merges_or_deletes_points() {
        let mut e = editor();
        e.brush_kind = BrushKind::Tube;
        let path: Vec<Vec2> =
            (0..=40).map(|i| Vec2::new(400.0 + i as f32 * 8.0, 300.0 + (i * i) as f32 * 0.12)).collect();
        e.pointer = Some(path[0]);
        e.pointer_down(PointerButton::Primary);
        for &p in &path[1..] {
            e.pointer_moved(p);
        }
        e.pointer_up();
        let points = e.tube.as_ref().expect("a tube is open").points.clone();
        assert!(points.len() >= 4, "{} points", points.len());
        let screen = |e: &Editor, i: usize| e.tube_screen(e.tube.as_ref().unwrap().points[i]).unwrap();
        let click = |e: &mut Editor, at: Vec2| {
            e.pointer = Some(at);
            e.pointer_down(PointerButton::Primary);
            e.pointer_up();
        };

        // Dragging away from the tube orbits; the tube stays as it is.
        let yaw = e.camera.yaw;
        e.pointer = Some(Vec2::new(60.0, 60.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(140.0, 60.0));
        e.pointer_up();
        assert!((e.camera.yaw - yaw).abs() > 1e-3, "orbited");
        assert_eq!(e.tube.as_ref().unwrap().points, points);

        // A double-click on a point makes it a sharp corner; again, smooth.
        let at = screen(&e, 1);
        click(&mut e, at);
        assert!(!e.tube.as_ref().unwrap().sharp[1], "one click only picks it");
        click(&mut e, at);
        assert!(e.tube.as_ref().unwrap().sharp[1]);
        let smooth_preview = e.tube.as_ref().unwrap().preview.positions.clone();
        e.update_tube();
        assert_ne!(e.tube.as_ref().unwrap().preview.positions, smooth_preview, "the preview has the corner");
        click(&mut e, at);
        click(&mut e, at);
        assert!(!e.tube.as_ref().unwrap().sharp[1]);
        click(&mut e, at);
        click(&mut e, at);

        // Dropping a point onto its neighbour merges them.
        let n = e.tube.as_ref().unwrap().points.len();
        let (from, to) = (screen(&e, 2), screen(&e, 3));
        e.pointer = Some(from);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(from.lerp(to, 0.5));
        e.pointer_moved(to);
        e.pointer_up();
        assert_eq!(e.tube.as_ref().unwrap().points.len(), n - 1, "{}", e.status);
        assert_eq!(e.tube.as_ref().unwrap().sharp.len(), n - 1);
        assert!(e.status.contains("merged"), "{}", e.status);

        // Delete removes the picked point, down to two.
        let at = screen(&e, 2);
        click(&mut e, at);
        e.tube_delete_selected();
        assert_eq!(e.tube.as_ref().unwrap().points.len(), n - 2);
        while e.tube.as_ref().unwrap().points.len() > 2 {
            let at = screen(&e, 0);
            click(&mut e, at);
            e.tube_delete_selected();
        }
        let at = screen(&e, 0);
        click(&mut e, at);
        e.tube_delete_selected();
        assert_eq!(e.tube.as_ref().unwrap().points.len(), 2);
        assert!(e.status.contains("at least two"), "{}", e.status);
    }

    #[test]
    fn a_tube_profile_is_kept_after_accept_and_edit_and_the_next_tube_starts_with_it() {
        use oxy_mesh::primitives::TubeProfile;
        let mut e = editor();
        let points = vec![Vec3::new(-0.5, 1.2, 0.0), Vec3::new(0.5, 1.4, 0.0)];
        e.open_tube(points.clone(), 0.05, None);
        let round = e.tube.as_ref().unwrap().preview.triangles.len();
        // Smooth, with sharp corners along the bottom.
        let square = TubeProfile {
            points: vec![Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0), Vec2::new(1.0, 1.0), Vec2::new(-1.0, 1.0)],
            smooth: true,
            sharp: vec![true, true, false, false],
        };
        e.tube.as_mut().unwrap().profile = Some(square.clone());
        e.tube.as_mut().unwrap().sides = 12;
        e.update_tube();
        assert_ne!(e.tube.as_ref().unwrap().preview.triangles.len(), round, "the preview takes the profile");
        e.accept_tube();
        assert_eq!(e.scene.active().tubes.last().unwrap().profile.as_ref(), Some(&square));
        assert!(e.can_edit_tube());
        e.edit_tube();
        assert_eq!(e.tube.as_ref().expect("reopened").profile.as_ref(), Some(&square));
        e.cancel_tube();
        // The next tube starts with it, as with Twist and Braid.
        e.open_tube(points, 0.05, None);
        assert_eq!(e.tube.as_ref().unwrap().profile.as_ref(), Some(&square));
    }

    #[test]
    fn undo_while_a_tube_is_open_undoes_the_tubes_own_edits() {
        let mut e = editor();
        let sphere = e.scene.active().mesh.positions.clone();
        let labels = e.history.undo_labels().count();
        e.open_tube(vec![Vec3::new(-0.5, 1.2, 0.0), Vec3::new(0.5, 1.4, 0.0)], 0.05, None);
        e.tube_settle(false);
        // Two gestures: a profile, then a thickness.
        e.tube.as_mut().unwrap().profile = Some(oxy_mesh::primitives::TubeProfile {
            points: vec![Vec2::new(-1.0, -1.0), Vec2::new(1.0, -1.0), Vec2::new(0.0, 1.0)],
            smooth: false,
            sharp: Vec::new(),
        });
        // Still dragging: no step yet. Let go: one step.
        e.tube_settle(true);
        assert!(!e.tube_redo());
        e.tube_settle(false);
        e.tube.as_mut().unwrap().radii = vec![0.2, 0.2];
        e.tube_settle(false);
        // Undo (Ctrl+Z) steps back through the tube, not the scene.
        e.undo();
        assert_eq!(e.tube.as_ref().unwrap().radii, vec![0.05, 0.05]);
        assert!(e.tube.as_ref().unwrap().profile.is_some());
        e.undo();
        assert!(e.tube.as_ref().unwrap().profile.is_none());
        assert_eq!(e.history.undo_labels().count(), labels, "the scene's history is untouched");
        assert_eq!(e.scene.active().mesh.positions, sphere);
        e.redo();
        assert!(e.tube.as_ref().unwrap().profile.is_some());
        // A new edit clears what could be redone.
        e.tube.as_mut().unwrap().sides = 9;
        e.tube_settle(false);
        assert!(!e.tube_redo());
        // Past the tube's first edit, Undo closes it, without touching the scene.
        e.undo();
        e.undo();
        assert!(e.tube.is_some(), "still open after undoing its steps");
        e.undo();
        assert!(e.tube.is_none(), "the next Undo closes it");
        assert_eq!(e.history.undo_labels().count(), labels);
        e.open_tube(vec![Vec3::new(-0.5, 1.2, 0.0), Vec3::new(0.5, 1.4, 0.0)], 0.05, None);
        // Once the tube is accepted, Undo is the scene's again: it removes the tube.
        e.accept_tube();
        assert_eq!(e.scene.pieces.len(), 2);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
    }

    #[test]
    fn a_sharp_tube_corner_is_kept_after_accept_and_edit() {
        let mut e = editor();
        let points = vec![Vec3::new(-0.5, 1.2, 0.0), Vec3::new(0.0, 1.5, 0.0), Vec3::new(0.5, 1.2, 0.0)];
        e.open_tube(points, 0.05, None);
        e.tube.as_mut().unwrap().sharp[1] = true;
        e.accept_tube();
        assert_eq!(e.scene.active().tubes.last().unwrap().sharp, vec![false, true, false]);
        e.edit_tube();
        assert_eq!(e.tube.as_ref().expect("reopened").sharp, vec![false, true, false]);
    }

    #[test]
    fn a_tube_can_be_edited_again_after_accept() {
        let mut e = editor();
        e.brush_kind = BrushKind::Tube;
        let sphere = e.scene.active().mesh.clone();
        assert!(!e.can_edit_tube());
        let path: Vec<Vec2> = (0..=30).map(|i| Vec2::new(400.0 + i as f32 * 9.0, 300.0 - i as f32 * 3.0)).collect();
        e.pointer = Some(path[0]);
        e.pointer_down(PointerButton::Primary);
        for &p in &path[1..] {
            e.pointer_moved(p);
        }
        e.pointer_up();
        e.tube.as_mut().unwrap().mirror = false;
        e.update_tube();
        let drawn = e.tube.as_ref().unwrap().points.clone();
        e.accept_tube();
        let added = e.scene.active().mesh.clone();
        let group = *added.groups().last().unwrap();
        assert!(e.can_edit_tube());

        // Reopen it: same path, its old faces hidden while it's open.
        e.edit_tube();
        let t = e.tube.as_ref().expect("the tube is open again");
        assert_eq!(t.points, drawn);
        assert!(t.replace.is_some());
        let m = &e.scene.active().mesh;
        assert!(m.groups().iter().zip(m.hidden()).all(|(&g, &h)| h == (g == group)));
        // Cancel shows it again, unchanged.
        e.cancel_tube();
        assert!(e.scene.active().mesh.hidden().iter().all(|&h| !h));
        assert_eq!(e.history.undo_labels().count(), 1);

        // Edit: thinner and with fewer sides. Update replaces only the tube.
        e.edit_tube();
        let t = e.tube.as_mut().unwrap();
        t.radii.iter_mut().for_each(|r| *r *= 0.5);
        t.sides = 8;
        e.update_tube();
        e.accept_tube();
        assert!(e.tube.is_none());
        let m = e.scene.active().mesh.clone();
        assert!(m.hidden().iter().all(|&h| !h));
        assert_eq!(e.history.undo_labels().last(), Some("Edit tube"));
        let sphere_group = sphere.groups()[0];
        let print = |m: &Mesh, g| oxy_doc::group_fingerprint(m, g);
        let (now, was) = (print(&m, sphere_group), print(&sphere, sphere_group));
        assert!(now.0 == was.0 && now.1.distance(was.1) < 1e-3, "the sphere is untouched: {now:?} {was:?}");
        assert_eq!(
            m.groups().iter().filter(|&&g| g == group).count() + sphere.triangle_count(),
            m.triangle_count(),
            "the new tube is in the same face group"
        );
        assert!(m.triangle_count() < added.triangle_count(), "fewer sides");
        // It can be edited yet again, with the new shape.
        assert_eq!(e.scene.active().tube_recipe().unwrap().sides, 8);
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), added.triangle_count());
        assert_eq!(e.scene.active().tube_recipe().unwrap().sides, 24, "undo brings back the old tube's recipe");
        e.redo();
        assert_eq!(e.scene.active().tube_recipe().unwrap().sides, 8);

        // Undo while editing, with no edits to the tube, closes the edit,
        // with the faces shown.
        e.edit_tube();
        e.undo();
        assert!(e.tube.is_none());
        assert!(e.scene.active().mesh.hidden().iter().all(|&h| !h));
        e.redo();

        // Sculpting the tube makes it ordinary mesh: no longer editable.
        let piece = e.scene.active_mut();
        let t = piece.mesh.groups().iter().position(|&g| g == group).unwrap();
        let v = piece.mesh.triangles[t][0] as usize;
        piece.mesh.positions[v] += Vec3::splat(0.01);
        assert!(!e.can_edit_tube());
        e.edit_tube();
        assert!(e.tube.is_none());
    }

    #[test]
    fn a_braided_coiled_tube_reopens_with_its_shape_and_the_next_tube_starts_with_it() {
        use oxy_mesh::primitives::TubeShape;
        let mut e = editor();
        e.brush_kind = BrushKind::Tube;
        let draw = |e: &mut Editor| {
            let path: Vec<Vec2> = (0..=30).map(|i| Vec2::new(400.0 + i as f32 * 9.0, 300.0 - i as f32 * 3.0)).collect();
            e.pointer = Some(path[0]);
            e.pointer_down(PointerButton::Primary);
            for &p in &path[1..] {
                e.pointer_moved(p);
            }
            e.pointer_up();
        };
        draw(&mut e);
        let plain = e.tube.as_ref().unwrap().preview.triangle_count();
        let shape =
            TubeShape { twist: 1.0, coil_size: 2.0, coil_turns: 3.0, braid: true, spread: 0.5, braid_turns: 5.0 };
        e.tube.as_mut().unwrap().shape = shape;
        e.update_tube();
        assert!(e.tube.as_ref().unwrap().preview.triangle_count() > 2 * plain, "three strands in the preview");
        e.accept_tube();
        assert_eq!(e.scene.active().tube_recipe().unwrap().shape, shape);
        // Saved and loaded, it is still editable, with its shape.
        let bytes = oxy_doc::format::encode(&e.scene.to_data());
        let loaded = oxy_doc::format::decode(&bytes).unwrap().pieces.pop().unwrap().into_piece();
        assert_eq!(loaded.tube_recipe().map(|r| r.shape), Some(shape));
        e.edit_tube();
        assert_eq!(e.tube.as_ref().unwrap().shape, shape);
        e.cancel_tube();
        // The next tube drawn starts out shaped the same.
        draw(&mut e);
        assert_eq!(e.tube.as_ref().unwrap().shape, shape);
        e.cancel_tube();
    }

    #[test]
    fn tube_tool_draws_shapes_and_adds_one_piece() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        e.start_tube();
        // Drag from the middle of the sphere out to the right and down.
        let path: Vec<Vec2> =
            (0..=40).map(|i| Vec2::new(400.0 + i as f32 * 8.0, 300.0 + (i * i) as f32 * 0.12)).collect();
        e.pointer = Some(path[0]);
        e.pointer_down(PointerButton::Primary);
        for &p in &path[1..] {
            e.pointer_moved(p);
        }
        e.pointer_up();
        assert_eq!(e.scene.active().mesh.positions, before, "drawing a tube doesn't sculpt");
        assert_eq!(e.scene.pieces.len(), 1, "nothing is added until Accept");
        let tube = e.tube.as_ref().expect("a tube is open");
        let n = tube.points.len();
        assert!((2..=8).contains(&n), "{n} points");
        // It starts on the model.
        assert!((tube.points[0].length() - 1.0).abs() < 0.05, "first point {}", tube.points[0]);
        assert!(!tube.preview.triangles.is_empty());

        // Drag the last point up: it moves, and the preview follows.
        let last = n - 1;
        let at = e.tube_screen(e.tube.as_ref().unwrap().points[last]).unwrap();
        let old = e.tube.as_ref().unwrap().points[last];
        e.pointer = Some(at);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(at - Vec2::new(0.0, 60.0));
        e.pointer_up();
        e.update_tube();
        let moved = e.tube.as_ref().unwrap().points[last];
        assert!(moved.y > old.y + 0.05, "{old} -> {moved}");
        assert!(e.tube.as_ref().unwrap().preview.positions.iter().any(|p| p.y > old.y + 0.05));

        // Shift+drag up on a point makes it thicker there.
        let r0 = e.tube.as_ref().unwrap().radii[last];
        let at = e.tube_screen(moved).unwrap();
        e.pointer = Some(at);
        e.modifiers.shift = true;
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(at - Vec2::new(0.0, 120.0));
        e.pointer_up();
        e.modifiers.shift = false;
        let r1 = e.tube.as_ref().unwrap().radii[last];
        assert!((r1 / r0 - 2.0).abs() < 0.05, "radius {r0} -> {r1}");

        // Click the line between the first two points: a point is added.
        let t = e.tube.as_ref().unwrap();
        let (a, b) = (e.tube_screen(t.points[0]).unwrap(), e.tube_screen(t.points[1]).unwrap());
        let count = t.points.len();
        e.pointer = Some(a.lerp(b, 0.5));
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert_eq!(e.tube.as_ref().unwrap().points.len(), count + 1);
        // Alt+click it again: removed.
        let at = e.tube_screen(e.tube.as_ref().unwrap().points[1]).unwrap();
        e.pointer = Some(at);
        e.modifiers.alt = true;
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        e.modifiers.alt = false;
        assert_eq!(e.tube.as_ref().unwrap().points.len(), count);

        // Mirror makes a copy on the other side of the X plane.
        e.tube.as_mut().unwrap().mirror = true;
        e.update_tube();
        let m = &e.tube.as_ref().unwrap().preview;
        let (lo, hi) = m.positions.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.x), hi.max(p.x)));
        assert!((lo + hi).abs() < 1e-3, "mirrored about x = 0: {lo}..{hi}");

        // Accept: one new piece, one undo step.
        e.accept_tube();
        assert!(e.tube.is_none());
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.active().name, "Tube");
        assert_eq!(e.scene.pieces[0].mesh.positions, before);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);

        // Cancel leaves nothing behind.
        e.start_tube();
        e.pointer = Some(path[0]);
        e.pointer_down(PointerButton::Primary);
        for &p in &path[1..] {
            e.pointer_moved(p);
        }
        e.pointer_up();
        assert!(e.tube.is_some());
        e.cancel_tube();
        assert!(e.tube.is_none() && !e.tube_armed);
        assert_eq!(e.scene.pieces.len(), 1);
    }

    fn sphere_screen(e: &Editor, i: usize) -> Vec2 {
        e.tube_screen(e.spheres.as_ref().unwrap().armature.spheres[i].center).unwrap()
    }

    fn drag_on(e: &mut Editor, from: Vec2, to: Vec2) {
        e.pointer = Some(from);
        e.pointer_down(PointerButton::Primary);
        for k in 1..=10 {
            e.pointer_moved(from.lerp(to, k as f32 / 10.0));
        }
        e.pointer_up();
        e.spheres_settle(false);
    }

    #[test]
    fn oxyspheres_drags_add_move_resize_and_delete_spheres_with_their_own_undo() {
        let mut e = editor();
        e.symmetry.x = true;
        e.start_spheres();
        e.spheres_settle(false);
        let root = sphere_screen(&e, 0);
        let len = |e: &Editor| e.spheres.as_ref().unwrap().armature.len();
        // A click on the root only picks it.
        drag_on(&mut e, root, root);
        assert_eq!(len(&e), 1);
        // Dragging from it pulls out a child, and its mirror twin.
        drag_on(&mut e, root, root + Vec2::new(160.0, -20.0));
        assert_eq!(len(&e), 3, "{}", e.status);
        let a = e.spheres.as_ref().unwrap().armature.clone();
        assert!(a.spheres[1].center.x > a.spheres[0].center.x + 0.3);
        assert!((a.spheres[2].center.x + a.spheres[1].center.x - 2.0 * a.spheres[0].center.x).abs() < 1e-4);
        assert_eq!(e.spheres.as_ref().unwrap().selected, Some(1));
        // Shift+drag moves it (and the twin); Ctrl+drag up makes it bigger.
        let child = sphere_screen(&e, 1);
        e.modifiers.shift = true;
        drag_on(&mut e, child, child + Vec2::new(0.0, -60.0));
        e.modifiers.shift = false;
        let b = e.spheres.as_ref().unwrap().armature.clone();
        assert!(b.spheres[1].center.y > a.spheres[1].center.y + 0.1);
        assert_eq!(b.spheres[2].center.y, b.spheres[1].center.y);
        assert_eq!(b.len(), 3, "moving doesn't add");
        let child = sphere_screen(&e, 1);
        e.modifiers.ctrl = true;
        drag_on(&mut e, child, child + Vec2::new(0.0, -120.0));
        e.modifiers.ctrl = false;
        let c = e.spheres.as_ref().unwrap().armature.clone();
        assert!((c.spheres[1].radius / b.spheres[1].radius - 2.0).abs() < 0.05, "doubled");
        assert_eq!(c.spheres[2].radius, c.spheres[1].radius);
        // A click on the link puts a sphere on it, on both sides.
        let mid = sphere_screen(&e, 0).lerp(sphere_screen(&e, 1), 0.5);
        drag_on(&mut e, mid, mid);
        assert_eq!(len(&e), 5, "{}", e.status);
        // Undo steps back through the armature, not the scene.
        e.undo();
        assert_eq!(e.spheres.as_ref().unwrap().armature, c);
        e.undo();
        assert_eq!(e.spheres.as_ref().unwrap().armature, b);
        e.redo();
        assert_eq!(e.spheres.as_ref().unwrap().armature, c);
        // Alt+click removes the child with its twin; Delete can't take the root.
        e.modifiers.alt = true;
        let child = sphere_screen(&e, 1);
        drag_on(&mut e, child, child);
        e.modifiers.alt = false;
        assert_eq!(len(&e), 1);
        e.spheres.as_mut().unwrap().selected = Some(0);
        e.spheres_delete_selected();
        assert_eq!(len(&e), 1);
        // Dragging away from the spheres orbits.
        let yaw = e.camera.yaw;
        drag_on(&mut e, Vec2::new(60.0, 60.0), Vec2::new(140.0, 60.0));
        assert!((e.camera.yaw - yaw).abs() > 1e-3);
        assert_eq!(e.scene.pieces.len(), 1, "nothing in the scene yet");
        assert_eq!(e.history.undo_labels().count(), 0);
    }

    #[test]
    fn oxyspheres_rotate_from_spheres_and_links_with_undo_and_save() {
        use crate::oxyspheres::{SphereAxis, SphereMode};
        let mut e = editor();
        e.start_spheres();
        let edit = e.spheres.as_mut().unwrap();
        edit.mode = SphereMode::Rotate;
        edit.rotation_axis = SphereAxis::Z;
        edit.armature = oxy_mesh::armature::Armature::new(Vec3::ZERO, 0.12, None);
        let child = edit.armature.add_child(0, Vec3::X * 0.65, 0.1);
        let tip = edit.armature.add_child(child, Vec3::new(1.1, 0.3, 0.0), 0.08);
        let original = edit.armature.clone();
        assert!(!edit.follow);

        let from = sphere_screen(&e, child);
        let quarter_turn = Vec2::X * 120.0 * e.pixels_per_point;
        drag_on(&mut e, from, from + quarter_turn);
        let posed = e.spheres.as_ref().unwrap().armature.clone();
        assert_eq!(posed.spheres[0], original.spheres[0]);
        assert!(posed.spheres[child].center.distance(Vec3::Y * 0.65) < 1e-5);
        assert!(posed.spheres[tip].center.distance(Vec3::new(-0.3, 1.1, 0.0)) < 1e-5);
        e.undo();
        assert_eq!(e.spheres.as_ref().unwrap().armature, original);
        e.redo();
        assert_eq!(e.spheres.as_ref().unwrap().armature, posed);

        e.spheres.as_mut().unwrap().rotation_axis = SphereAxis::Link;
        let from = sphere_screen(&e, 0).lerp(sphere_screen(&e, child), 0.5);
        drag_on(&mut e, from, from + quarter_turn);
        let twisted = e.spheres.as_ref().unwrap().armature.clone();
        assert_eq!(twisted.len(), posed.len());
        assert!(twisted.spheres[child].center.distance(posed.spheres[child].center) < 1e-5);
        assert!(twisted.spheres[tip].center.distance(Vec3::new(0.0, 1.1, 0.3)) < 1e-5);
        e.undo();
        assert_eq!(e.spheres.as_ref().unwrap().armature, posed);
        e.redo();
        assert_eq!(e.spheres.as_ref().unwrap().armature, twisted);

        e.finish_spheres();
        let bytes = oxy_doc::format::encode(&e.scene.to_data());
        let scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        assert_eq!(scene.active().spheres.as_ref().unwrap().armature, twisted);
    }

    #[test]
    fn oxyspheres_stay_a_piece_of_their_own_that_makes_meshes_any_time() {
        let mut e = editor();
        e.start_spheres();
        {
            let s = e.spheres.as_mut().unwrap();
            s.resolution = 40;
            let r = s.armature.spheres[0].radius;
            let c = s.armature.spheres[0].center;
            s.armature.add_child(0, c + Vec3::X * r * 3.0, r * 0.6);
        }
        e.update_spheres();
        assert!(e.preview_mesh_mut().is_some(), "the spheres are drawn");
        // Make mesh: the spheres become a piece (hidden) and the mesh another.
        e.accept_spheres();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 3, "the sphere, the spheres and the mesh");
        let spheres = e.scene.pieces.iter().position(|p| p.is_spheres()).unwrap();
        assert!(!e.scene.pieces[spheres].visible, "out of the mesh's way");
        assert_eq!(e.scene.active().name, "OxySpheres mesh");
        assert!(!e.scene.active().is_spheres() && !e.can_edit_spheres());
        assert_eq!(e.history.undo_labels().count(), 1, "one undo step");
        let first = e.scene.active().mesh.clone();

        // Sculpting the mesh doesn't touch the spheres.
        let n = e.scene.active().mesh.vertex_count();
        e.scene.active_mut().mesh.positions[n / 2] += Vec3::splat(0.05);
        // Reopen the spheres: hidden drawing while open; Cancel leaves them.
        e.scene.set_active(spheres);
        assert!(e.can_edit_spheres());
        e.edit_spheres();
        assert_eq!(e.spheres.as_ref().unwrap().armature.len(), 3, "mirrored by default with X symmetry");
        e.cancel_spheres();
        assert_eq!(e.history.undo_labels().count(), 1);

        // A bigger end sphere, then Make mesh again: a second mesh, the
        // first one kept, and the spheres updated in place.
        e.edit_spheres();
        e.spheres.as_mut().unwrap().armature.set_radius(1, 0.5);
        e.accept_spheres();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 4);
        assert_eq!(e.scene.pieces.iter().filter(|p| p.is_spheres()).count(), 1);
        assert_ne!(e.scene.active().mesh.triangle_count(), first.triangle_count());
        assert_eq!(e.scene.pieces[spheres].spheres.as_ref().unwrap().armature.spheres[1].radius, 0.5);
        // Undo takes the second mesh away and brings the old spheres back.
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.scene.pieces[spheres].spheres.as_ref().unwrap().armature.spheres[1].radius < 0.5);

        // Done keeps the spheres without making a mesh, shown, one step.
        e.scene.set_active(spheres);
        e.edit_spheres();
        e.spheres.as_mut().unwrap().armature.set_radius(1, 0.3);
        e.finish_spheres();
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.scene.pieces[spheres].visible);
        assert_eq!(e.scene.pieces[spheres].spheres.as_ref().unwrap().armature.spheres[1].radius, 0.3);
        // A press on the shown spheres opens them; nothing is sculpted.
        e.scene.set_active(spheres);
        let bounds = e.scene.pieces[spheres].mesh.bounds();
        e.camera.frame(bounds);
        let at = e.tube_screen(e.scene.pieces[spheres].spheres.as_ref().unwrap().armature.spheres[0].center).unwrap();
        e.pointer = Some(at);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert!(e.spheres.is_some(), "{}", e.status);
    }

    #[test]
    fn make_mesh_again_updates_the_last_mesh_while_it_is_unsculpted() {
        let mut e = editor();
        e.start_spheres();
        {
            let s = e.spheres.as_mut().unwrap();
            s.resolution = 40;
            let r = s.armature.spheres[0].radius;
            let c = s.armature.spheres[0].center;
            s.armature.add_child(0, c + Vec3::X * r * 3.0, r * 0.6);
        }
        e.accept_spheres();
        wait_job(&mut e);
        let mesh = e.scene.pieces.iter().position(|p| p.name == "OxySpheres mesh").unwrap();
        let spheres = e.scene.pieces.iter().position(|p| p.is_spheres()).unwrap();
        let first = e.scene.pieces[mesh].mesh.clone();
        // Edit the spheres (and close them with Done once: it keeps the
        // link), then Make mesh: the same piece gets the new mesh.
        e.scene.set_active(spheres);
        e.edit_spheres();
        e.finish_spheres();
        e.scene.set_active(spheres);
        e.edit_spheres();
        e.spheres.as_mut().unwrap().armature.set_radius(1, 0.5);
        e.accept_spheres();
        wait_job(&mut e);
        assert_eq!(
            e.scene.pieces.len(),
            3,
            "no new piece: {:?}",
            e.scene.pieces.iter().map(|p| &p.name).collect::<Vec<_>>()
        );
        assert_eq!(e.scene.active().name, "OxySpheres mesh");
        assert_ne!(e.scene.pieces[mesh].mesh.positions, first.positions, "updated");
        assert!(e.history.undo_labels().last().is_some_and(|l| l.contains("update")));
        // Undo brings the first mesh back.
        e.undo();
        assert_eq!(e.scene.pieces[mesh].mesh.positions, first.positions);
        e.redo();
        // Once sculpted, Make mesh adds a new piece instead.
        let n = e.scene.pieces[mesh].mesh.vertex_count();
        e.scene.pieces[mesh].mesh.positions[n / 2] += Vec3::splat(0.05);
        e.scene.set_active(spheres);
        e.edit_spheres();
        e.spheres.as_mut().unwrap().armature.set_radius(1, 0.4);
        e.accept_spheres();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 4, "the sculpted mesh stays");
        assert!(
            e.status.contains("Previous mesh was not replaced") && e.status.contains("sculpted"),
            "status explains the skip: {}",
            e.status
        );
    }

    #[test]
    fn oxyspheres_update_the_original_after_a_duplicate_is_reordered_and_saved() {
        let mut e = editor();
        e.start_spheres();
        e.spheres.as_mut().unwrap().resolution = 40;
        e.accept_spheres();
        wait_job(&mut e);

        let original = e.scene.active_index();
        e.duplicate_active(None);
        let duplicate = e.scene.active_index();
        let duplicate_name = e.scene.active().name.clone();
        e.scene.pieces.swap(original, duplicate);

        let bytes = oxy_doc::format::encode(&e.scene.to_data());
        let scene = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        e.replace_document(scene, None);
        let original_id = e.scene.pieces[duplicate].id;
        let duplicate_id = e.scene.pieces[original].id;
        let original_before = e.scene.get(original_id).unwrap().mesh.positions.clone();
        let duplicate_before = e.scene.get(duplicate_id).unwrap().mesh.positions.clone();
        let spheres = e.scene.pieces.iter().position(|p| p.is_spheres()).unwrap();
        e.scene.set_active(spheres);
        e.edit_spheres();
        let armature = &mut e.spheres.as_mut().unwrap().armature;
        armature.set_radius(0, armature.spheres[0].radius * 1.5);
        e.accept_spheres();
        wait_job(&mut e);

        assert_eq!(e.scene.pieces.len(), 4);
        assert_eq!(e.scene.active().id, original_id);
        let duplicate = e.scene.get(duplicate_id).unwrap();
        assert_eq!(duplicate.name, duplicate_name);
        assert_eq!(duplicate.mesh.positions, duplicate_before);
        assert_ne!(e.scene.active().mesh.positions, original_before);
        e.undo();
        assert_eq!(e.scene.get(original_id).unwrap().mesh.positions, original_before);
        e.redo();
        assert_ne!(e.scene.get(original_id).unwrap().mesh.positions, original_before);

        // Painting does not change the geometry fingerprint, but regeneration
        // must still preserve the paint by creating a new piece.
        e.scene.get_mut(original_id).unwrap().mesh.color[0] = Vec3::ZERO;
        e.scene.set_active(spheres);
        e.edit_spheres();
        e.accept_spheres();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 5);
        assert_ne!(e.scene.active().id, original_id);
        assert_eq!(e.scene.get(original_id).unwrap().mesh.color[0], Vec3::ZERO);
    }

    #[test]
    fn oxyspheres_quad_mesh_round_trips_with_its_polygon_boundaries() {
        let mut e = editor();
        e.start_spheres();
        let edit = e.spheres.as_mut().unwrap();
        edit.quad_skin = true;
        edit.quad_subdivision = 1;
        edit.armature = oxy_mesh::armature::Armature::new(Vec3::ZERO, 0.3, None);
        edit.armature.add_child(0, Vec3::Y * 2.0, 0.2);
        e.accept_spheres();
        wait_job(&mut e);

        let output = e.scene.active().id;
        let positions = e.scene.active().mesh.positions.clone();
        assert_eq!(e.scene.active().mesh.known_polygons().unwrap().0.len(), 64);
        e.undo();
        assert!(e.scene.get(output).is_none());
        e.redo();
        assert_eq!(e.scene.active().mesh.positions, positions);

        let bytes = oxy_doc::format::encode(&e.scene.to_data());
        let data = oxy_doc::format::decode(&bytes).unwrap();
        let scene = Scene::from_data(data).unwrap();
        let mesh = &scene.active().mesh;
        assert_eq!(mesh.known_polygons().unwrap().0.len(), 64);
        let cage = oxy_mesh::polyedit::cage_from_mesh(mesh);
        assert_eq!(cage.quad_count(), 64);
        let mut obj = Vec::new();
        oxy_io::write_obj(mesh, &mut obj).unwrap();
        let obj = std::str::from_utf8(&obj).unwrap();
        let faces: Vec<_> = obj.lines().filter(|l| l.starts_with("f ")).collect();
        assert_eq!(faces.len(), 64);
        assert!(faces.iter().all(|l| l.split_whitespace().count() == 5));

        let generated = scene.active().id;
        let source = scene.pieces.iter().position(Piece::is_spheres).unwrap();
        assert_eq!(scene.pieces[source].spheres.as_ref().unwrap().quad_subdivision, Some(1));
        e.replace_document(scene, None);
        e.scene.set_active(source);
        e.edit_spheres();
        let edit = e.spheres.as_ref().unwrap();
        assert!(edit.quad_skin);
        assert_eq!(edit.quad_subdivision, 1);
        e.cancel_spheres();
        let mesh = e.scene.index_of(generated).unwrap();
        e.scene.set_active(mesh);
        e.frame_active();
        e.start_poly_edit();
        let [x, y, w, h] = e.canvas;
        assert!(matches!(
            e.poly_element_at(Vec2::new(x + w * 0.5, y + h * 0.5)),
            Some(crate::polyedit::Element::Face(..))
        ));
    }

    #[test]
    fn oxyspheres_make_mesh_connects_three_way_junctions() {
        let mut e = editor();
        e.start_spheres();
        let edit = e.spheres.as_mut().unwrap();
        edit.quad_skin = true;
        edit.quad_subdivision = 1;
        edit.armature = oxy_mesh::armature::Armature::new(Vec3::ZERO, 0.4, Some(0.0));
        edit.armature.add_child(0, Vec3::new(2.0, -0.8, 0.0), 0.18);
        let upper = edit.armature.add_child(0, Vec3::Y * 3.0, 0.4);
        edit.armature.add_child(upper, Vec3::new(2.0, 3.8, 0.0), 0.18);
        let armature = edit.armature.clone();

        e.accept_spheres();
        wait_job(&mut e);
        assert!(e.spheres.is_none(), "{}", e.status);
        let output = e.scene.active();
        let id = output.id;
        assert!(oxy_topo::check_watertight(&output.mesh));
        let (quads, triangles) = output.mesh.quad_and_triangle_counts();
        assert!(quads > 0);
        assert_eq!(triangles, 0);
        assert!(e.scene.pieces.iter().any(|p| p.spheres.as_ref().is_some_and(|s| s.armature == armature)));
        e.undo();
        assert!(e.scene.get(id).is_none());
        e.redo();
        assert_eq!(e.scene.active().id, id);
    }

    #[test]
    fn oxyspheres_make_mesh_builds_five_fingers_from_one_palm() {
        let mut e = editor();
        e.start_spheres();
        let edit = e.spheres.as_mut().unwrap();
        edit.quad_skin = true;
        edit.resolution = 320;
        edit.blend = 0.0;
        edit.quad_subdivision = 1;
        edit.armature = oxy_mesh::armature::Armature::new(Vec3::NEG_Y * 1.8, 0.27, None);
        let palm = edit.armature.add_child(0, Vec3::ZERO, 0.31);
        for x in [-0.72, -0.36, 0.0, 0.36, 0.72] {
            let finger = edit.armature.add_child(palm, Vec3::new(x, 1.0, 0.0), 0.075);
            edit.armature.add_child(finger, Vec3::new(x * 1.2, 1.5, 0.07), 0.06);
        }
        let armature = edit.armature.clone();

        e.accept_spheres();
        wait_job(&mut e);
        assert!(e.spheres.is_none(), "{}", e.status);
        let output = e.scene.active();
        let id = output.id;
        let (quads, triangles) = output.mesh.quad_and_triangle_counts();
        assert!(quads > 0);
        assert_eq!(triangles, 0);
        assert!(oxy_topo::check_watertight(&output.mesh));
        assert!(e.scene.pieces.iter().any(|p| p.spheres.as_ref().is_some_and(|s| s.armature == armature)));
        e.undo();
        assert!(e.scene.get(id).is_none());
        e.redo();
        assert_eq!(e.scene.active().id, id);
    }

    #[test]
    fn rebuilding_an_unedited_quad_skin_updates_the_same_piece() {
        let mut e = editor();
        e.start_spheres();
        let edit = e.spheres.as_mut().unwrap();
        edit.quad_skin = true;
        edit.armature = oxy_mesh::armature::Armature::new(Vec3::ZERO, 0.3, None);
        edit.armature.add_child(0, Vec3::Y * 2.0, 0.2);
        e.accept_spheres();
        wait_job(&mut e);
        let id = e.scene.active().id;
        e.scene.get_mut(id).unwrap().visible = false;
        let positions = e.scene.active().mesh.positions.clone();
        let piece_count = e.scene.pieces.len();
        let source = e.scene.pieces.iter().position(Piece::is_spheres).unwrap();
        e.scene.set_active(source);
        e.edit_spheres();
        let edit = e.spheres.as_mut().unwrap();
        assert!(edit.quad_skin);
        assert_eq!(edit.quad_subdivision, 0);
        edit.quad_subdivision = 2;
        e.accept_spheres();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), piece_count);
        assert_eq!(e.scene.active().id, id);
        assert!(e.scene.active().visible);
        assert_ne!(e.scene.active().mesh.positions, positions);
        assert_eq!(e.scene.active().mesh.known_polygons().unwrap().0.len(), 256);
        e.undo();
        assert_eq!(e.scene.get(id).unwrap().mesh.positions, positions);
        assert!(!e.scene.get(id).unwrap().visible);
    }

    #[test]
    fn choosing_a_matcap_replaces_the_custom_lit_surface() {
        let mut e = editor();
        e.view.lighting.enabled = true;
        e.view.lighting.light_matcap = false;
        e.choose_matcap(MatcapPreset::Jade);
        assert!(e.view.lighting.light_matcap);
        assert_eq!(e.matcap, MatcapPreset::Jade);
    }

    #[test]
    fn invalid_quad_mesh_keeps_the_armature_open_and_preserves_the_scene() {
        let mut e = editor();
        e.start_spheres();
        let edit = e.spheres.as_mut().unwrap();
        edit.quad_skin = true;
        let armature = edit.armature.clone();
        let pieces = e.scene.pieces.len();
        e.accept_spheres();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), pieces);
        assert_eq!(e.spheres.as_ref().unwrap().armature, armature);
        assert!(e.status.contains("choose Voxel skin"));
        assert!(e.status.contains("Existing meshes were not changed"), "{}", e.status);
        assert!(e.spheres.as_ref().unwrap().build_error.as_deref().unwrap().contains("distinct joints"));
        assert!(
            e.spheres.as_ref().unwrap().build_error.as_deref().unwrap().contains("Existing meshes were not changed")
        );
    }

    #[test]
    fn new_oxyspheres_start_on_the_symmetry_plane_wherever_the_view_is() {
        // #449: with the view moved, the first sphere (and so the mirror
        // plane) followed the orbit point off centre.
        let mut e = editor();
        e.symmetry.x = true;
        e.camera.target = Vec3::new(0.7, 0.2, 0.1);
        e.start_spheres();
        let a = &e.spheres.as_ref().unwrap().armature;
        let x = e.symmetry_center().x;
        assert_eq!(a.mirror, Some(x));
        assert_eq!(a.spheres[0].center.x, x);
    }

    fn wait_job(e: &mut Editor) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while e.job.is_some() && Instant::now() < deadline {
            e.poll_job();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(e.job.is_none(), "job did not finish");
    }

    fn dyntopo_editor() -> Editor {
        let mut e = editor();
        e.replace_document(Scene::new(Piece::new("Ball", primitives::icosphere(2, 1.0))), None);
        e.dyntopo = true;
        e.dyntopo_detail = 0.8;
        e.brush_kind = BrushKind::Draw;
        e.symmetry = Symmetry::default();
        e
    }

    fn short_stroke(e: &mut Editor) {
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        for i in 1..=12 {
            e.pointer_moved(Vec2::new(400.0 + i as f32 * 4.0, 300.0));
        }
        e.pointer_up();
    }

    #[test]
    fn dynamic_detail_adds_triangles_under_the_brush_and_undoes_in_one_step() {
        let mut e = dyntopo_editor();
        let before_tris = e.scene.active().mesh.triangle_count();
        let before = e.scene.active().mesh.positions.clone();
        let revision = e.history.revision();
        short_stroke(&mut e);
        let after = e.scene.active().mesh.triangle_count();
        assert!(after > before_tris * 2, "detail added: {before_tris} -> {after}");
        assert!(e.history.revision() > revision);
        // Only near the stroke: the back of the ball keeps its coarse
        // triangles.
        let back = |m: &Mesh| m.positions.iter().filter(|p| p.z < -0.5).count();
        assert_eq!(back(&e.scene.active().mesh), before.iter().filter(|p| p.z < -0.5).count());
        // One undo restores the ball exactly.
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), before_tris);
        assert_eq!(e.scene.active().mesh.positions, before);
        e.redo();
        assert_eq!(e.scene.active().mesh.triangle_count(), after);
    }

    #[test]
    fn an_unlimited_triangle_limit_limits_nothing() {
        // The Subdivision limit's "Unlimited" is stored as 0. Insert
        // Primitive, Duplicate and dynamic detail took it as a limit of
        // zero triangles: inserting said "exceed maximum triangle limit 0".
        let mut e = editor();
        e.max_triangles = 0;
        e.symmetry = Symmetry::default();
        e.brush_kind = BrushKind::InsertPrimitive;
        let before = e.scene.active().mesh.triangle_count();
        center(&mut e);
        let at = e.pointer.unwrap();
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(at + Vec2::new(50.0, 50.0));
        e.pointer_up();
        assert!(e.scene.active().mesh.triangle_count() > before, "inserted: {}", e.status);
        assert!(!e.status.contains("limit"), "{}", e.status);
        let pieces = e.scene.pieces.len();
        e.duplicate_active(None);
        assert_eq!(e.scene.pieces.len(), pieces + 1, "duplicated: {}", e.status);

        let mut e = dyntopo_editor();
        e.max_triangles = 0;
        let before = e.scene.active().mesh.triangle_count();
        short_stroke(&mut e);
        assert!(e.scene.active().mesh.triangle_count() > before * 2, "detail added: {}", e.status);
    }

    #[test]
    fn dynamic_detail_follows_symmetry_and_skips_masking_and_levels() {
        // X symmetry: the mirrored side is refined too.
        let mut e = dyntopo_editor();
        e.symmetry = Symmetry { x: true, ..Default::default() };
        e.pointer = Some(Vec2::new(470.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        for i in 1..=8 {
            e.pointer_moved(Vec2::new(470.0, 300.0 + i as f32 * 4.0));
        }
        e.pointer_up();
        let m = &e.scene.active().mesh;
        let (right, left) = (
            m.positions.iter().filter(|p| p.x > 0.2 && p.z > 0.0).count(),
            m.positions.iter().filter(|p| p.x < -0.2 && p.z > 0.0).count(),
        );
        assert!(right > 60 && left > 60 && right.abs_diff(left) * 5 < right, "both sides: {right} / {left}");

        // The Mask brush never changes topology.
        let mut e = dyntopo_editor();
        e.brush_kind = BrushKind::Mask;
        let tris = e.scene.active().mesh.triangle_count();
        short_stroke(&mut e);
        assert_eq!(e.scene.active().mesh.triangle_count(), tris);

        // Nor do pieces with subdivision levels (it would discard them).
        let mut e = dyntopo_editor();
        e.add_level();
        wait_job(&mut e);
        let tris = e.scene.active().mesh.triangle_count();
        short_stroke(&mut e);
        assert_eq!(e.scene.active().mesh.triangle_count(), tris);
        assert!(e.scene.active().multires.is_some());

        // Keep this level only: the levels go (one undo step) and dynamic
        // detail works again, at a lower level too.
        let mut e = dyntopo_editor();
        e.add_level();
        wait_job(&mut e);
        e.add_level();
        wait_job(&mut e);
        e.step_level(-1);
        wait_job(&mut e);
        let at_level = e.scene.active().mesh.triangle_count();
        e.keep_level_only();
        wait_job(&mut e);
        assert!(e.scene.active().multires.is_none());
        assert_eq!(e.scene.active().mesh.triangle_count(), at_level, "the level that was shown is kept");
        assert_eq!(e.history.undo_labels().last(), Some("Keep this level only"));
        short_stroke(&mut e);
        assert!(e.scene.active().mesh.triangle_count() > at_level, "dynamic detail works again");
        e.undo();
        e.undo();
        assert_eq!(e.multires_level(), Some((1, 3)), "undo brings the levels back");
    }

    #[test]
    fn orbit_turns_around_the_surface_under_the_cursor() {
        let mut e = editor();
        assert_eq!(e.orbit_around, crate::settings::OrbitAround::Cursor, "the default");
        e.symmetry = Symmetry::default();
        let size = e.canvas_size();
        // Middle-drag starting over the model, off its centre.
        let press = Vec2::new(450.0, 270.0);
        let (o, d) = e.camera.ray(e.canvas_local(press), size);
        let under = e.pick_piece(o, d).map(|(_, h)| o + d * h.t).expect("the model is under the press");
        e.pointer = Some(press);
        e.pointer_down(PointerButton::Middle);
        assert!(matches!(e.drag, Drag::Orbit));
        let before = e.camera.project(under, size).unwrap();
        for i in 1..=10 {
            e.pointer_moved(press + Vec2::new(i as f32 * 8.0, i as f32 * 3.0));
        }
        e.pointer_up();
        assert!(e.orbit_pivot.unwrap().distance(under) < 1e-4, "the pivot is the point under the press");
        let after = e.camera.project(under, size).unwrap();
        assert!(before.distance(after) < 0.5, "that point stays put on screen: {before} -> {after}");

        // From empty space just beside the model: the nearest point of it.
        e.replace_document(Scene::new(Piece::new("Ball", primitives::icosphere(3, 1.0))), None);
        e.frame();
        let b = e.scene.active().mesh.bounds();
        let edge =
            e.camera.project(Vec3::new(b.max.x, (b.min.y + b.max.y) * 0.5, (b.min.z + b.max.z) * 0.5), size).unwrap();
        // (A sphere in perspective looks a little wider than its x extent.)
        let beside = Vec2::new(e.canvas[0], e.canvas[1]) + edge + Vec2::new(60.0, 0.0);
        let (o, d) = e.camera.ray(e.canvas_local(beside), size);
        assert!(e.pick_piece(o, d).is_none(), "empty space");
        let p = e.orbit_point_under(beside).expect("a point near the pointer");
        assert!(p.x > (b.min.x + b.max.x) * 0.5, "on the side the pointer is on: {p}");
        // Far from everything: nothing, so the pivot stays as it was.
        assert!(e.orbit_point_under(Vec2::new(e.canvas[0] + 2.0, e.canvas[1] + 2.0)).is_none());
    }

    #[test]
    fn orbit_turns_around_where_the_last_stroke_ended() {
        let mut e = editor();
        e.orbit_around = crate::settings::OrbitAround::LastStroke;
        e.brush_kind = BrushKind::Draw;
        e.symmetry = Symmetry::default();
        let target = e.camera.target;
        // Before any stroke: around the view's centre, as always.
        e.orbit_by(Vec2::new(30.0, 0.0));
        assert_eq!(e.camera.target, target);
        e.orbit_by(Vec2::new(-30.0, 0.0));
        // A stroke off to the side of the model.
        e.pointer = Some(Vec2::new(440.0, 280.0));
        e.pointer_down(PointerButton::Primary);
        for i in 1..=10 {
            e.pointer_moved(Vec2::new(440.0 + i as f32 * 3.0, 280.0));
        }
        e.pointer_up();
        let pivot = e.orbit_pivot.expect("the stroke's end is the pivot");
        let size = e.canvas_size();
        let before = e.camera.project(pivot, size).unwrap();
        e.orbit_by(Vec2::new(80.0, 40.0));
        let after = e.camera.project(pivot, size).unwrap();
        assert!(before.distance(after) < 0.5, "the stroke stays put on screen: {before} -> {after}");
        assert_ne!(e.camera.target, target, "the view turned around the stroke, not the centre");
        // Around the centre, orbiting doesn't move the target.
        e.orbit_around = crate::settings::OrbitAround::Centre;
        let t = e.camera.target;
        e.orbit_by(Vec2::new(50.0, 0.0));
        assert_eq!(e.camera.target, t);
        // Framing forgets the pivot.
        e.orbit_around = crate::settings::OrbitAround::LastStroke;
        e.frame_active();
        assert!(e.orbit_pivot.is_none());
    }

    #[test]
    fn layer_brush_state_survives_a_rebuild() {
        // Layer keeps per-vertex state for the whole stroke; after the mesh is
        // rebuilt mid-stroke it must still point at the right vertices, or
        // the plateau would come out uneven or panic on stale indices.
        let mut e = dyntopo_editor();
        e.brush_kind = BrushKind::Layer;
        short_stroke(&mut e);
        let m = &e.scene.active().mesh;
        assert!(m.positions.iter().all(|p| p.is_finite()));
        assert!(m.positions.iter().any(|p| p.length() > 1.01), "the layer was raised");
    }

    #[test]
    fn split_hidden_moves_hidden_faces_to_a_new_piece() {
        let mut e = editor();
        let tris = e.scene.active().mesh.triangle_count();
        e.split_hidden();
        assert_eq!(e.scene.pieces.len(), 1, "nothing hidden: nothing to split");
        // Hide the top half.
        let hidden: Vec<bool> = {
            let m = &e.scene.active().mesh;
            m.triangles.iter().map(|t| t.iter().all(|&v| m.positions[v as usize].y > 0.0)).collect()
        };
        let n_hidden = hidden.iter().filter(|&&h| h).count();
        e.scene.active_mut().mesh.set_hidden(hidden);
        e.split_hidden();
        assert_eq!(e.scene.pieces.len(), 2);
        let (kept, split) = (&e.scene.pieces[0], &e.scene.pieces[1]);
        assert_eq!(kept.name, "Sphere");
        assert_eq!(split.name, "Sphere hidden");
        assert_eq!(e.scene.active_index(), 0, "the visible part stays active");
        assert_eq!(split.mesh.triangle_count(), n_hidden);
        assert_eq!(kept.mesh.triangle_count(), tris - n_hidden);
        assert!(split.mesh.hidden().iter().all(|&h| !h), "the new piece is shown");
        assert!(kept.mesh.hidden().iter().all(|&h| !h));
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.active().mesh.triangle_count(), tris);
    }

    #[test]
    fn split_masked_moves_the_masked_part_to_a_new_piece() {
        let mut e = editor();
        let tris = e.scene.active().mesh.triangle_count();
        e.split_masked();
        assert_eq!(e.scene.pieces.len(), 1, "nothing masked: nothing to split");
        assert!(e.status.contains("mask the part"), "{}", e.status);
        // Mask the top half.
        let mask: Vec<f32> =
            e.scene.active().mesh.positions.iter().map(|p| if p.y > 0.0 { 1.0 } else { 0.0 }).collect();
        e.scene.active_mut().mesh.mask = mask;
        let n_masked = e.scene.active().mesh.masked_faces().iter().filter(|&&m| m).count();
        assert!(n_masked > 0 && n_masked < tris);
        e.split_masked();
        assert_eq!(e.scene.pieces.len(), 2);
        let (kept, split) = (&e.scene.pieces[0], &e.scene.pieces[1]);
        assert_eq!((kept.name.as_str(), split.name.as_str()), ("Sphere", "Sphere masked"));
        assert_eq!(e.scene.active_index(), 0, "the unmasked part stays active");
        assert_eq!(split.mesh.triangle_count(), n_masked);
        assert_eq!(kept.mesh.triangle_count(), tris - n_masked);
        assert!(split.mesh.positions.iter().all(|p| p.y > -0.2), "the masked (top) part was split off");
        assert!(kept.mesh.mask.iter().chain(&split.mesh.mask).all(|&m| m == 0.0), "both come out unmasked");
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.active().mesh.triangle_count(), tris);
        assert!(e.scene.active().mesh.mask.iter().any(|&m| m > 0.0), "undo brings the mask back");
        // Everything masked: nothing to split.
        e.scene.active_mut().mesh.mask.iter_mut().for_each(|m| *m = 1.0);
        e.split_masked();
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(e.status.contains("whole piece is masked"), "{}", e.status);
    }

    #[test]
    fn merge_down_joins_the_active_piece_with_the_one_below() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        assert_eq!(e.scene.pieces.len(), 3);
        // Hidden pieces still merge down: it's about the list, not the view.
        e.scene.pieces[1].visible = false;
        e.scene.set_active(0);
        let (t0, t1) = (e.scene.pieces[0].mesh.triangle_count(), e.scene.pieces[1].mesh.triangle_count());
        let third = e.scene.pieces[2].id;
        e.merge_down();
        assert!(e.job.is_none(), "no background remesh");
        assert_eq!(e.scene.pieces.len(), 2, "{}", e.status);
        assert_eq!(e.scene.active_index(), 0, "the merged piece keeps the active one's place");
        assert_eq!(e.scene.active().mesh.triangle_count(), t0 + t1);
        assert_eq!(e.scene.pieces[1].id, third, "the third piece is left alone");
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3, "one undo step");
        // The last piece has nothing below it.
        e.scene.set_active(2);
        e.merge_down();
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.status.contains("no piece below"), "{}", e.status);
    }

    #[test]
    fn the_gizmo_moves_picked_pieces_together_in_one_undo_step() {
        let mut e = with_living();
        e.duplicate_active(None);
        e.scene.set_active(0);
        // Move the copy aside, so the two have a middle between them.
        let shift = Vec3::new(0.0, 1.5, 0.0);
        e.scene.pieces[1].mesh.positions.iter_mut().for_each(|p| *p += shift);
        let all: Vec<u32> = (0..e.scene.pieces[1].mesh.vertex_count() as u32).collect();
        e.scene.pieces[1].mesh.update_after_move(&all);
        let one = e.gizmo_base_pivot().unwrap();
        e.toggle_piece_pick(1);
        assert_eq!(e.gizmo_pieces(), vec![0, 1]);
        e.toggle_gizmo(GizmoMode::Move);
        let both = e.gizmo_base_pivot().unwrap();
        assert!(both.y > one.y + 0.5, "the pivot is between the pieces: {one} → {both}");
        let before: Vec<Vec<Vec3>> = e.scene.pieces.iter().map(|p| p.mesh.positions.clone()).collect();
        let layout = e.gizmo_layout().unwrap();
        let end = layout.axes[0].expect("X axis handle");
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::MultiGizmo(_)));
        e.pointer_moved(end + Vec2::new(40.0, 0.0));
        e.pointer_up();
        for (k, p) in e.scene.pieces.iter().enumerate() {
            let records = e.living.listed(p.id);
            assert_eq!(records.len(), 1, "piece {k} has its own transform stroke");
            assert_eq!(records[0].label(), "Transform");
            let d = p.mesh.positions[0] - before[k][0];
            assert!(d.x > 0.01 && d.y.abs() < 1e-4 && d.z.abs() < 1e-4, "piece {k} moved along X: {d}");
        }
        // One undo puts both back.
        e.undo();
        for (k, p) in e.scene.pieces.iter().enumerate() {
            assert_eq!(p.mesh.positions, before[k], "piece {k}");
            assert!(e.living.listed(p.id).is_empty());
        }
        // Escape mid-drag puts them back too, with nothing to undo.
        e.redo();
        let moved: Vec<Vec<Vec3>> = e.scene.pieces.iter().map(|p| p.mesh.positions.clone()).collect();
        let layout = e.gizmo_layout().unwrap();
        let end = layout.axes[0].unwrap();
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(end + Vec2::new(30.0, 0.0));
        e.cancel_drag();
        for (k, p) in e.scene.pieces.iter().enumerate() {
            assert_eq!(p.mesh.positions, moved[k], "piece {k}");
        }
        // A plain click on a piece in the list drops the pick (the UI does
        // this); with one piece the ordinary gizmo is back.
        e.piece_pick.clear();
        assert_eq!(e.gizmo_pieces(), vec![0]);
    }

    #[test]
    fn join_combines_visible_pieces_without_remeshing() {
        let mut e = editor();
        e.duplicate_active(Some(Axis::X));
        e.duplicate_active(None);
        assert_eq!(e.scene.pieces.len(), 3);
        // Hide the last one: it stays out of the join.
        e.scene.pieces[2].visible = false;
        let hidden_id = e.scene.pieces[2].id;
        e.scene.set_active(0);
        let (t0, t1) = (e.scene.pieces[0].mesh.triangle_count(), e.scene.pieces[1].mesh.triangle_count());
        let v = e.scene.pieces[0].mesh.vertex_count() + e.scene.pieces[1].mesh.vertex_count();
        e.scene.pieces[1].mesh.mask.iter_mut().for_each(|m| *m = 1.0);
        e.join_visible();
        assert!(e.job.is_none(), "no background remesh");
        assert_eq!(e.scene.pieces.len(), 2, "{}", e.status);
        let joined = e.scene.active();
        assert_eq!(joined.name, "Sphere");
        assert_eq!(joined.mesh.triangle_count(), t0 + t1, "every triangle kept");
        assert_eq!(joined.mesh.vertex_count(), v, "nothing welded");
        assert!(joined.mesh.mask.contains(&1.0), "mask kept");
        let groups: std::collections::HashSet<u32> = joined.mesh.groups().iter().copied().collect();
        assert!(groups.len() >= 2, "each piece keeps a face group of its own");
        assert!(e.scene.pieces.iter().any(|p| p.id == hidden_id), "the hidden piece is left alone");
        // One undo step brings both pieces back, active first.
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert_eq!(e.scene.pieces[0].mesh.triangle_count(), t0);
        assert_eq!(e.scene.pieces[1].mesh.triangle_count(), t1);
        e.redo();
        assert_eq!(e.scene.pieces.len(), 2);
        // A single visible piece has nothing to join.
        e.scene.pieces.iter_mut().for_each(|p| p.visible = false);
        e.scene.active_mut().visible = true;
        e.join_visible();
        assert_eq!(e.scene.pieces.len(), 2);
        assert!(e.status.contains("at least one more"), "{}", e.status);
    }

    #[test]
    fn reorder_piece_moves_item_in_list_and_undo_redo_round_trips() {
        let mut e = editor();
        e.duplicate_active(None);
        e.scene.pieces[1].name = "Piece 1".into();
        e.duplicate_active(None);
        e.scene.pieces[2].name = "Piece 2".into();
        e.scene.pieces[0].name = "Piece 0".into();
        e.scene.set_active(1); // "Piece 1" is active

        // Reorder Piece 2 (index 2) to index 0: ["Piece 2", "Piece 0", "Piece 1"]
        e.reorder_piece(2, 0);
        assert_eq!(e.scene.pieces[0].name, "Piece 2");
        assert_eq!(e.scene.pieces[1].name, "Piece 0");
        assert_eq!(e.scene.pieces[2].name, "Piece 1");
        assert_eq!(e.scene.active_index(), 2, "active piece follows its move");

        // Undo restores ["Piece 0", "Piece 1", "Piece 2"] and active index 1
        e.undo();
        assert_eq!(e.scene.pieces[0].name, "Piece 0");
        assert_eq!(e.scene.pieces[1].name, "Piece 1");
        assert_eq!(e.scene.pieces[2].name, "Piece 2");
        assert_eq!(e.scene.active_index(), 1);

        // Redo restores ["Piece 2", "Piece 0", "Piece 1"] and active index 2
        e.redo();
        assert_eq!(e.scene.pieces[0].name, "Piece 2");
        assert_eq!(e.scene.pieces[1].name, "Piece 0");
        assert_eq!(e.scene.pieces[2].name, "Piece 1");
        assert_eq!(e.scene.active_index(), 2);
    }

    #[test]
    fn join_picked_combines_only_picked_pieces_without_affecting_others() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        assert_eq!(e.scene.pieces.len(), 3);
        e.scene.pieces[0].name = "Piece 0".into();
        e.scene.pieces[1].name = "Piece 1".into();
        e.scene.pieces[2].name = "Piece 2".into();

        e.scene.set_active(0);
        // Pick only Piece 2 (not Piece 1)
        e.toggle_piece_pick(2);
        assert_eq!(e.gizmo_pieces(), vec![0, 2]);

        let (t0, t2) = (e.scene.pieces[0].mesh.triangle_count(), e.scene.pieces[2].mesh.triangle_count());
        let middle_id = e.scene.pieces[1].id;

        e.join_picked();
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.active().mesh.triangle_count(), t0 + t2);
        assert_eq!(e.scene.pieces[1].id, middle_id, "unpicked piece was untouched");
        assert!(e.piece_pick.is_empty(), "pick is cleared after join");

        // Undo restores all 3 pieces
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert_eq!(e.scene.pieces[0].name, "Piece 0");
        assert_eq!(e.scene.pieces[1].name, "Piece 1");
        assert_eq!(e.scene.pieces[2].name, "Piece 2");
    }

    #[test]
    fn show_only_follows_the_active_piece_and_restores_hidden_pieces() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        e.scene.pieces[2].visible = false;
        e.scene.set_active(0);
        e.solo_active();
        assert_eq!(e.scene.pieces.iter().map(|p| p.visible).collect::<Vec<_>>(), [true, false, false]);
        e.scene.set_active(2);
        assert_eq!(e.scene.pieces.iter().map(|p| p.visible).collect::<Vec<_>>(), [false, false, true]);
        e.solo_active();
        assert_eq!(e.scene.pieces.iter().map(|p| p.visible).collect::<Vec<_>>(), [true, true, false]);
    }

    #[test]
    fn isolate_piece_toggles_between_isolated_and_all_visible() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.scene.pieces.iter().all(|p| p.visible));

        // Isolate piece 1: only piece 1 visible
        e.isolate_piece(1);
        assert!(!e.scene.pieces[0].visible);
        assert!(e.scene.pieces[1].visible);
        assert!(!e.scene.pieces[2].visible);

        // Isolate piece 1 again: all pieces visible
        e.isolate_piece(1);
        assert!(e.scene.pieces.iter().all(|p| p.visible));

        // Isolate piece 2 when piece 0 was hidden: only piece 2 visible
        e.scene.pieces[0].visible = false;
        e.isolate_piece(2);
        assert!(!e.scene.pieces[0].visible);
        assert!(!e.scene.pieces[1].visible);
        assert!(e.scene.pieces[2].visible);

        // Isolate piece 2 again: all pieces visible
        e.isolate_piece(2);
        assert!(e.scene.pieces.iter().all(|p| p.visible));
    }

    #[test]
    fn parenting_and_unparenting_with_undo_redo() {
        let mut e = editor();
        e.duplicate_active(None);
        let parent_id = e.scene.pieces[0].id;
        let child_id = e.scene.pieces[1].id;

        // Parent child to parent
        assert!(e.set_piece_parent(child_id, Some(parent_id)));
        assert_eq!(e.scene.parent_of(child_id), Some(parent_id));
        assert_eq!(e.scene.children_of(parent_id), vec![child_id]);

        // Undo parenting
        e.undo();
        assert_eq!(e.scene.parent_of(child_id), None);
        assert!(e.scene.children_of(parent_id).is_empty());

        // Redo parenting
        e.redo();
        assert_eq!(e.scene.parent_of(child_id), Some(parent_id));
        assert_eq!(e.scene.children_of(parent_id), vec![child_id]);

        // Unparent active piece
        e.scene.set_active(1);
        e.unparent_active();
        assert_eq!(e.scene.parent_of(child_id), None);

        // Undo unparent
        e.undo();
        assert_eq!(e.scene.parent_of(child_id), Some(parent_id));
    }

    #[test]
    fn parent_cycle_prevention_in_editor() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        let a = e.scene.pieces[0].id;
        let b = e.scene.pieces[1].id;
        let c = e.scene.pieces[2].id;

        assert!(e.set_piece_parent(b, Some(a)));
        assert!(e.set_piece_parent(c, Some(b)));

        // Cannot parent to self
        assert!(!e.set_piece_parent(a, Some(a)));
        // Cannot parent to child or grandchild (cycle)
        assert!(!e.set_piece_parent(a, Some(b)));
        assert!(!e.set_piece_parent(a, Some(c)));
        assert_eq!(e.scene.parent_of(a), None);
    }

    #[test]
    fn parent_transform_propagates_to_descendants_and_child_leaves_parent_intact() {
        let mut e = editor();
        e.duplicate_active(None);
        e.scene.set_active(0);
        let parent_id = e.scene.pieces[0].id;
        let child_id = e.scene.pieces[1].id;
        assert!(e.set_piece_parent(child_id, Some(parent_id)));

        // With parent active, gizmo_pieces includes parent and its child
        assert_eq!(e.gizmo_pieces(), vec![0, 1]);
        e.toggle_gizmo(GizmoMode::Move);

        // Gizmo pivot stays at parent's pivot (piece_pick is empty)
        let parent_pivot = e.gizmo_base_pivot().unwrap();
        assert!(parent_pivot.distance(e.scene.pieces[0].mesh.bounds().center()) < 1e-4);

        let before: Vec<Vec<Vec3>> = e.scene.pieces.iter().map(|p| p.mesh.positions.clone()).collect();
        let layout = e.gizmo_layout().unwrap();
        let end = layout.axes[0].expect("X axis handle");
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::MultiGizmo(_)));
        e.pointer_moved(end + Vec2::new(40.0, 0.0));
        e.pointer_up();

        // Both parent and child moved along X
        for (k, p) in e.scene.pieces.iter().enumerate() {
            let d = p.mesh.positions[0] - before[k][0];
            assert!(d.x > 0.01 && d.y.abs() < 1e-4 && d.z.abs() < 1e-4, "piece {k} moved along X: {d}");
        }

        // Single undo step restores both
        e.undo();
        for (k, p) in e.scene.pieces.iter().enumerate() {
            assert_eq!(p.mesh.positions, before[k], "piece {k} restored");
        }

        // Now activate the child piece
        e.scene.set_active(1);
        assert_eq!(e.gizmo_pieces(), vec![1]); // Child has no descendants, parent is not moved

        let child_layout = e.gizmo_layout().unwrap();
        let child_end = child_layout.axes[0].expect("X axis handle");
        e.pointer = Some(child_end);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(child_end + Vec2::new(40.0, 0.0));
        e.pointer_up();

        // Child moved, but parent stayed put!
        let parent_delta = e.scene.pieces[0].mesh.positions[0] - before[0][0];
        let child_delta = e.scene.pieces[1].mesh.positions[0] - before[1][0];
        assert!(parent_delta.length() < 1e-4, "parent did not move when transforming child: {parent_delta}");
        assert!(child_delta.x > 0.01, "child moved when transforming child");
    }

    #[test]
    fn delete_parent_unparents_children_and_undo_restores() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        let p0 = e.scene.pieces[0].id;
        let p1 = e.scene.pieces[1].id;
        let p2 = e.scene.pieces[2].id;

        assert!(e.set_piece_parent(p1, Some(p0)));
        assert!(e.set_piece_parent(p2, Some(p0)));

        // Delete active piece (p0)
        e.scene.set_active(0);
        e.delete_active();
        assert_eq!(e.scene.pieces.len(), 2);
        // Children become unparented
        assert_eq!(e.scene.pieces[0].parent, None);
        assert_eq!(e.scene.pieces[1].parent, None);

        // Undo restores parent and re-parents children
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert_eq!(e.scene.parent_of(p1), Some(p0));
        assert_eq!(e.scene.parent_of(p2), Some(p0));
    }

    #[test]
    fn place_piece_as_child_moves_child_to_another_parent_and_undoes() {
        let mut e = editor();
        e.duplicate_active(None); // piece 1
        e.duplicate_active(None); // piece 2
        let p0 = e.scene.pieces[0].id; // Parent A
        let p1 = e.scene.pieces[1].id; // Child
        let p2 = e.scene.pieces[2].id; // Parent B

        assert!(e.set_piece_parent(p1, Some(p0)));
        assert_eq!(e.scene.parent_of(p1), Some(p0));

        // Move child p1 to parent B (p2)
        e.place_piece_as_child(p1, p2);
        assert_eq!(e.scene.parent_of(p1), Some(p2));

        // Undo restores parent p0
        e.undo();
        assert_eq!(e.scene.parent_of(p1), Some(p0));

        // Redo moves it back to parent p2
        e.redo();
        assert_eq!(e.scene.parent_of(p1), Some(p2));
    }

    #[test]
    fn place_pieces_as_children_parents_multiple_pieces_and_undoes() {
        let mut e = editor();
        e.duplicate_active(None); // piece 1
        e.duplicate_active(None); // piece 2
        e.duplicate_active(None); // piece 3
        let root = e.scene.pieces[0].id;
        let c1 = e.scene.pieces[1].id;
        let c2 = e.scene.pieces[2].id;
        let c3 = e.scene.pieces[3].id;

        // Parent c1, c2, c3 under root
        e.place_pieces_as_children(&[c1, c2, c3], root);
        assert_eq!(e.scene.parent_of(c1), Some(root));
        assert_eq!(e.scene.parent_of(c2), Some(root));
        assert_eq!(e.scene.parent_of(c3), Some(root));

        // Reordering places them under root in sequence
        let idx_root = e.scene.index_of(root).unwrap();
        let idx_c1 = e.scene.index_of(c1).unwrap();
        let idx_c2 = e.scene.index_of(c2).unwrap();
        let idx_c3 = e.scene.index_of(c3).unwrap();
        assert_eq!(idx_c1, idx_root + 1);
        assert_eq!(idx_c2, idx_root + 2);
        assert_eq!(idx_c3, idx_root + 3);

        // Undo restores all to unparented in one compound step
        e.undo();
        assert_eq!(e.scene.parent_of(c1), None);
        assert_eq!(e.scene.parent_of(c2), None);
        assert_eq!(e.scene.parent_of(c3), None);

        // Redo re-parents all three
        e.redo();
        assert_eq!(e.scene.parent_of(c1), Some(root));
        assert_eq!(e.scene.parent_of(c2), Some(root));
        assert_eq!(e.scene.parent_of(c3), Some(root));
    }

    #[test]
    fn unparent_pieces_unparents_multiple_selected_and_undoes() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        let root = e.scene.pieces[0].id;
        let c1 = e.scene.pieces[1].id;
        let c2 = e.scene.pieces[2].id;

        e.place_pieces_as_children(&[c1, c2], root);
        assert_eq!(e.scene.parent_of(c1), Some(root));
        assert_eq!(e.scene.parent_of(c2), Some(root));

        // Unparent multiple
        e.unparent_pieces(&[c1, c2]);
        assert_eq!(e.scene.parent_of(c1), None);
        assert_eq!(e.scene.parent_of(c2), None);

        // Undo restores parents
        e.undo();
        assert_eq!(e.scene.parent_of(c1), Some(root));
        assert_eq!(e.scene.parent_of(c2), Some(root));
    }

    #[test]
    fn select_piece_range_shift_click_selects_all_in_between() {
        let mut e = editor();
        e.duplicate_active(None); // 1
        e.duplicate_active(None); // 2
        e.duplicate_active(None); // 3
        e.duplicate_active(None); // 4
        assert_eq!(e.scene.pieces.len(), 5);

        let visible: Vec<usize> = (0..5).collect();

        // Start with piece 0 active, click piece 0 as anchor
        e.scene.set_active(0);
        e.piece_pick.clear();
        e.piece_select_anchor = Some(e.scene.pieces[0].id);

        // Shift-click piece 3: should select pieces 1, 2, 3 into pick
        e.select_piece_range(3, &visible, false);
        assert_eq!(e.scene.active_index(), 0);
        assert_eq!(e.piece_pick.len(), 3);
        assert!(e.piece_picked(1));
        assert!(e.piece_picked(2));
        assert!(e.piece_picked(3));
        assert!(!e.piece_picked(4));

        // Shift-click piece 1: anchor is still piece 0, range contracts to 0..=1
        e.select_piece_range(1, &visible, false);
        assert_eq!(e.scene.active_index(), 0);
        assert_eq!(e.piece_pick.len(), 1);
        assert!(e.piece_picked(1));
        assert!(!e.piece_picked(2));

        // Now select piece 4 as new anchor (normal click)
        e.scene.set_active(4);
        e.piece_pick.clear();
        e.piece_select_anchor = Some(e.scene.pieces[4].id);

        // Shift-click piece 1 (upwards range 1..=4)
        e.select_piece_range(1, &visible, false);
        assert_eq!(e.scene.active_index(), 4);
        assert_eq!(e.piece_pick.len(), 3);
        assert!(e.piece_picked(1));
        assert!(e.piece_picked(2));
        assert!(e.piece_picked(3));
        assert!(!e.piece_picked(0));
    }

    #[test]
    fn place_piece_relative_unparents_child_when_dropped_next_to_root() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        let p0 = e.scene.pieces[0].id;
        let p1 = e.scene.pieces[1].id;
        let p2 = e.scene.pieces[2].id;

        assert!(e.set_piece_parent(p1, Some(p0)));
        assert_eq!(e.scene.parent_of(p1), Some(p0));

        // Move child p1 relative to root p2 with new_parent = None (unparent)
        e.place_piece_relative(p1, None, p2, true);
        assert_eq!(e.scene.parent_of(p1), None);
        // p1 should be after p2
        let idx1 = e.scene.index_of(p1).unwrap();
        let idx2 = e.scene.index_of(p2).unwrap();
        assert!(idx1 > idx2);

        // Undo restores parent p0
        e.undo();
        assert_eq!(e.scene.parent_of(p1), Some(p0));

        // Redo unparents again
        e.redo();
        assert_eq!(e.scene.parent_of(p1), None);
    }

    #[test]
    fn place_piece_relative_moves_child_between_parents() {
        let mut e = editor();
        e.duplicate_active(None);
        e.duplicate_active(None);
        e.duplicate_active(None);
        let parent_a = e.scene.pieces[0].id;
        let child_a = e.scene.pieces[1].id;
        let parent_b = e.scene.pieces[2].id;
        let child_b = e.scene.pieces[3].id;

        assert!(e.set_piece_parent(child_a, Some(parent_a)));
        assert!(e.set_piece_parent(child_b, Some(parent_b)));

        // Move child_a relative to child_b under parent_b
        e.place_piece_relative(child_a, Some(parent_b), child_b, true);
        assert_eq!(e.scene.parent_of(child_a), Some(parent_b));

        // Undo restores child_a to parent_a
        e.undo();
        assert_eq!(e.scene.parent_of(child_a), Some(parent_a));

        // Redo moves child_a to parent_b
        e.redo();
        assert_eq!(e.scene.parent_of(child_a), Some(parent_b));
    }

    #[test]
    fn add_primitive_preview_forces_wireframe_edges() {
        // #568: divisions must be visible on the Add preview without turning
        // on the global wireframe.
        let mut e = editor();
        assert!(!e.preview_forces_wireframe());
        e.open_primitive("plane");
        assert!(e.preview_forces_wireframe());
        e.cancel_primitive();
        assert!(!e.preview_forces_wireframe());
    }

    #[test]
    fn parametric_primitives_are_low_poly_unless_remeshed() {
        let mut e = editor();
        // The Add menu opens a window with a low-poly preview; nothing is added yet.
        e.open_primitive("cylinder");
        let p = e.primitive_edit.as_ref().unwrap();
        assert_eq!(p.preview.vertex_count(), 24 * 2 + 2, "24 segments, 1 row, capped");
        assert_eq!(e.scene.pieces.len(), 1);
        // Changing a parameter rebuilds the preview.
        let edit = e.primitive_edit.as_mut().unwrap();
        edit.params.segments = 8;
        edit.params.rows = 3;
        e.update_primitive();
        assert_eq!(e.primitive_edit.as_ref().unwrap().preview.vertex_count(), 8 * 4 + 2);
        e.accept_primitive();
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.active().name, "Cylinder");
        assert_eq!(e.scene.active().mesh.vertex_count(), 8 * 4 + 2, "kept exactly as set");
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);

        // A low-poly cube is 8 vertices; with remesh it is many, on a worker thread.
        e.open_primitive("cube");
        e.accept_primitive();
        assert_eq!(e.scene.active().mesh.vertex_count(), 8);
        e.open_primitive("cube");
        e.primitive_edit.as_mut().unwrap().params.remesh = true;
        e.primitive_edit.as_mut().unwrap().params.resolution = 32;
        e.accept_primitive();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.scene.active().mesh.vertex_count() > 500, "remeshed for sculpting");
        // Cancel adds nothing.
        e.open_primitive("torus");
        e.cancel_primitive();
        assert!(e.primitive_edit.is_none());
        assert_eq!(e.scene.pieces.len(), 3);
    }

    #[test]
    fn add_sphere_offers_quads_rings_and_triangles() {
        use crate::primitive_ui::SphereKind;
        let mut e = editor();
        e.open_primitive("sphere");
        // Quads by default: 6 sides of 4 × 4, read back as all quads.
        let p = e.primitive_edit.as_ref().unwrap();
        assert_eq!(p.params.sphere, SphereKind::Quads);
        assert_eq!(p.preview.quad_and_triangle_counts(), (96, 0));
        let edit = e.primitive_edit.as_mut().unwrap();
        edit.params.sphere = SphereKind::Rings;
        (edit.params.segments, edit.params.rows) = (16, 8);
        e.update_primitive();
        // Quads between the rings, a fan of triangles at each pole.
        assert_eq!(e.primitive_edit.as_ref().unwrap().preview.quad_and_triangle_counts(), (16 * 6, 32));
        let edit = e.primitive_edit.as_mut().unwrap();
        (edit.params.sphere, edit.params.segments) = (SphereKind::Triangles, 2);
        e.update_primitive();
        assert_eq!(e.primitive_edit.as_ref().unwrap().preview.triangle_count(), 320);
        e.primitive_edit.as_mut().unwrap().params.sphere = SphereKind::Quads;
        e.update_primitive();
        e.accept_primitive();
        assert_eq!(e.scene.active().name, "Sphere 2");
        assert_eq!(e.scene.active().mesh.quad_and_triangle_counts(), (6 * 2 * 2, 0));
    }

    #[test]
    fn disc_window_adds_a_piece_with_its_polygons() {
        let mut e = editor();
        e.open_primitive("disc");
        {
            let p = &mut e.primitive_edit.as_mut().unwrap().params;
            p.second = 0.3; // a ring
            p.rows = 2;
            p.segments = 12;
            p.slice = true;
            p.slice_from = 0.0;
            p.slice_to = 270.0;
        }
        e.update_primitive();
        e.accept_primitive();
        let piece = e.scene.active();
        assert_eq!(piece.name, "Disc");
        let cage = piece.current_cage().expect("the disc keeps its polygons");
        assert_eq!(cage.faces.len(), 24);
        assert!(cage.faces.iter().all(|f| f.len() == 4));
        assert_eq!(piece.mesh.quad_and_triangle_counts(), (24, 0));
        // A quad level reads them: four quads each.
        e.add_level();
        wait_job(&mut e);
        assert_eq!(e.scene.active().mesh.quad_and_triangle_counts(), (96, 0));
        e.undo();
        // Undo takes the level back; another undo removes the disc.
        e.undo();
        assert!(e.scene.pieces.iter().all(|p| p.name != "Disc"));
    }

    #[test]
    fn add_cylinder_cone_and_torus_pieces() {
        let mut e = editor();
        e.add_primitive("torus");
        assert_eq!(e.scene.active().name, "Torus");
        // Cylinder and cone come from a background job, then are active.
        for (which, name) in [("cylinder", "Cylinder"), ("cone", "Cone")] {
            let before = e.scene.pieces.len();
            e.add_primitive(which);
            wait_job(&mut e);
            assert_eq!(e.scene.pieces.len(), before + 1);
            let m = &e.scene.active().mesh;
            assert_eq!(e.scene.active().name, name);
            // Even triangles: no long slivers.
            let worst = m
                .triangles
                .iter()
                .map(|t| {
                    let [a, b, c] = t.map(|v| m.positions[v as usize]);
                    let (l1, l2, l3) = (a.distance(b), b.distance(c), c.distance(a));
                    l1.max(l2).max(l3) / l1.min(l2).min(l3).max(1e-9)
                })
                .fold(0.0f32, f32::max);
            assert!(worst < 8.0, "{name}: longest/shortest edge {worst}");
        }
        // One undo step each.
        e.undo();
        assert_eq!(e.scene.active().name, "Cylinder");
    }

    #[test]
    fn an_area_light_has_an_aim_handle_and_its_shadow_map() {
        use oxy_render::lighting::LightKind;
        let mut e = editor();
        e.view.lighting.enabled = true;
        e.show_lights = true;
        let light = &mut e.view.lighting.lights[3];
        light.on = true;
        light.kind = LightKind::Area;
        light.shadows = true;
        light.follow_camera = false;
        light.position = [0.4, 0.8, 0.8];
        let handles = e.light_handles();
        assert!(handles.iter().any(|(h, _)| *h == LightHandle::Light(3)));
        assert!(handles.iter().any(|(h, _)| *h == LightHandle::Aim(3)), "it faces its aim point, like a spot");
        let (scene, cam) = e.light_frames();
        let views = oxy_render::lighting::shadow_views(&e.view.lighting, &scene, &cam);
        assert!(views.iter().any(|v| v.light == 3), "an area light casts shadows");
    }

    #[test]
    fn light_markers_drag_lights_without_sculpting() {
        use oxy_render::lighting::LightKind;
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        // No markers until lighting is on and the Lights window is open.
        assert!(e.light_handles().is_empty());
        e.view.lighting.enabled = true;
        e.show_lights = true;
        // A point light in front of the model, fixed in the scene.
        let light = &mut e.view.lighting.lights[2];
        light.on = true;
        light.kind = LightKind::Point;
        light.follow_camera = false;
        light.position = [0.0, 0.0, 0.6];
        let handles = e.light_handles();
        let (_, at) = *handles.iter().find(|(h, _)| *h == LightHandle::Light(2)).expect("marker for light 3");
        let old = e.view.lighting.lights[2].position;
        // Press on the marker, drag right: the light moves right, the model doesn't change.
        e.pointer = Some(at);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::LightHandle(LightHandle::Light(2))));
        e.pointer_moved(at + Vec2::new(80.0, 0.0));
        e.pointer_up();
        let new = e.view.lighting.lights[2].position;
        assert!(new[0] > old[0] + 0.05, "{old:?} -> {new:?}");
        assert!((new[2] - old[2]).abs() < 0.05, "stays at its depth: {old:?} -> {new:?}");
        assert_eq!(e.scene.active().mesh.positions, before, "no stroke");
        // A sun's marker turns its direction instead.
        let sun = e.view.lighting.lights[0];
        let (_, at) = *e.light_handles().iter().find(|(h, _)| *h == LightHandle::Light(0)).unwrap();
        e.pointer = Some(at);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(at + Vec2::new(-60.0, 40.0));
        e.pointer_up();
        let moved = e.view.lighting.lights[0];
        assert!(moved.azimuth != sun.azimuth || moved.elevation != sun.elevation);
        // With the window closed, a press there sculpts as usual.
        e.show_lights = false;
        assert!(e.light_handles().is_empty());
    }

    #[test]
    fn stroke_on_model_then_undo() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        assert!(e.is_stroking());
        e.pointer_moved(Vec2::new(430.0, 300.0));
        e.pointer_up();
        assert_ne!(before, e.scene.active().mesh.positions);
        assert!(e.is_modified());
        e.undo();
        assert_eq!(before, e.scene.active().mesh.positions);
    }

    #[test]
    fn stroke_coalescing_and_flushing() {
        let mut e = editor();
        e.coalesce_strokes = true;
        center(&mut e);
        let from = e.pointer.unwrap();
        let to = from + Vec2::new(50.0, 0.0);
        e.pointer_down(PointerButton::Primary);
        for i in 1..=5 {
            e.pointer_moved(from.lerp(to, i as f32 / 10.0));
        }
        match &e.drag {
            Drag::Stroke { queued, stroke, .. } => {
                assert!(queued.is_some());
                assert_eq!(stroke.dab_count(), 1);
            }
            _ => panic!("expected Drag::Stroke"),
        }
        assert!(e.flush_stroke());
        match &e.drag {
            Drag::Stroke { queued, stroke, .. } => {
                assert!(queued.is_none());
                assert!(stroke.dab_count() > 1);
            }
            _ => panic!("expected Drag::Stroke"),
        }
        e.pointer_up();
        assert!(e.history.can_undo());
    }

    #[test]
    fn gizmo_coalescing_and_flushing() {
        let mut e = editor();
        e.coalesce_strokes = true;
        e.toggle_gizmo(GizmoMode::Move);
        let layout = e.gizmo_layout().expect("gizmo layout");
        let end = layout.axes[0].expect("X axis handle");
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Gizmo(_)));
        for i in 1..=5 {
            e.pointer_moved(end + Vec2::new(i as f32 * 5.0, 0.0));
        }
        match &e.drag {
            Drag::Gizmo(g) => {
                assert!(g.queued_pos.is_some());
            }
            _ => panic!("expected Drag::Gizmo"),
        }
        assert!(e.flush_drag());
        match &e.drag {
            Drag::Gizmo(g) => {
                assert!(g.queued_pos.is_none());
            }
            _ => panic!("expected Drag::Gizmo"),
        }
        e.pointer_up();
        assert!(e.history.can_undo());
    }

    #[test]
    fn subdivision_triangle_ceiling() {
        let mut e = editor();
        e.subdivision_scheme = oxy_mesh::multires::Scheme::Loop;
        e.max_triangles = 1000;
        let before_tris = e.scene.active().mesh.triangle_count();
        e.subdivide(false);
        assert_eq!(e.scene.active().mesh.triangle_count(), before_tris);
        assert!(e.status.contains("limit 1000"));

        e.max_triangles = 100_000;
        e.subdivide(false);
        assert_eq!(e.scene.active().mesh.triangle_count(), before_tris * 4);

        e.max_triangles = 0; // unlimited
        e.subdivide(false);
        assert_eq!(e.scene.active().mesh.triangle_count(), before_tris * 16);
    }

    #[test]
    fn click_on_empty_space_orbits() {
        let mut e = editor();
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Orbit));
        let yaw = e.camera.yaw;
        e.pointer_moved(Vec2::new(50.0, 5.0));
        assert_ne!(yaw, e.camera.yaw);
    }

    #[test]
    fn ctrl_paints_mask_and_clear_is_undoable() {
        let mut e = editor();
        e.modifiers.ctrl = true;
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert!(e.scene.active().mesh.mask.iter().any(|&m| m > 0.0));
        e.clear_mask();
        assert!(e.scene.active().mesh.mask.iter().all(|&m| m == 0.0));
        e.undo();
        assert!(e.scene.active().mesh.mask.iter().any(|&m| m > 0.0));
    }

    #[test]
    fn subdivide_masked_adds_resolution_only_where_masked() {
        let mut e = editor();
        let before = e.scene.active().mesh.clone();
        e.subdivide_masked();
        assert!(e.status.contains("Nothing masked"));
        assert_eq!(e.scene.active().mesh.triangle_count(), before.triangle_count());
        // Mask the top cap, like Ctrl+M on a feather.
        let mask: Vec<f32> = before.positions.iter().map(|p| if p.y > 0.8 { 1.0 } else { 0.0 }).collect();
        e.scene.active_mut().mesh.mask = mask;
        let edge_len = |m: &Mesh, top: bool| {
            let (mut sum, mut n) = (0.0, 0);
            for t in &m.triangles {
                let p = t.map(|v| m.positions[v as usize]);
                if p.iter().all(|q| (q.y > 0.9) == top && (q.y < -0.9) != top) {
                    sum += p[0].distance(p[1]);
                    n += 1;
                }
            }
            sum / n.max(1) as f32
        };
        let (top0, bottom0) = (edge_len(&before, true), edge_len(&before, false));
        e.subdivide_masked();
        let after = e.scene.active().mesh.clone();
        assert!(after.triangle_count() > before.triangle_count());
        assert!(e.status.contains("Subdivided the masked part"), "{}", e.status);
        assert!(oxy_mesh::topo::check_manifold(&after).is_manifold, "closed");
        assert!(edge_len(&after, true) < top0 * 0.6, "finer on top");
        assert!((edge_len(&after, false) - bottom0).abs() < 1e-5, "unchanged at the bottom");
        // The new points are masked too, so it can be repeated.
        assert!(
            after.mask.iter().filter(|&&m| m > 0.5).count() > before.positions.iter().filter(|p| p.y > 0.8).count()
        );
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), before.triangle_count());
        // A triangle limit stops it.
        e.max_triangles = before.triangle_count() + 10;
        e.subdivide_masked();
        assert!(e.status.contains("limit"), "{}", e.status);
    }

    #[test]
    fn comb_routes_pointer_drags_to_groom_and_undo_as_one_step() {
        use oxy_mesh::fur::{Coat, Settings};
        let mut e = editor();
        let mesh = &e.scene.active().mesh;
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        coat.groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles);
        let before = Arc::new(coat);
        e.scene.active_mut().fur = Some(Arc::clone(&before));
        let geometry = e.scene.active().mesh.positions.clone();
        let pixel = Vec2::new(e.canvas[0] + e.canvas[2] * 0.5, e.canvas[1] + e.canvas[3] * 0.5);
        e.toggle_fur_comb();
        assert!(e.fur_comb_active());
        e.pointer = Some(pixel);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::FurComb(_)));
        e.pointer_moved(pixel + Vec2::X * 16.0);
        e.pointer_moved(pixel + Vec2::X * 32.0);
        e.pointer_up();
        let after = e.scene.active().fur.clone().unwrap();
        assert!(after.groom.as_ref().unwrap().is_combed());
        assert_eq!(after.roots, before.roots);
        assert_eq!(e.scene.active().mesh.positions, geometry);

        e.undo();
        assert_eq!(e.scene.active().fur.as_ref(), Some(&before));
        e.pointer = Some(pixel);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(pixel + Vec2::Y * 20.0);
        e.cancel_drag();
        assert_eq!(e.scene.active().fur.as_ref(), Some(&before));
        e.redo();
        assert_eq!(e.scene.active().fur.as_ref(), Some(&after));
        e.cancel_drag();
        assert!(!e.fur_comb_active());
    }

    #[test]
    fn comb_mirrors_guides_about_the_piece_center() {
        use oxy_mesh::fur::{Coat, Settings};
        let mut e = editor();
        let center = Vec3::new(0.2, 0.0, 0.0);
        let piece = e.scene.active_mut();
        piece.mesh.replace_positions(piece.mesh.positions.iter().map(|&p| p + center).collect());
        piece.symmetry_center = Some(center);
        let mesh = &piece.mesh;
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        coat.groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles);
        piece.fur = Some(Arc::new(coat));
        e.symmetry.x = true;
        e.radius_on_model = true;
        e.brush_radius_world = 0.25;
        let (origin, size) = (Vec2::new(e.canvas[0], e.canvas[1]), Vec2::new(e.canvas[2], e.canvas[3]));
        let pixel = origin + e.camera.project(center + Vec3::new(-0.45, 0.0, 0.89), size).unwrap();
        e.toggle_fur_comb();
        e.pointer = Some(pixel);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::FurComb(_)));
        e.pointer_moved(pixel - Vec2::Y * 24.0);
        e.pointer_up();
        let piece = e.scene.active();
        let coat = piece.fur.as_ref().unwrap();
        let groom = coat.groom.as_ref().unwrap();
        let mut changed = [false; 2];
        for (&root, &direction) in groom.guide_roots.iter().zip(&groom.directions) {
            if direction == Vec2::ZERO {
                continue;
            }
            let root = &coat.roots[root as usize];
            let tri = piece.mesh.triangles[root.triangle as usize];
            let x: f32 = tri.iter().zip(root.weights).map(|(&v, w)| piece.mesh.positions[v as usize].x * w).sum();
            changed[usize::from(x >= center.x)] = true;
        }
        assert_eq!(changed, [true, true], "combing moved guides on each side");
    }

    #[test]
    fn grow_fur_is_undoable_and_preserves_roots_across_save_and_reopen() {
        let mut e = editor();
        use oxy_mesh::fur::Settings;
        let mesh = &mut e.scene.active_mut().mesh;
        let hidden: Vec<_> = (0..mesh.triangle_count()).map(|index| index % 2 == 0).collect();
        mesh.set_hidden(hidden.clone());
        let settings = Settings { spacing: 0.15, ..Settings::for_span(2.0) };
        e.generate_fur(settings);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !e.poll_job() {
            assert!(std::time::Instant::now() < deadline, "the fur job did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(e.scene.pieces.len(), 1);
        let coat = e.scene.active().fur.clone().expect("the worker grows a coat");
        assert!(!coat.roots.is_empty());
        assert!(coat.roots.iter().all(|root| !hidden[root.triangle as usize]));
        e.undo();
        assert!(e.scene.active().fur.is_none());
        e.redo();
        assert_eq!(e.scene.active().fur.as_deref(), Some(coat.as_ref()));
        let mesh = &mut e.scene.active_mut().mesh;
        let delta = Vec3::new(0.21, -0.18, 0.3);
        mesh.replace_positions(mesh.positions.iter().map(|p| Vec3::new(p.z, p.y, -p.x) + delta).collect());
        let before = coat.transforms(mesh);

        let saved = format::decode(&format::encode(&e.scene_data())).unwrap();
        let reopened = Scene::from_data(saved).unwrap();
        let piece = reopened.active();
        let restored = piece.fur.as_ref().unwrap();
        assert!(restored.fits(&piece.mesh));
        assert_eq!(restored.settings, settings);
        let after = restored.transforms(&piece.mesh);
        assert_eq!(before.len(), after.len());
        for (before, after) in before.iter().zip(after) {
            assert!((before.w_axis - after.w_axis).length() < 1e-5);
        }
    }

    #[test]
    fn paused_fur_rebinds_after_remesh_save_and_reopen_and_undoes_once() {
        use oxy_mesh::fur::{Coat, Settings};
        let mut e = editor();
        let mesh = &e.scene.active().mesh;
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        coat.groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles);
        assert!(coat.comb(mesh, Vec3::new(-0.25, 0.0, 1.0), Vec3::new(0.25, 0.0, 1.0), Vec3::Z, 0.35, 1.0));
        e.scene.active_mut().fur = Some(Arc::new(coat));
        e.remesh_active();
        wait_job(&mut e);
        let paused = e.scene.active().fur.as_ref().unwrap();
        assert!(!paused.fits(&e.scene.active().mesh));
        assert!(paused.rebind_source.is_some());
        let data = format::decode(&format::encode(&e.scene_data())).unwrap();
        let mut reopened = editor();
        reopened.scene = Scene::from_data(data).unwrap();
        let piece = reopened.scene.active();
        let paused = Arc::clone(piece.fur.as_ref().unwrap());
        assert!(!paused.fits(&piece.mesh));
        let triangles = piece.mesh.triangles.clone();
        reopened.rebind_fur();
        assert!(reopened.job.is_some());
        wait_job(&mut reopened);
        let piece = reopened.scene.active();
        let rebound = piece.fur.as_ref().unwrap().clone();
        assert!(rebound.fits(&piece.mesh), "{}", reopened.status);
        assert!(rebound.groom.as_ref().unwrap().is_combed());
        assert!(rebound.roots.len() >= paused.roots.len() * 9 / 10);
        assert_eq!(piece.mesh.triangles, triangles);
        reopened.undo();
        assert_eq!(reopened.scene.active().fur.as_ref(), Some(&paused));
        reopened.redo();
        assert_eq!(reopened.scene.active().fur.as_ref(), Some(&rebound));
    }

    #[test]
    fn fur_print_bake_adds_an_exportable_copy_and_undo_restores_the_groomed_source() {
        use oxy_mesh::fur::{Coat, Settings};
        use oxy_topo::fur_bake;
        let mut e = editor();
        let piece = e.scene.active_mut();
        let source_id = piece.id;
        let geometry = piece.mesh.to_data();
        let settings = Settings { spacing: 0.3, length: 0.13, ..Settings::for_span(2.0) };
        let coat = Arc::new(Coat::generate(&geometry, settings));
        piece.fur = Some(Arc::clone(&coat));
        e.bake_fur(fur_bake::Options { diameter: 0.10, resolution: 64 });
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 2, "{}", e.status);
        let baked = e.scene.active();
        assert!(baked.visible && baked.fur.is_none());
        assert!(oxy_topo::check_watertight(&baked.mesh));
        let baked_id = baked.id;
        let triangles = baked.mesh.triangle_count();
        let source = e.scene.get(source_id).unwrap();
        assert!(!source.visible);
        assert_eq!(source.mesh.to_data(), geometry);
        assert!(Arc::ptr_eq(source.fur.as_ref().unwrap(), &coat));
        let path = std::env::temp_dir().join(format!("oxy-fur-bake-{}.stl", std::process::id()));
        e.export(&path);
        assert!(e.status.starts_with("Exported"), "{}", e.status);
        let exported = oxy_io::import(&path).unwrap();
        std::fs::remove_file(path).ok();
        assert_eq!(exported.triangle_count(), triangles);
        assert!(oxy_topo::check_watertight(&exported));
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.active().id, source_id);
        assert!(e.scene.active().visible);
        e.redo();
        assert_eq!(e.scene.pieces.len(), 2);
        assert!(e.scene.get(baked_id).unwrap().visible);
        assert!(!e.scene.get(source_id).unwrap().visible);
    }

    #[test]
    fn glass_is_undoable_and_saved_on_the_piece() {
        use oxy_render::GlassMaterial;

        let mut e = editor();
        let glass = GlassMaterial {
            tint: [220, 240, 255],
            ior: 1.62,
            frost_seed: Some(42),
            absorption: 1.25,
            exit_refraction: true,
            ..GlassMaterial::FROSTED
        };
        let preset = GlassMaterial::FROSTED.key();
        e.set_piece_material(Some(preset.clone()));
        let key = glass.key();
        e.set_piece_material(Some(key.clone()));
        assert!(e.is_modified());
        assert_eq!(e.material_name(&key), "Frosted Glass");
        let saved = format::decode(&format::encode(&e.scene_data())).unwrap();
        assert_eq!(saved.pieces[0].material.as_deref().and_then(GlassMaterial::from_key), Some(glass));
        e.undo();
        assert_eq!(e.scene.active().material.as_deref(), Some(preset.as_str()));
        e.undo();
        assert!(e.scene.active().material.is_none());
        e.redo();
        e.redo();
        assert_eq!(e.scene.active().material.as_deref(), Some(key.as_str()));
        e.set_piece_material(None);
        e.undo();
        assert_eq!(e.scene.active().material.as_deref(), Some(key.as_str()));
    }

    #[test]
    fn a_piece_can_have_its_own_material() {
        use oxy_render::MatcapPreset;
        let mut e = editor();
        e.add_primitive("cube");
        wait_job(&mut e);
        let cube = e.scene.active().id;
        // Picking for the whole scene changes the scene's matcap only.
        e.choose_matcap(MatcapPreset::GreyClay);
        assert_eq!(e.matcap, MatcapPreset::GreyClay);
        assert!(e.scene.pieces.iter().all(|p| p.material.is_none()));
        e.saved_revision = e.history.revision(); // as if just saved
        assert!(!e.is_modified(), "a scene matcap is a preference, not part of the project");
        // Picking for the active piece gives it its own.
        e.material_for_piece = true;
        e.choose_matcap(MatcapPreset::Jade);
        assert_eq!(e.matcap, MatcapPreset::GreyClay, "the scene keeps its matcap");
        assert_eq!(e.scene.active().material.as_deref(), Some("preset:jade"));
        assert!(e.is_chosen_matcap(MatcapPreset::Jade) && !e.is_chosen_matcap(MatcapPreset::GreyClay));
        assert!(e.is_modified(), "a piece material is unsaved work");
        assert!(matches!(e.resolve_material("preset:jade"), Some(Ok(MatcapPreset::Jade))));
        assert!(e.resolve_material("custom:missing").is_none());
        // Hovering previews on the piece only.
        e.preview_choice(MatcapPreset::Bronze);
        assert_eq!(e.preview_piece_material.as_deref(), Some("preset:bronze"));
        assert!(e.preview_matcap.is_none());
        // Saved and reopened.
        let bytes = oxy_doc::format::encode(&e.scene_data());
        let mut f = editor();
        f.replace_document(Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap(), None);
        let i = f.scene.pieces.iter().position(|p| p.material.is_some()).unwrap();
        assert_eq!(f.scene.pieces[i].material.as_deref(), Some("preset:jade"));
        assert!(!f.is_modified());
        // And back to the scene's.
        e.set_piece_material(None);
        assert!(e.scene.get_mut(cube).unwrap().material.is_none());
    }

    #[test]
    fn subdivide_is_undoable() {
        let mut e = editor();
        let n = e.scene.active().mesh.triangle_count();
        let quads = e.next_level_triangles();
        e.subdivide(true);
        assert_eq!(e.scene.active().mesh.triangle_count(), quads);
        assert_eq!(e.scene.active().mesh.quad_and_triangle_counts(), (quads / 2, 0), "all quads");
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), n);
        // With triangles chosen, Loop: four triangles each.
        e.subdivision_scheme = oxy_mesh::multires::Scheme::Loop;
        e.subdivide(true);
        assert_eq!(e.scene.active().mesh.triangle_count(), n * 4);
    }

    #[test]
    fn pieces_add_duplicate_delete_undo() {
        let mut e = editor();
        e.add_primitive("cube");
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.active().name, "Cube");
        e.duplicate_active(Some(Axis::X));
        assert_eq!(e.scene.pieces.len(), 3);
        e.delete_active();
        assert_eq!(e.scene.pieces.len(), 2);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3);
        e.undo();
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
    }

    #[test]
    fn isolate_group_with_ctrl_shift_click() {
        let mut e = editor();
        let piece = e.scene.active_mut();
        let groups =
            piece.mesh.triangles.iter().map(|t| u32::from(piece.mesh.positions[t[0] as usize].x > 0.0)).collect();
        piece.mesh.set_groups(groups);
        e.modifiers = Modifiers { ctrl: true, shift: true, alt: false };
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert!(e.scene.active().mesh.any_hidden());
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert!(!e.scene.active().mesh.any_hidden());
        e.undo();
        assert!(e.scene.active().mesh.any_hidden());
    }

    #[test]
    fn ctrl_shift_alt_click_hides_the_group_under_the_cursor() {
        // #435: the opposite of Ctrl+Shift+click.
        let mut e = editor();
        let piece = e.scene.active_mut();
        let groups: Vec<u32> =
            piece.mesh.triangles.iter().map(|t| u32::from(piece.mesh.positions[t[0] as usize].x > 0.0)).collect();
        piece.mesh.set_groups(groups.clone());
        e.modifiers = Modifiers { ctrl: true, shift: true, alt: true };
        center(&mut e);
        let (o, d) = e.camera.ray(e.canvas_local(e.pointer.unwrap()), e.canvas_size());
        let g = groups[e.scene.active().mesh.raycast(o, d).unwrap().triangle as usize];
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        let mesh = &e.scene.active().mesh;
        assert!(mesh.groups().iter().zip(mesh.hidden()).all(|(&gg, &h)| h == (gg == g)), "only that group hidden");
        assert_eq!(e.history.undo_labels().last(), Some("Hide group"));
    }

    fn drag(e: &mut Editor, from: Vec2, to: Vec2) {
        e.pointer = Some(from);
        e.pointer_down(PointerButton::Primary);
        for i in 1..=10 {
            e.pointer_moved(from.lerp(to, i as f32 / 10.0));
        }
        e.pointer_up();
    }

    fn masked(e: &Editor) -> usize {
        e.scene.active().mesh.mask.iter().filter(|&&m| m > 0.5).count()
    }

    #[test]
    fn box_mask_follows_mirror_symmetry() {
        let side = |e: &Editor| {
            let mesh = &e.scene.active().mesh;
            let (mut left, mut right) = (0usize, 0usize);
            for (p, &m) in mesh.positions.iter().zip(&mesh.mask) {
                if m > 0.5 {
                    if p.x < 0.0 { left += 1 } else { right += 1 }
                }
            }
            (left, right)
        };
        for mirror in [false, true] {
            let mut e = editor();
            e.symmetry = oxy_sculpt::Symmetry { x: mirror, ..Default::default() };
            e.modifiers.ctrl = true;
            // A box over the right edge of the sphere only.
            drag(&mut e, Vec2::new(470.0, 5.0), Vec2::new(795.0, 595.0));
            let (left, right) = side(&e);
            assert!(right > 0, "mirror {mirror}: the boxed side is masked");
            if mirror {
                // Each masked vertex's mirror image is masked too.
                assert!(left > 0 && left.abs_diff(right) * 10 <= right, "both sides alike: {left} vs {right}");
            } else {
                assert_eq!(left, 0, "without symmetry only the boxed side");
            }
        }
    }

    #[test]
    fn box_mask_from_empty_space_and_undo() {
        let mut e = editor();
        // Without symmetry, so only what's in the box is masked.
        e.symmetry = oxy_sculpt::Symmetry::default();
        e.modifiers.ctrl = true;
        // Drag a box starting off the model, covering its left half.
        drag(&mut e, Vec2::new(5.0, 5.0), Vec2::new(400.0, 595.0));
        let n = masked(&e);
        assert!(n > 0 && n < e.scene.active().mesh.vertex_count());
        // Every masked vertex projects inside the box.
        let size = Vec2::new(800.0, 600.0);
        for (p, &m) in e.scene.active().mesh.positions.iter().zip(&e.scene.active().mesh.mask) {
            if m > 0.5 {
                assert!(e.camera.project(*p, size).unwrap().x <= 401.0);
            }
        }
        e.modifiers.alt = true;
        drag(&mut e, Vec2::new(5.0, 5.0), Vec2::new(795.0, 595.0));
        assert_eq!(masked(&e), 0, "Ctrl+Alt box unmasks");
        e.undo();
        assert_eq!(masked(&e), n);
    }

    #[test]
    fn lasso_mask_starts_on_the_surface() {
        let mut e = editor();
        e.symmetry = Symmetry::default();
        e.selection_shape = SelectShape::Lasso;
        e.modifiers.ctrl = true;
        let start = Vec2::new(390.0, 260.0);
        assert!(e.surface_hit_at(start).is_some());
        e.pointer = Some(start);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Select { action: SelectAction::Mask, shape: SelectShape::Lasso, .. }));
        for p in [Vec2::new(470.0, 270.0), Vec2::new(435.0, 360.0), start] {
            e.pointer_moved(p);
        }
        e.pointer_up();
        let n = masked(&e);
        assert!(n > 0 && n < e.scene.active().mesh.vertex_count());
        e.undo();
        assert_eq!(masked(&e), 0);
    }

    #[test]
    fn alt_after_a_mask_box_masks_everything_outside_it() {
        let mut e = editor();
        e.symmetry = oxy_sculpt::Symmetry::default();
        e.modifiers.ctrl = true;
        let (from, to) = (Vec2::new(5.0, 5.0), Vec2::new(400.0, 595.0));
        drag(&mut e, from, to);
        let inside = masked(&e);
        // Same box, with Alt pressed only before letting go.
        e.undo();
        e.pointer = Some(from);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(to);
        e.modifiers.alt = true;
        e.pointer_up();
        let total = e.scene.active().mesh.vertex_count();
        assert_eq!(masked(&e), total - inside, "the complement of the box is masked");
        assert!(e.history.undo_labels().any(|l| l == "Mask outside selection"));
    }

    #[test]
    fn ctrl_shift_drag_on_empty_space_inverts_visibility() {
        // #329: a Ctrl+Shift box around none of the model inverts
        // visibility; one around part of it still shows only that part.
        let mut e = editor();
        e.symmetry = oxy_sculpt::Symmetry::default();
        e.modifiers = Modifiers { ctrl: true, shift: true, alt: false };
        drag(&mut e, Vec2::new(5.0, 5.0), Vec2::new(400.0, 595.0));
        let hidden = |e: &Editor| e.scene.active().mesh.hidden().to_vec();
        let half = hidden(&e);
        let n = half.iter().filter(|&&h| h).count();
        assert!(n > 0 && n < half.len(), "the box shows its half: {n}");
        drag(&mut e, Vec2::new(5.0, 5.0), Vec2::new(60.0, 60.0));
        assert!(hidden(&e).iter().zip(&half).all(|(a, b)| a != b), "inverted");
        assert_eq!(e.history.undo_labels().last(), Some("Invert visibility"));
        e.undo();
        assert_eq!(hidden(&e), half);
    }

    #[test]
    fn holding_space_moves_the_box_or_lasso_being_drawn() {
        // #329: the box keeps its size and moves with the pointer while
        // Space is held, then grows again from where it was put.
        let mut e = editor();
        e.modifiers.ctrl = true;
        e.pointer = Some(Vec2::new(100.0, 100.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(200.0, 150.0));
        e.space_held = true;
        assert!(e.space_moves_drag(), "Space's own command waits");
        e.pointer_moved(Vec2::new(250.0, 150.0));
        e.pointer_moved(Vec2::new(300.0, 180.0));
        let Drag::Select { points, .. } = &e.drag else { panic!("still drawing") };
        assert_eq!(points[..], [Vec2::new(200.0, 130.0), Vec2::new(300.0, 180.0)]);
        e.space_held = false;
        e.pointer_moved(Vec2::new(320.0, 200.0));
        let Drag::Select { points, .. } = &e.drag else { panic!("still drawing") };
        assert_eq!(points[..], [Vec2::new(200.0, 130.0), Vec2::new(320.0, 200.0)], "then it grows again");
        e.pointer_up();
        e.modifiers.ctrl = false;

        // A lasso moves every point and adds none while Space is held.
        e.selection_shape = SelectShape::Lasso;
        e.modifiers.ctrl = true;
        e.pointer = Some(Vec2::new(100.0, 100.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(150.0, 100.0));
        e.pointer_moved(Vec2::new(150.0, 150.0));
        e.space_held = true;
        e.pointer_moved(Vec2::new(160.0, 150.0));
        e.pointer_moved(Vec2::new(170.0, 160.0));
        let Drag::Select { points, .. } = &e.drag else { panic!("still drawing") };
        let want = [Vec2::new(120.0, 110.0), Vec2::new(170.0, 110.0), Vec2::new(170.0, 160.0)];
        assert_eq!(points[..], want);
        e.space_held = false;
        e.pointer_up();
        assert!(!e.space_moves_drag());
    }

    #[test]
    fn hide_masked_hides_only_the_masked_faces() {
        let mut e = editor();
        e.symmetry = oxy_sculpt::Symmetry::default();
        e.modifiers.ctrl = true;
        drag(&mut e, Vec2::new(5.0, 5.0), Vec2::new(400.0, 595.0));
        e.edit_faces("Hide masked", oxy_mesh::Mesh::hide_masked);
        let mesh = &e.scene.active().mesh;
        let hidden = mesh.hidden().iter().filter(|&&h| h).count();
        assert!(hidden > 0 && hidden < mesh.triangle_count());
        assert_eq!(mesh.hidden().iter().zip(mesh.masked_faces()).filter(|(h, m)| **h != *m).count(), 0);
    }

    #[test]
    fn lasso_hides_and_ctrl_click_inverts_and_empty_box_clears() {
        let mut e = editor();
        e.selection_shape = SelectShape::Lasso;
        e.modifiers = Modifiers { ctrl: true, shift: true, alt: true };
        // Triangle-shaped lasso around the center: hide it.
        e.pointer = Some(Vec2::new(300.0, 200.0));
        e.pointer_down(PointerButton::Primary);
        for p in [Vec2::new(500.0, 200.0), Vec2::new(400.0, 420.0), Vec2::new(300.0, 201.0)] {
            e.pointer_moved(p);
        }
        e.pointer_up();
        let hidden = e.scene.active().mesh.hidden().iter().filter(|&&h| h).count();
        assert!(hidden > 0 && hidden < e.scene.active().mesh.triangle_count() / 2, "{hidden}");

        // Ctrl+click on empty space inverts the mask.
        let mut e = editor();
        let top = e.scene.active().mesh.positions.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        let mask: Vec<f32> =
            e.scene.active().mesh.positions.iter().map(|p| if p.y > top * 0.7 { 1.0 } else { 0.0 }).collect();
        e.scene.active_mut().mesh.mask = mask;
        e.modifiers.ctrl = true;
        let before = e.scene.active().mesh.mask.clone();
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        let after = &e.scene.active().mesh.mask;
        assert!(after.iter().zip(&before).all(|(a, b)| (a - (1.0 - b)).abs() < 1e-6), "inverted");
        // With no mask, the same click masks everything.
        e.clear_mask();
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert!(e.scene.active().mesh.mask.iter().all(|&m| m == 1.0), "masks all");
        // A Ctrl box drawn around none of the model clears the mask.
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(60.0, 60.0));
        e.pointer_up();
        assert!(e.scene.active().mesh.mask.iter().all(|&m| m == 0.0), "a box around nothing clears");
        // A box over the model still masks just what it encloses.
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(400.0, 300.0));
        e.pointer_up();
        let masked = e.scene.active().mesh.mask.iter().filter(|&&m| m == 1.0).count();
        assert!(masked > 0 && masked < e.scene.active().mesh.vertex_count(), "{masked}");
        // Undo puts the cleared mask back step by step.
        e.undo();
        assert!(e.scene.active().mesh.mask.iter().all(|&m| m == 0.0));
    }

    #[test]
    fn line_and_stamp_strokes_apply_on_release() {
        for mode in [StrokeMode::Line, StrokeMode::Stamp] {
            let mut e = editor();
            e.stroke_mode = mode;
            e.alpha = Some(0);
            let before = e.scene.active().mesh.positions.clone();
            e.pointer = Some(Vec2::new(360.0, 300.0));
            e.pointer_down(PointerButton::Primary);
            e.pointer_moved(Vec2::new(440.0, 300.0));
            e.flush_drag();
            if mode == StrokeMode::Line {
                assert_eq!(before, e.scene.active().mesh.positions, "{mode:?}: nothing until release");
            } else {
                assert_ne!(before, e.scene.active().mesh.positions, "{mode:?}: shown while dragging");
            }
            e.pointer_up();
            assert_ne!(before, e.scene.active().mesh.positions, "{mode:?}: applied on release");
            e.undo();
            assert_eq!(before, e.scene.active().mesh.positions);
        }
    }

    #[test]
    fn scene_project_stamp_reuses_targets_through_preview_and_commit() {
        let mut e = editor();
        e.stroke_mode = StrokeMode::Stamp;
        e.brush_kind = BrushKind::SceneProject;
        e.symmetry = Symmetry::default();
        let visible = Piece::new("Target", primitives::icosphere(3, 1.12));
        let next = Piece::new("Hidden", primitives::icosphere(3, 1.35));
        e.scene.pieces.push(visible);
        e.scene.pieces.push(next);
        e.scene.pieces[2].visible = false;
        let before = e.scene.active().mesh.positions.clone();
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        let Drag::Deferred { scene_targets: Some(targets), .. } = &e.drag else {
            panic!("scene project stamp should capture targets");
        };
        assert_eq!(targets.len(), 1);
        let targets = Arc::clone(targets);
        // With no current targets, a fresh scene scan would leave the stroke inert.
        e.scene.pieces[1].visible = false;
        for x in [430.0, 460.0] {
            e.pointer_moved(Vec2::new(x, 300.0));
            assert!(e.flush_drag());
            let Drag::Deferred { scene_targets: Some(preview_targets), .. } = &e.drag else {
                panic!("stamp preview should retain its targets");
            };
            assert!(Arc::ptr_eq(&targets, preview_targets));
            assert_ne!(e.scene.active().mesh.positions, before);
        }
        let preview = e.scene.active().mesh.positions.clone();
        e.pointer_up();
        assert_eq!(e.scene.active().mesh.positions, preview);
        assert_eq!(Arc::strong_count(&targets), 1, "release drops the gesture snapshot");
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        let Drag::Deferred { scene_targets: Some(targets), .. } = &e.drag else {
            panic!("a new gesture should capture current visibility");
        };
        assert!(targets.is_empty());
    }

    #[test]
    fn large_scene_project_stamps_preview_without_editing_and_commit_once() {
        let mut e = editor();
        e.scene = Scene::new(Piece::new("Source", primitives::icosphere(6, 1.0)));
        e.scene.pieces.push(Piece::new("Target", primitives::icosphere(3, 1.15)));
        e.brush_kind = BrushKind::SceneProject;
        e.stroke_mode = StrokeMode::Stamp;
        e.symmetry = Symmetry::default();
        e.living.enabled = true;
        let before = e.scene.active().mesh.positions.clone();
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(460.0, 300.0));
        assert!(e.flush_drag());
        assert!(e.scene_stamp_busy());
        assert_eq!(e.scene.active().mesh.positions, before);

        let deadline = Instant::now() + Duration::from_secs(10);
        while e.scene_stamp_busy() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
            e.flush_drag();
        }
        let preview = e.preview_mesh_mut().unwrap().positions.clone();
        assert_ne!(preview, before);
        assert_eq!(e.scene.active().mesh.positions, before);
        let revision = e.history.revision();

        e.pointer_released();
        assert!(e.job.is_some());
        assert_eq!(e.preview_mesh_mut().unwrap().positions, preview);
        wait_job(&mut e);
        assert_eq!(e.scene.active().mesh.positions, preview);
        assert!(e.preview_mesh_mut().is_none());
        assert_ne!(e.history.revision(), revision);
        assert_eq!(e.living.strokes.len(), 1);
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);

        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(450.0, 300.0));
        e.flush_drag();
        e.cancel_drag();
        assert!(e.job.is_none());
        assert!(e.preview_mesh_mut().is_none());
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    /// Draw a curve stroke from left to right across the sphere.
    fn draw_curve(e: &mut Editor) {
        e.stroke_mode = StrokeMode::Curve;
        e.pointer = Some(Vec2::new(330.0, 320.0));
        e.pointer_down(PointerButton::Primary);
        for i in 1..=40 {
            let x = 330.0 + i as f32 * 3.5;
            e.pointer_moved(Vec2::new(x, 320.0 - (i as f32 * 0.16).sin() * 30.0));
        }
        e.pointer_up();
    }

    #[test]
    fn curve_stroke_previews_until_accepted_as_one_undo_step() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        let revision = e.history.revision();
        draw_curve(&mut e);
        let c = e.curve.as_ref().expect("an editable curve");
        assert!((2..=16).contains(&c.points.len()), "{} control points", c.points.len());
        e.update_curve();
        // The piece and the history are untouched; only the preview changed.
        assert_eq!(e.scene.active().mesh.positions, before);
        assert_eq!(e.history.revision(), revision);
        let preview = e.curve.as_ref().unwrap().preview.positions.clone();
        assert_ne!(preview, before, "the preview shows the stroke");

        // Changing the size rebuilds the preview.
        e.brush_radius_pt *= 1.6;
        e.update_curve();
        let bigger = e.curve.as_ref().unwrap().preview.positions.clone();
        assert_ne!(bigger, preview);

        // Accept applies exactly what the preview showed, as one undo step.
        e.accept_curve();
        assert!(e.curve.is_none());
        assert_eq!(e.scene.active().mesh.positions, bigger, "result matches the preview");
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    #[test]
    fn grow_all_commands_are_undoable() {
        let mut e = editor();
        let positions = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::ONE, Vec3::ZERO, Vec3::X, Vec3::Y];
        let mut mesh = Mesh::new(positions, vec![[0, 1, 2], [1, 2, 3], [4, 5, 6]]);
        let before: Vec<_> = mesh.source_triangles().iter().map(|&face| face != 0).collect();
        mesh.set_hidden(before.clone());
        mesh.mask[0] = 0.1;
        let mask = mesh.mask.clone();
        e.replace_document(Scene::new(Piece::new("Islands", mesh)), None);
        e.perform_command(crate::keymap::CommandId::GrowAllVisible);
        assert_eq!(e.scene.active().mesh.hidden().iter().filter(|&&h| h).count(), 1);
        e.undo();
        assert_eq!(e.scene.active().mesh.hidden(), before);
        e.perform_command(crate::keymap::CommandId::GrowAllMask);
        assert!(e.scene.active().mesh.mask.contains(&1.0));
        e.undo();
        assert_eq!(e.scene.active().mesh.mask, mask);
    }

    #[test]
    fn snake_hook_starts_at_full_strength_and_keeps_saved_values() {
        let mut e = editor();
        assert_eq!(e.strength(BrushKind::SnakeHook), 1.0);
        let settings = crate::settings::Settings {
            remember_brushes: true,
            brush_strengths: vec![(BrushKind::SnakeHook, 0.65)],
            ..Default::default()
        };
        e.apply_settings(&settings);
        assert_eq!(e.strength(BrushKind::SnakeHook), 0.65);
    }

    #[test]
    fn tiled_curve_keeps_its_alpha_pitch_and_rebuilds_the_preview() {
        let mut e = editor();
        e.alpha = e.alphas.iter().position(|alpha| alpha.name == "Stripes");
        e.alpha_tile = true;
        e.alpha_tile_repeats = 3.0;
        e.alpha_roll = false;
        let stroke = e.new_curve_stroke(BrushKind::Draw, false, 0.3, 17);
        let alpha = stroke.alpha().unwrap();
        assert!(alpha.roll);
        assert_eq!(alpha.roll_distance, 1.0 / 3.0);
        let first = alpha.weight_at(Vec3::X * 0.03, Vec3::X, Vec3::Y, 0.3, 0.0);
        let second = alpha.weight_at(Vec3::X * -0.015, Vec3::X, Vec3::Y, 0.3, 0.045);
        assert!((first - second).abs() < 1e-5, "overlapping dabs agree on phase");
        assert!(!e.new_stroke(BrushKind::Draw, false, 0.3, 0.0).alpha().unwrap().roll);

        draw_curve(&mut e);
        e.update_curve();
        let preview = e.curve.as_ref().unwrap().preview.positions.clone();
        e.alpha_tile_repeats = 5.0;
        e.update_curve();
        let changed = e.curve.as_ref().unwrap().preview.positions.clone();
        assert_ne!(preview, changed);
        e.accept_curve();
        assert_eq!(e.scene.active().mesh.positions, changed);
    }

    /// A rod lying along X in front of the camera, to bend.
    fn rod_editor() -> Editor {
        let mut d = primitives::icosphere(5, 1.0).to_data();
        for p in &mut d.positions {
            *p = Vec3::new(p.x * 1.6, p.y * 0.3, p.z * 0.3);
        }
        let mut e = editor();
        e.replace_document(Scene::new(Piece::new("Rod", Mesh::from_data(d))), None);
        e.symmetry = Symmetry::default();
        e.brush_kind = BrushKind::CurveMove;
        e.brush_radius_pt = 80.0;
        e
    }

    fn draw_along_rod(e: &mut Editor) {
        let size = e.canvas_size();
        // (Just off y = 0, where rays would run exactly along mesh edges.)
        let a = e.camera.project(Vec3::new(-1.45, 0.01, 0.0), size).unwrap();
        let b = e.camera.project(Vec3::new(1.45, 0.01, 0.0), size).unwrap();
        e.pointer = Some(a);
        e.pointer_down(PointerButton::Primary);
        for i in 1..=30 {
            e.pointer_moved(a.lerp(b, i as f32 / 30.0));
        }
        e.pointer_up();
    }

    #[test]
    fn curve_move_bends_the_model_and_undoes_in_one_step() {
        let mut e = rod_editor();
        let before = e.scene.active().mesh.positions.clone();
        draw_along_rod(&mut e);
        let c = e.curve.as_ref().expect("Curve Move opens a curve");
        assert_eq!(c.kind, BrushKind::CurveMove);
        assert_eq!(c.points, c.rest);
        assert_eq!(c.points.len(), 3, "both ends and a middle point");
        // Drawn through the middle of the rod, not on its surface.
        assert!(c.points.iter().all(|p| p.0.z.abs() < 0.1), "{:?}", c.points);
        e.update_curve();
        assert_eq!(e.curve.as_ref().unwrap().preview.positions, before, "nothing moves until a point does");

        // Drag the right end upward: the right end of the rod follows, the
        // left end stays.
        let last = e.curve.as_ref().unwrap().points.len() - 1;
        let size = e.canvas_size();
        let end = e.camera.project(e.curve.as_ref().unwrap().points[last].0, size).unwrap();
        let end_before = e.curve.as_ref().unwrap().points[last].0;
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::CurveHandle { index } if index == last));
        e.pointer_moved(end + Vec2::new(0.0, -120.0));
        e.pointer_up();
        let lift = e.curve.as_ref().unwrap().points[last].0.y - end_before.y;
        assert!(lift > 0.2, "the handle rose in the view plane: {lift}");
        e.update_curve();
        let preview = e.curve.as_ref().unwrap().preview.positions.clone();
        assert_eq!(e.scene.active().mesh.positions, before, "the piece waits for Accept");
        let (right, left) = (
            (0..before.len()).max_by(|&a, &b| before[a].x.total_cmp(&before[b].x)).unwrap(),
            (0..before.len()).min_by(|&a, &b| before[a].x.total_cmp(&before[b].x)).unwrap(),
        );
        assert!(preview[right].y > before[right].y + 0.5 * lift, "tip raised: {} -> {}", before[right], preview[right]);
        assert!((preview[left] - before[left]).length() < 0.05, "base stays");

        e.accept_curve();
        assert!(e.curve.is_none());
        assert_eq!(e.scene.active().mesh.positions, preview, "result matches the preview");
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    #[test]
    fn an_open_curve_move_curve_is_saved_with_the_project() {
        let mut e = rod_editor();
        let before = e.scene.active().mesh.positions.clone();
        draw_along_rod(&mut e);
        let last = e.curve.as_ref().unwrap().points.len() - 1;
        let end = e.camera.project(e.curve.as_ref().unwrap().points[last].0, e.canvas_size()).unwrap();
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(end + Vec2::new(0.0, -120.0));
        e.pointer_up();
        e.update_curve();
        let preview = e.curve.as_ref().unwrap().preview.positions.clone();
        let points = e.curve.as_ref().unwrap().points.clone();
        let radius = e.brush_radius_pt;

        let path = std::env::temp_dir().join(format!("oxy-app-curve-{}.oxb", std::process::id()));
        assert!(e.save(&path));
        // The piece is saved unbent; the curve is saved beside it.
        let data = format::load(&path).unwrap();
        assert_eq!(data.pieces[0].mesh.positions.len(), before.len());
        assert!(data.pieces[0].curve.is_some());

        // Another session, with other brush settings, opens it.
        let mut f = rod_editor();
        f.brush_kind = BrushKind::Draw;
        f.brush_radius_pt = radius * 2.5;
        f.replace_document(Scene::from_data(data).unwrap(), Some(path.clone()));
        let _ = std::fs::remove_file(&path);
        assert!(f.scene.active().curve.is_none(), "the app took it");
        let c = f.curve.as_ref().expect("the curve is open again");
        assert_eq!(c.points, points);
        assert_eq!(f.brush_kind, BrushKind::CurveMove);
        assert_eq!(f.brush_radius_pt, radius);
        f.update_curve();
        let again = &f.curve.as_ref().unwrap().preview.positions;
        let worst = again.iter().zip(&preview).map(|(a, b)| a.distance(*b)).fold(0.0f32, f32::max);
        assert!(worst < 1e-5, "bends the same way: {worst}");
        f.accept_curve();
        assert_eq!(f.history.undo_labels().count(), 1);

        // A curve whose piece changed since (here: another mesh) is dropped.
        let mut data = e.scene_data();
        data.pieces[0].mesh = primitives::icosphere(2, 1.0).to_data();
        let mut g = rod_editor();
        g.replace_document(Scene::from_data(data).unwrap(), None);
        assert!(g.curve.is_none());
    }

    #[test]
    fn curve_move_respects_the_mask_and_mirrors() {
        let mut e = rod_editor();
        // Mask the right half.
        let mask: Vec<f32> =
            e.scene.active().mesh.positions.iter().map(|p| if p.x > 0.4 { 1.0 } else { 0.0 }).collect();
        e.scene.active_mut().mesh.mask = mask;
        let before = e.scene.active().mesh.positions.clone();
        draw_along_rod(&mut e);
        let c = e.curve.as_mut().unwrap();
        for p in &mut c.points {
            p.0.y += 0.4;
        }
        e.update_curve();
        let preview = &e.curve.as_ref().unwrap().preview.positions;
        for (i, p) in before.iter().enumerate() {
            if p.x > 0.4 {
                assert_eq!(preview[i], *p, "masked vertices stay");
            }
        }
        assert!(preview.iter().zip(&before).any(|(a, b)| a.y > b.y + 0.2), "the rest moved");
        e.cancel_curve();
        assert_eq!(e.scene.active().mesh.positions, before, "cancel leaves the piece alone");

        // With X symmetry, a curve on the right half also moves the left half.
        let mut e = rod_editor();
        e.symmetry = Symmetry { x: true, ..Default::default() };
        let before = e.scene.active().mesh.positions.clone();
        let size = e.canvas_size();
        let a = e.camera.project(Vec3::new(0.4, 0.0, 0.3), size).unwrap();
        let b = e.camera.project(Vec3::new(1.4, 0.0, 0.3), size).unwrap();
        e.pointer = Some(a);
        e.pointer_down(PointerButton::Primary);
        for i in 1..=20 {
            e.pointer_moved(a.lerp(b, i as f32 / 20.0));
        }
        e.pointer_up();
        for p in &mut e.curve.as_mut().unwrap().points {
            p.0.y += 0.3;
        }
        e.update_curve();
        let preview = &e.curve.as_ref().unwrap().preview.positions;
        let lifted = |left: bool| {
            before.iter().zip(preview.iter()).any(|(b, a)| (b.x < -1.0) == left && b.x.abs() > 1.0 && a.y > b.y + 0.15)
        };
        assert!(lifted(false) && lifted(true), "both ends lifted");
    }

    #[test]
    fn curve_points_can_be_moved_added_and_removed() {
        let mut e = editor();
        draw_curve(&mut e);
        e.update_curve();
        let size = e.canvas_size();
        let n = e.curve.as_ref().unwrap().points.len();
        // Drag the first control point somewhere else on the sphere.
        let p0 = e.camera.project(e.curve.as_ref().unwrap().points[0].0, size).unwrap();
        e.pointer = Some(p0);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::CurveHandle { index: 0 }));
        e.pointer_moved(p0 + Vec2::new(0.0, 40.0));
        e.pointer_up();
        let moved = e.camera.project(e.curve.as_ref().unwrap().points[0].0, size).unwrap();
        assert!(moved.distance(p0 + Vec2::new(0.0, 40.0)) < 2.0, "point follows the pointer on the surface");
        let before_rebuild = e.curve.as_ref().unwrap().preview.positions.clone();
        e.update_curve();
        assert_ne!(e.curve.as_ref().unwrap().preview.positions, before_rebuild, "preview follows the edit");

        // Click on the curve between two points: a new point there.
        let (a, b) = {
            let c = e.curve.as_ref().unwrap();
            (c.points[n - 2].0, c.points[n - 1].0)
        };
        let mid = curve_points(&e.curve.as_ref().unwrap().points, false, 0.01)
            .into_iter()
            .find(|(q, _, _, _)| {
                q.distance(a) > 0.02 && q.distance(b) > 0.02 && {
                    let t = (*q - a).dot(b - a) / (b - a).length_squared();
                    (0.3..0.7).contains(&t)
                }
            })
            .map(|(q, _, _, _)| q)
            .unwrap();
        e.pointer = e.camera.project(mid, size);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert_eq!(e.curve.as_ref().unwrap().points.len(), n + 1, "point added");

        // Alt+click a point removes it.
        let last = e.camera.project(e.curve.as_ref().unwrap().points.last().unwrap().0, size).unwrap();
        e.pointer = Some(last);
        e.modifiers.alt = true;
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        e.modifiers.alt = false;
        assert_eq!(e.curve.as_ref().unwrap().points.len(), n, "point removed");

        // Orbiting from empty space keeps the curve open; cancel leaves the
        // model as it was.
        let before = e.scene.active().mesh.positions.clone();
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(25.0, 5.0));
        e.pointer_up();
        assert!(e.curve.is_some(), "still open after orbiting");
        e.cancel_curve();
        assert!(e.curve.is_none());
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    #[test]
    fn a_new_stroke_applies_the_open_curve_and_a_model_change_drops_it() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        draw_curve(&mut e);
        e.update_curve();
        // Pressing on the model away from the curve applies it first.
        e.pointer = Some(Vec2::new(400.0, 230.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert_ne!(e.scene.active().mesh.positions, before, "the curve was applied");
        assert!(e.history.can_undo());

        // A change to the model underneath (here: inverting the mask from a
        // menu) discards an open curve without touching the sculpt.
        draw_curve(&mut e);
        e.update_curve();
        let now = e.scene.active().mesh.positions.clone();
        e.invert_mask();
        e.update_curve();
        assert!(e.curve.is_none(), "dropped: the model changed");
        assert_eq!(e.scene.active().mesh.positions, now, "the open curve left nothing behind");
        // With no curve open, Ctrl+Z undoes the applied curve as usual.
        e.undo();
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    /// A freehand stroke across the sphere, then the view turned.
    fn stroke_then_turn(e: &mut Editor) -> Vec<Vec3> {
        let before = e.scene.active().mesh.positions.clone();
        e.pointer = Some(Vec2::new(330.0, 320.0));
        e.pointer_down(PointerButton::Primary);
        for i in 1..=30 {
            e.pointer_moved(Vec2::new(330.0 + i as f32 * 3.0, 320.0 - (i as f32 * 0.2).sin() * 20.0));
        }
        e.pointer_up();
        assert_ne!(e.scene.active().mesh.positions, before, "the stroke sculpted");
        e.camera.yaw += 0.7;
        before
    }

    #[test]
    fn the_last_stroke_replays_without_undoing_and_can_stack() {
        let mut e = editor();
        e.hold_to_curve = false;
        let before = stroke_then_turn(&mut e);
        assert!(e.can_replay_last_stroke(), "a freehand stroke keeps a recipe for Replay");
        assert!(e.can_reopen_last_stroke());
        let after_first = e.scene.active().mesh.positions.clone();
        e.replay_last_stroke();
        assert_ne!(e.scene.active().mesh.positions, after_first, "Replay stamps again");
        assert!(!e.can_reopen_last_stroke(), "Replay advances history, so reopen is off");
        assert!(e.can_replay_last_stroke(), "the stored stroke stays for another Replay");
        e.replay_last_stroke();
        e.undo();
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, after_first, "two undos remove both Replays");
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before, "a third undo removes the original");
        // Dynamic detail / remesh would clear the topology match; a new stroke replaces it.
        e.camera.yaw = 0.0;
        stroke_then_turn(&mut e);
        assert!(e.can_replay_last_stroke());
        e.invert_mask();
        assert!(e.can_replay_last_stroke(), "unrelated edits still allow Replay");
        assert!(!e.can_reopen_last_stroke());
    }

    #[test]
    fn the_last_stroke_reopens_as_a_curve_curve_move_or_tube() {
        let mut e = editor();
        e.hold_to_curve = false; // works without hold-to-curve too
        // As a curve with the same brush, placed where it was drawn although
        // the view has turned since.
        let before = stroke_then_turn(&mut e);
        assert!(e.can_reopen_last_stroke());
        e.reopen_last_stroke(LastStrokeAs::Curve);
        assert_eq!(e.scene.active().mesh.positions, before, "the stroke was taken back");
        let c = e.curve.as_ref().expect("a curve");
        assert_eq!(c.kind, BrushKind::Draw);
        assert!(c.points.len() >= 3);
        // Its points are on the surface where the stroke went: the front of
        // the sphere at the old view (z > 0), not where the new view looks.
        assert!(c.points.iter().all(|(p, _)| p.z > 0.3), "{:?}", c.points.iter().map(|p| p.0).collect::<Vec<_>>());
        e.accept_curve();
        assert_ne!(e.scene.active().mesh.positions, before, "Enter applies it");
        assert!(!e.can_reopen_last_stroke(), "a curve isn't a freehand stroke");
        e.undo_scene();
        // As a Curve Move curve.
        e.camera.yaw = 0.0;
        stroke_then_turn(&mut e);
        e.reopen_last_stroke(LastStrokeAs::CurveMove);
        assert_eq!(e.curve.as_ref().map(|c| c.kind), Some(BrushKind::CurveMove));
        assert_eq!(e.brush_kind, BrushKind::CurveMove);
        e.cancel_curve();
        // As a tube, into the same piece.
        e.brush_kind = BrushKind::Draw;
        e.camera.yaw = 0.0;
        stroke_then_turn(&mut e);
        let id = e.scene.active().id;
        e.reopen_last_stroke(LastStrokeAs::Tube);
        let t = e.tube.as_ref().expect("a tube");
        assert_eq!(t.into, Some(id));
        assert!(t.points.len() >= 2);
        e.cancel_tube();
        // Only right after the stroke: anything in between stops it.
        e.camera.yaw = 0.0;
        stroke_then_turn(&mut e);
        e.invert_mask();
        assert!(!e.can_reopen_last_stroke());
        let pos = e.scene.active().mesh.positions.clone();
        e.reopen_last_stroke(LastStrokeAs::Curve);
        assert!(e.curve.is_none() && e.status.starts_with("Only the last freehand stroke"), "{}", e.status);
        assert_eq!(e.scene.active().mesh.positions, pos, "nothing changed");
    }

    #[test]
    fn holding_still_turns_a_freehand_stroke_into_a_curve() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        e.pointer = Some(Vec2::new(330.0, 320.0));
        e.pointer_down(PointerButton::Primary);
        for i in 1..=30 {
            e.pointer_moved(Vec2::new(330.0 + i as f32 * 3.0, 320.0 - (i as f32 * 0.2).sin() * 20.0));
        }
        assert_ne!(e.scene.active().mesh.positions, before, "a normal stroke while moving");
        assert!(!e.tick_hold(Instant::now()), "not still long enough yet");
        assert!(e.hold_progress(Instant::now()).is_some());

        // Held still: the stroke is taken back and becomes a curve whose end
        // follows the pointer.
        assert!(e.tick_hold(Instant::now() + HOLD_TO_CURVE * 2));
        assert_eq!(e.scene.active().mesh.positions, before, "the freehand stroke was taken back");
        assert!(!e.history.can_undo(), "and left no undo step");
        let n = e.curve.as_ref().expect("a curve").points.len();
        assert!(matches!(e.drag, Drag::CurveHandle { index } if index == n - 1));
        let end = Vec2::new(470.0, 280.0);
        e.pointer_moved(end);
        e.pointer_up();
        let size = e.canvas_size();
        let last = e.camera.project(e.curve.as_ref().unwrap().points[n - 1].0, size).unwrap();
        assert!(last.distance(end) < 2.0, "moving on drags the end");

        // From here it is a curve stroke: Enter (accept) applies it once.
        e.accept_curve();
        assert_ne!(e.scene.active().mesh.positions, before);
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    #[test]
    fn ask_first_waits_for_an_answer() {
        let draw = |e: &mut Editor| {
            e.pointer = Some(Vec2::new(340.0, 300.0));
            e.pointer_down(PointerButton::Primary);
            for i in 1..=20 {
                e.pointer_moved(Vec2::new(340.0 + i as f32 * 4.0, 300.0));
            }
            assert!(e.tick_hold(Instant::now() + HOLD_TO_CURVE * 2));
            e.pointer_up();
        };
        // Yes: the stroke is taken back and opens as a curve.
        let mut e = editor();
        e.hold_to_curve_ask = true;
        let before = e.scene.active().mesh.positions.clone();
        draw(&mut e);
        assert!(e.hold_offer.is_some() && e.curve.is_none(), "asks first");
        assert_ne!(e.scene.active().mesh.positions, before, "the stroke stays while asking");
        e.answer_hold_offer(true);
        assert!(e.curve.is_some());
        assert_eq!(e.scene.active().mesh.positions, before);
        assert!(!e.history.can_undo());

        // No: the stroke stays, as one undo step.
        let mut e = editor();
        e.hold_to_curve_ask = true;
        draw(&mut e);
        let drawn = e.scene.active().mesh.positions.clone();
        e.answer_hold_offer(false);
        assert!(e.curve.is_none() && e.hold_offer.is_none());
        assert_eq!(e.scene.active().mesh.positions, drawn);
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);

        // Ignoring it and pressing again (or Ctrl+Z) counts as no.
        let mut e = editor();
        e.hold_to_curve_ask = true;
        draw(&mut e);
        e.undo();
        assert!(e.hold_offer.is_none());
        assert_eq!(e.scene.active().mesh.positions, before, "kept, then undone");
        use crate::settings::Settings;
        assert!(
            Settings::from_text(&Settings { hold_to_curve_ask: true, ..Settings::default() }.to_text())
                .hold_to_curve_ask
        );
    }

    #[test]
    fn hold_needs_a_drawn_stroke_the_setting_and_a_curve_capable_brush() {
        // Pressing and holding without drawing anything stays a stroke.
        let mut e = editor();
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(402.0, 301.0));
        assert!(!e.tick_hold(Instant::now() + HOLD_TO_CURVE * 2));
        e.pointer_up();
        assert!(e.curve.is_none());

        let draw = |e: &mut Editor| {
            e.pointer = Some(Vec2::new(340.0, 300.0));
            e.pointer_down(PointerButton::Primary);
            for i in 1..=20 {
                e.pointer_moved(Vec2::new(340.0 + i as f32 * 4.0, 300.0));
            }
            let converted = e.tick_hold(Instant::now() + HOLD_TO_CURVE * 2);
            e.pointer_up();
            converted
        };
        // Switched off in the Stroke section.
        let mut e = editor();
        e.hold_to_curve = false;
        assert!(!draw(&mut e));
        // Moving brushes always stay freehand.
        let mut e = editor();
        e.brush_kind = BrushKind::Grab;
        assert!(!draw(&mut e));
        // Line mode has its own behaviour.
        let mut e = editor();
        e.stroke_mode = StrokeMode::Line;
        assert!(!draw(&mut e));
        // And the default: it does.
        let mut e = editor();
        assert!(draw(&mut e));
    }

    #[test]
    fn curve_points_have_their_own_size_and_strength() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        draw_curve(&mut e);
        e.update_curve();
        let even = e.curve.as_ref().unwrap().preview.positions.clone();
        // Make the last point twice as big and the first one weaker.
        {
            let c = e.curve.as_mut().unwrap();
            let last = c.points.len() - 1;
            c.weights[last] = (2.0, 1.0);
            c.weights[0] = (1.0, 0.2);
            c.selected = Some(last);
        }
        e.update_curve();
        let c = e.curve.as_ref().unwrap();
        let shaped = c.preview.positions.clone();
        let moved = |p: &[Vec3]| p.iter().zip(&before).filter(|(a, b)| a.distance(**b) > 1e-5).count();
        assert_ne!(shaped, even, "weights change the result");
        assert!(moved(&shaped) > moved(&even), "a bigger point reaches more of the surface");
        // Weights blend smoothly from point to point.
        let (a, b) = (c.weight_at(0.0), c.weight_at((c.points.len() - 1) as f32));
        assert_eq!((a, b), ((1.0, 0.2), (2.0, 1.0)));
        let mid = c.weight_at(0.5);
        assert!(mid.1 > 0.2 && mid.1 < 1.0);
        assert!(e.curve_point_radius_px(c.points.len() - 1).unwrap() > 0.0);
        // Accept still gives exactly the preview.
        e.accept_curve();
        assert_eq!(e.scene.active().mesh.positions, shaped);
    }

    #[test]
    fn ctrl_z_undoes_curve_edits_while_the_curve_is_open() {
        let mut e = editor();
        draw_curve(&mut e);
        e.update_curve();
        let original = e.curve.as_ref().unwrap().points.clone();
        // An edit (moving a point), recorded once it's done.
        e.curve.as_mut().unwrap().points[0].0 += Vec3::Y * 0.05;
        e.update_curve();
        let moved = e.curve.as_ref().unwrap().points.clone();
        // A second edit: closing it.
        e.curve.as_mut().unwrap().closed = true;
        e.update_curve();
        let revision = e.history.revision();

        e.undo();
        assert!(!e.curve.as_ref().unwrap().closed, "undid closing");
        e.undo();
        assert_eq!(e.curve.as_ref().unwrap().points, original, "undid the move");
        e.undo();
        assert!(e.status.contains("Nothing to undo"), "{}", e.status);
        assert!(e.curve.is_some(), "the curve stays open");
        e.redo();
        assert_eq!(e.curve.as_ref().unwrap().points, moved);
        assert_eq!(e.history.revision(), revision, "the document history wasn't touched");
        // Mid-drag nothing is recorded; the whole drag is one step.
        e.curve.as_mut().unwrap().ui_dragging = true;
        e.curve.as_mut().unwrap().fade_in = 0.4;
        e.update_curve();
        e.curve.as_mut().unwrap().fade_in = 0.45;
        e.update_curve();
        e.curve.as_mut().unwrap().ui_dragging = false;
        e.update_curve();
        e.undo();
        assert_eq!(e.curve.as_ref().unwrap().fade_in, e.curve_fade_in, "one step back to before the drag");
    }

    #[test]
    fn closed_curves_loop_without_fades() {
        let mut e = editor();
        draw_curve(&mut e);
        e.update_curve();
        let open = e.curve.as_ref().unwrap().preview.positions.clone();
        {
            let c = e.curve.as_mut().unwrap();
            assert!(c.points.len() >= 3);
            c.closed = true;
        }
        e.update_curve();
        let c = e.curve.as_ref().unwrap();
        assert_ne!(c.preview.positions, open, "the closing segment is applied too");
        let pts = curve_points(&c.points, true, 0.01);
        let (first, last) = (pts.first().unwrap().0, pts.last().unwrap().0);
        assert!(first.distance(last) < 1e-4, "a loop ends where it starts");
        // Two points can't make a loop; it stays open.
        let two = [(Vec3::ZERO, Vec3::Y), (Vec3::X, Vec3::Y)];
        let line = curve_points(&two, true, 0.1);
        assert!(line.last().unwrap().0.distance(Vec3::X) < 1e-4);
    }

    #[test]
    fn curve_helpers_simplify_and_fade() {
        let path: Vec<Vec2> = (0..100).map(|i| Vec2::new(i as f32, 0.0)).collect();
        assert_eq!(simplify_path(&path, 2.0, 16).len(), 2, "a straight line needs only its ends");
        let wiggly: Vec<Vec2> = (0..200).map(|i| Vec2::new(i as f32, (i as f32 * 0.3).sin() * 20.0)).collect();
        assert!(simplify_path(&wiggly, 2.0, 16).len() <= 16);
        assert_eq!(curve_fade(0.5, 0.2, 0.2), 1.0);
        assert_eq!(curve_fade(0.0, 0.2, 0.0), 0.0);
        assert_eq!(curve_fade(1.0, 0.0, 0.0), 1.0);
        assert!(curve_fade(0.1, 0.2, 0.2) > 0.0 && curve_fade(0.1, 0.2, 0.2) < 1.0);
        // The curve passes through its points.
        let pts = [(Vec3::ZERO, Vec3::Y), (Vec3::X, Vec3::Y), (Vec3::new(2.0, 1.0, 0.0), Vec3::Y)];
        let s = curve_points(&pts, false, 0.05);
        for (p, _) in pts {
            assert!(s.iter().any(|(q, _, _, _)| q.distance(p) < 1e-4));
        }
        assert_eq!(s.first().unwrap().2, 0.0);
        assert!((s.last().unwrap().2 - 1.0).abs() < 1e-6);
    }

    #[test]
    fn stabilizer_lags_behind_pointer() {
        let mut e = editor();
        e.stabilizer_pt = 50.0;
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        // Small wiggles inside the string length don't sculpt.
        let after_first = e.scene.active().mesh.positions.clone();
        e.pointer_moved(Vec2::new(420.0, 310.0));
        assert_eq!(after_first, e.scene.active().mesh.positions);
        // Moving further pulls the brush along, trailing by the string length.
        e.pointer_moved(Vec2::new(480.0, 300.0));
        assert_ne!(after_first, e.scene.active().mesh.positions);
        match &e.drag {
            Drag::Stroke { lazy: Some(b), .. } => assert!((b.distance(Vec2::new(480.0, 300.0)) - 50.0).abs() < 0.01),
            _ => panic!("expected a stabilized stroke"),
        }
        e.pointer_up();
    }

    #[test]
    fn strokes_use_independent_curves_for_the_brush_that_draws_them() {
        let mut e = editor();
        let draw_strength = [0.15, 0.5, 0.55, 0.95];
        let clay_size = [0.5, 0.05, 0.9, 0.6];
        let global_size = [0.25, 0.15, 0.7, 0.9];
        e.pressure_shape_size = global_size;
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        e.set_brush_pressure_curve(0, Some(draw_strength));
        let draw = e.new_stroke(BrushKind::Draw, false, 0.2, 0.0);
        assert_eq!(draw.settings().pressure_curves, [draw_strength, global_size]);

        e.brush_kind = BrushKind::Clay;
        e.sync_brush_look();
        assert_eq!(e.pressure_curves(BrushKind::Clay), [LINEAR_PRESSURE_SHAPE, global_size]);
        e.set_brush_pressure_curve(1, Some(clay_size));
        assert_eq!(
            e.new_stroke(BrushKind::Clay, false, 0.2, 0.0).settings().pressure_curves,
            [LINEAR_PRESSURE_SHAPE, clay_size]
        );
        assert_eq!(
            e.new_stroke(BrushKind::Draw, false, 0.2, 0.0).settings().pressure_curves,
            [draw_strength, global_size]
        );
        e.set_brush_pressure_curve(1, None);
        assert_eq!(e.pressure_curves(BrushKind::Clay)[1], global_size);

        e.settings_per_brush = false;
        assert_eq!(e.pressure_curves(BrushKind::Draw), e.global_pressure_curves());
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        e.settings_per_brush = true;
        e.set_brush_pressure_curve(0, None);
        assert_eq!(e.pressure_curves(BrushKind::Draw)[0], LINEAR_PRESSURE_SHAPE);
        assert_eq!(draw.settings().pressure_curves[0], draw_strength, "a stroke keeps the shape it began with");
    }

    #[test]
    fn a_light_pen_stroke_keeps_low_pressure_in_its_recorded_dabs() {
        let mut e = with_living();
        e.pen_seen = true;
        e.pressure_radius = true;
        e.pressure_strength = true;
        e.pressure_min = 0.05;
        e.pressure = 0.03;
        e.pointer = Some(Vec2::new(370.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(390.0, 300.0));
        e.pressure = 0.0;
        e.pointer_moved(Vec2::new(410.0, 300.0));
        e.pointer_up();
        let recipe = e.living.strokes.last().unwrap().recipe.as_ref().unwrap();
        let pressures: Vec<_> = recipe
            .events
            .iter()
            .filter_map(|event| match event {
                oxy_sculpt::RecipeEvent::Sample { sample, .. } => Some(sample.pressure),
                _ => None,
            })
            .collect();
        assert!(pressures.len() >= 3, "{pressures:?}");
        assert!(pressures.iter().all(|&p| p < 0.15), "{pressures:?}");
        assert_eq!(pressures.last().copied(), Some(0.05));
    }

    #[test]
    fn brush_pressure_overrides_survive_preference_and_preset_round_trips() {
        let mut e = editor();
        e.remember_brushes = true;
        let strength = [0.4, 0.1, 0.6, 0.9];
        let size = [0.2, 0.4, 0.65, 0.9];
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        e.set_brush_pressure_curve(0, Some(strength));
        e.brush_kind = BrushKind::Clay;
        e.sync_brush_look();
        e.set_brush_pressure_curve(1, Some(size));
        e.pressure_gamma = 1.5;
        let text = e.settings().to_text();

        let mut next = editor();
        next.apply_settings(&crate::settings::Settings::from_text(&text));
        assert_eq!(next.brush_kind, BrushKind::Clay);
        assert_eq!(next.pressure_curves(BrushKind::Clay), [LINEAR_PRESSURE_SHAPE, size]);
        assert_eq!(next.pressure_curves(BrushKind::Draw), [strength, LINEAR_PRESSURE_SHAPE]);
        assert_eq!(next.pressure_gamma, 1.5);

        let code = next.capture_preset("Soft clay").to_code();
        let preset = oxy_sculpt::BrushPreset::from_code(&code).unwrap();
        let mut other = editor();
        other.pressure_shape = strength;
        other.apply_preset(&preset);
        assert_eq!(other.pressure_curves(BrushKind::Clay), [strength, size]);
        let legacy = oxy_sculpt::BrushPreset::from_text("brush = clay\n").unwrap();
        other.apply_preset(&legacy);
        assert_eq!(other.pressure_curves(BrushKind::Clay), [strength, LINEAR_PRESSURE_SHAPE]);
    }

    #[test]
    fn two_point_pressure_shape() {
        // Straight by default: no change at all.
        for i in 0..=20 {
            let x = i as f32 / 20.0;
            assert!((shape_pressure(x, LINEAR_PRESSURE_SHAPE) - x).abs() < 1e-3, "{x}");
        }
        // An S curve: gentle at both ends, steep in the middle, never decreasing.
        let s = [0.45, 0.05, 0.55, 0.95];
        assert!(shape_pressure(0.2, s) < 0.1 && shape_pressure(0.8, s) > 0.9);
        assert!((shape_pressure(0.5, s) - 0.5).abs() < 0.02);
        let mut last = 0.0;
        for i in 0..=100 {
            let y = shape_pressure(i as f32 / 100.0, s);
            assert!(y + 1e-4 >= last && (0.0..=1.0).contains(&y));
            last = y;
        }
        // Out-of-range points are clamped, not trusted.
        assert!(shape_pressure(0.5, [9.0, -3.0, f32::NAN, 2.0]).is_finite());
        // The editor's pressure goes through it.
        let mut e = editor();
        (e.pressure, e.pressure_shape) = (0.2, s);
        assert!(e.pressure() < 0.1);
        use crate::settings::Settings;
        let back = Settings::from_text(&Settings { pressure_shape: s, ..Settings::default() }.to_text());
        assert_eq!(back.pressure_shape, s);
        assert_eq!(Settings::from_text("pressure_shape = 2, 0, 0, 1\n").pressure_shape, LINEAR_PRESSURE_SHAPE);
    }

    #[test]
    fn pressure_floor_and_full_point() {
        use super::map_pressure;
        // Defaults are a straight line.
        assert!((map_pressure(0.3, 1.0, 0.0, 1.0) - 0.3).abs() < 1e-6);
        // The lightest touch still gives the floor; pressing all the way gives 1.
        assert!((map_pressure(0.0, 1.0, 0.2, 1.0) - 0.2).abs() < 1e-6);
        assert!((map_pressure(1.0, 2.0, 0.2, 1.0) - 1.0).abs() < 1e-6);
        // Full strength already at 80 % pressure, and nothing goes past 1.
        assert!((map_pressure(0.8, 1.0, 0.0, 0.8) - 1.0).abs() < 1e-6);
        assert!((map_pressure(0.95, 1.0, 0.0, 0.8) - 1.0).abs() < 1e-6);
        assert!((map_pressure(0.4, 1.0, 0.0, 0.8) - 0.5).abs() < 1e-6);
        // Never decreasing, so a firmer press is never weaker.
        let mut last = 0.0;
        for i in 0..=100 {
            let y = map_pressure(i as f32 / 100.0, 0.6, 0.05, 0.85);
            assert!(y >= last && (0.0..=1.0).contains(&y));
            last = y;
        }
        // Out-of-range values from a settings file are clamped, not trusted.
        assert!(map_pressure(0.5, 99.0, 9.0, 0.0).is_finite());
        // The editor uses the same curve, and only reports a live pen while drawing.
        let mut e = editor();
        (e.pressure, e.pressure_gamma, e.pressure_min, e.pressure_full) = (0.4, 1.0, 0.1, 0.8);
        assert!((e.pressure() - 0.55).abs() < 1e-5);
        e.pen_seen = true;
        assert!(!e.pen_active());
    }

    #[test]
    fn pressure_curve() {
        let mut e = editor();
        e.pressure = 0.5;
        e.pressure_gamma = 1.0;
        assert!((e.pressure() - 0.5).abs() < 1e-6);
        e.pressure_gamma = 2.0;
        assert!((e.pressure() - 0.25).abs() < 1e-6);
        e.pressure_gamma = 0.5;
        assert!(e.pressure() > 0.7);
    }

    #[test]
    fn mask_group_under_pointer() {
        let mut e = editor();
        let piece = e.scene.active_mut();
        let groups =
            piece.mesh.triangles.iter().map(|t| u32::from(piece.mesh.positions[t[0] as usize].x > 0.0)).collect();
        piece.mesh.set_groups(groups);
        e.pointer = Some(Vec2::new(500.0, 300.0)); // right side of the sphere: x > 0
        e.mask_group_under_pointer();
        let m = &e.scene.active().mesh;
        assert!(m.positions.iter().zip(&m.mask).all(|(p, &k)| if p.x > 0.2 {
            k == 1.0
        } else if p.x < -0.2 {
            k == 0.0
        } else {
            true
        }));
    }

    #[test]
    fn imported_alphas_are_shared_persistent_and_kept_in_the_importing_project() {
        let dir = std::env::temp_dir().join(format!("oxy-alpha-library-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("Spots.png");
        let library = dir.join("library");
        let pixels = (0..256u16).map(|i| 16380 + i).collect::<Vec<_>>();
        let alpha = Alpha::from_luma16("Spots", 16, 16, &pixels).unwrap();
        crate::support::write_alpha_png(&alpha, &src).unwrap();

        let mut e = editor();
        let target = e.documents[0].id;
        let other = e.add_tab("empty");
        e.open_alpha_library(library.clone());
        let result = crate::alpha_library::import(&src, e.alpha_dir.as_deref()).unwrap();
        assert!(result.library_error.is_none());
        e.finish_alpha_import(target, result);
        let imported = &e.documents[0];
        assert_eq!(imported.alphas[imported.alpha.unwrap()].name, "Spots");
        assert!(imported.is_dirty());
        assert_eq!(Editor::doc_saved_alphas(imported)[0].data, pixels);
        assert!(e.alpha.is_none(), "the dialog belongs to the tab that opened it");
        assert_eq!(e.alphas.last().unwrap().name, "Spots");
        assert!(e.doc_scene_data(other).alphas.is_empty(), "unrelated projects stay small");
        assert!(!e.is_modified());

        let future = e.add_tab("empty");
        assert!(Arc::ptr_eq(e.alphas.last().unwrap(), e.documents[0].alphas.last().unwrap()));
        assert!(e.doc_scene_data(future).alphas.is_empty());

        let duplicate = crate::alpha_library::import(&src, Some(&library)).unwrap();
        assert_eq!(duplicate.alpha.name, "Spots 2");
        std::fs::remove_file(&src).unwrap();
        let mut next = editor();
        next.open_alpha_library(library);
        let library = &next.alphas[BuiltinAlpha::ALL.len()..];
        assert_eq!(library.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Spots", "Spots 2"]);
        assert_eq!(library[0].data, alpha.data);
        let saved = e.doc_scene_data(0).alphas;
        next.adopt_alphas(saved);
        assert_eq!(next.alphas.len(), BuiltinAlpha::ALL.len() + 2, "the embedded copy is deduplicated");
        assert_eq!(next.doc_scene_data(0).alphas.len(), 1);
        assert!(!next.is_modified());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn alpha_import_with_an_unwritable_library_still_loads_into_the_project() {
        let dir = std::env::temp_dir().join(format!("oxy-alpha-import-fallback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("Spots.png");
        let alpha = Alpha::from_luma("Spots", 16, 16, &[200; 256]).unwrap();
        crate::support::write_alpha_png(&alpha, &src).unwrap();
        let mut e = editor();
        let doc_id = e.documents[0].id;
        // A file in place of the directory makes creation fail on any platform.
        let result = crate::alpha_library::import(&src, Some(&src)).unwrap();
        assert!(result.library_error.is_some());
        e.finish_alpha_import(doc_id, result);
        assert!(e.is_modified());
        assert_eq!(e.alphas[e.alpha.unwrap()].name, "Spots");
        assert!(e.status.contains("Could not save it to the alpha library"));
        assert!(e.alpha_library.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn multires_levels_keep_detail_and_undo() {
        let mut e = editor();
        // Triangle (Loop) levels; quad levels are covered below.
        e.subdivision_scheme = oxy_mesh::multires::Scheme::Loop;
        let base_tris = e.scene.active().mesh.triangle_count();
        let level_order = |m: &Mesh| {
            let mut out = vec![Vec3::ZERO; m.vertex_count()];
            for (v, &src) in m.source_vertices().iter().enumerate() {
                out[src as usize] = m.positions[v];
            }
            out
        };
        let base_verts = level_order(&e.scene.active().mesh);
        e.add_level();
        e.add_level();
        assert_eq!(e.multires_level(), Some((2, 3)));
        assert_eq!(e.scene.active().mesh.triangle_count(), base_tris * 16);

        // Sculpt at the top level.
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(430.0, 300.0));
        e.pointer_up();
        let sculpted = level_order(&e.scene.active().mesh);

        // Down to the base and back up: the sculpted detail is still there.
        e.step_level(-1);
        e.step_level(-1);
        assert_eq!(e.multires_level(), Some((0, 3)));
        assert_eq!(e.scene.active().mesh.triangle_count(), base_tris);
        // Verify strokes were propagated down to the base level:
        let base_sculpted = level_order(&e.scene.active().mesh);
        let base_moved = base_sculpted.iter().zip(&base_verts).any(|(a, b)| a.distance(*b) > 0.01);
        assert!(base_moved, "strokes propagated down to base level instead of disappearing");
        e.step_level(1);
        e.step_level(1);
        let back = level_order(&e.scene.active().mesh);
        assert_eq!(back.len(), sculpted.len());
        let max_err = sculpted.iter().zip(&back).map(|(a, b)| a.distance(*b)).fold(0.0, f32::max);
        assert!(max_err < 1e-4, "detail lost: {max_err}");

        // Undo walks back through the level switches.
        e.undo();
        assert_eq!(e.multires_level(), Some((1, 3)));
        e.undo();
        assert_eq!(e.multires_level(), Some((0, 3)));
    }

    #[test]
    fn quad_levels_stay_quads_and_save() {
        use oxy_mesh::multires::Scheme;
        let mut e = editor();
        e.add_primitive("cube");
        wait_job(&mut e);
        let base = e.scene.active().mesh.quad_and_triangle_counts();
        assert!(base.0 > 0 && base.1 == 0, "the cube is quads: {base:?}");
        assert_eq!(e.level_scheme(), Scheme::CatmullClark, "quads by default");
        e.add_level();
        wait_job(&mut e);
        e.add_level();
        wait_job(&mut e);
        assert_eq!(e.scene.active().mesh.quad_and_triangle_counts(), (base.0 * 16, 0), "every level is quads");
        assert_eq!(e.level_scheme(), Scheme::CatmullClark);
        // Choosing triangles now doesn't change a piece that has levels.
        e.subdivision_scheme = Scheme::Loop;
        assert_eq!(e.level_scheme(), Scheme::CatmullClark);
        e.step_level(-1);
        wait_job(&mut e);
        assert_eq!(e.scene.active().mesh.quad_and_triangle_counts(), (base.0 * 4, 0));
        // Saved and opened again: still quad levels.
        let bytes = oxy_doc::format::encode(&e.scene_data());
        let mut f = editor();
        f.replace_document(Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap(), None);
        let i = f.scene.pieces.iter().position(|p| p.multires.is_some()).unwrap();
        f.scene.set_active(i);
        assert_eq!(f.level_scheme(), Scheme::CatmullClark);
        assert_eq!(f.multires_level(), Some((1, 3)));
        f.step_level(1);
        wait_job(&mut f);
        assert_eq!(f.scene.active().mesh.quad_and_triangle_counts(), (base.0 * 16, 0));
    }

    #[test]
    fn subdivision_uv_islands_survive_switching_save_and_export() {
        let dir = std::env::temp_dir().join(format!("oxy-multires-uv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("seam.obj");
        std::fs::write(
            &source,
            "v 0 0 0\nv 1 0 0\nv 2 0 0\nv 0 1 0\nv 1 1 0\nv 2 1 0\n             vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvt 2 0\nvt 3 0\nvt 3 1\nvt 2 1\n             f 1/1 2/2 5/3 4/4\nf 2/5 3/6 6/7 5/8\n",
        )
        .unwrap();
        let mut e = editor();
        e.scene = Scene::empty();
        e.open(&source);
        let base = e.scene.active().mesh.uvs().to_vec();
        assert_eq!(base.len(), 4);
        e.add_level();
        e.add_level();
        let mesh = &e.scene.active().mesh;
        assert_eq!(mesh.uvs().len(), 64);
        assert_eq!(mesh.uvs().iter().filter(|t| t.iter().all(|uv| uv.x <= 1.0)).count(), 32);
        assert_eq!(mesh.uvs().iter().filter(|t| t.iter().all(|uv| uv.x >= 2.0)).count(), 32);

        let project = dir.join("seam.oxb");
        assert!(e.save(&project));
        let mut old_reader = std::fs::read(&project).unwrap();
        let section = old_reader.windows(4).position(|tag| tag == b"MRUV").unwrap();
        old_reader[section..section + 4].copy_from_slice(b"ZZZZ");
        assert_eq!(oxy_doc::format::decode(&old_reader).unwrap().pieces[0].mesh.uv.len(), 64);
        let mut reopened = editor();
        reopened.open(&project);
        assert_eq!(reopened.multires_level(), Some((2, 3)));
        assert_eq!(reopened.scene.active().mesh.uvs().len(), 64);
        reopened.step_level(-2);
        let mut base_reopened = reopened.scene.active().mesh.uvs().to_vec();
        // Mesh chunking can reorder triangles on load.
        let uv_key = |triangle: &[oxy_mesh::Vec2; 3]| triangle.map(|uv| [uv.x.to_bits(), uv.y.to_bits()]);
        base_reopened.sort_unstable_by_key(uv_key);
        let mut expected = base;
        expected.sort_unstable_by_key(uv_key);
        assert_eq!(base_reopened, expected);
        reopened.step_level(2);
        for (extension, level) in [("obj", 2), ("glb", 1)] {
            if level == 1 {
                reopened.step_level(-1);
            }
            let path = dir.join(format!("reopened.{extension}"));
            reopened.export(&path);
            let exported = oxy_io::import(&path).unwrap();
            assert_eq!(exported.uvs().len(), if level == 2 { 64 } else { 16 });
            assert!(exported.uvs().iter().any(|t| t.iter().any(|uv| uv.x == 3.0)));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn levels_and_subdivide_without_smoothing_keep_the_shape() {
        use oxy_mesh::multires::Scheme;
        let corners = |e: &Editor| {
            let b = e.scene.active().mesh.bounds();
            (b.max - b.min, e.scene.active().mesh.positions.iter().map(|p| p.length()).fold(0.0, f32::max))
        };
        for scheme in [Scheme::CatmullClark, Scheme::Loop] {
            let mut e = editor();
            e.add_primitive("cube");
            wait_job(&mut e);
            e.subdivision_scheme = scheme;
            let before = corners(&e);
            // A level without smoothing: same box, corners where they were.
            e.subdivision_smooth = false;
            e.add_level();
            wait_job(&mut e);
            assert!(
                e.history.undo_labels().any(|l| l.contains("not smoothed")),
                "{:?}",
                e.history.undo_labels().collect::<Vec<_>>()
            );
            let after = corners(&e);
            assert!((after.0 - before.0).abs().max_element() < 1e-5, "{scheme:?}: {before:?} vs {after:?}");
            assert!((after.1 - before.1).abs() < 1e-5, "{scheme:?}: the corners stay");
            // A smoothed level on top rounds it off.
            e.subdivision_smooth = true;
            e.add_level();
            wait_job(&mut e);
            assert!(corners(&e).1 < before.1 - 1e-3, "{scheme:?}");
            // Saved and opened again, each level keeps how it was made: going
            // down to level 2 and back gives the same points.
            let bytes = oxy_doc::format::encode(&e.scene_data());
            assert_eq!(bytes.windows(4).filter(|w| w == b"MRLN").count(), 1);
            let mut f = editor();
            f.replace_document(Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap(), None);
            let i = f.scene.pieces.iter().position(|p| p.multires.is_some()).unwrap();
            f.scene.set_active(i);
            assert_eq!(f.scene.active().multires.as_ref().unwrap().level_smooth(), vec![true, false, true]);
            // Subdivide (single mesh) without smoothing keeps the box too.
            let mut g = editor();
            g.add_primitive("cube");
            wait_job(&mut g);
            g.subdivision_scheme = scheme;
            let before = corners(&g);
            g.subdivide(false);
            let after = corners(&g);
            assert!((after.0 - before.0).abs().max_element() < 1e-5 && (after.1 - before.1).abs() < 1e-5);
            if scheme == Scheme::CatmullClark {
                let (q, t) = g.scene.active().mesh.quad_and_triangle_counts();
                assert!(q > 0 && t == 0, "flat quads stay quads");
            }
        }
    }

    #[test]
    fn poly_edit_creases_carry_into_quad_levels() {
        use oxy_mesh::retopo::{Cage, Face};
        // A unit cube made of polygons, as Poly Edit keeps it.
        let cube = |crease: bool| {
            let p = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
            let positions = vec![
                p(-0.5, -0.5, -0.5),
                p(0.5, -0.5, -0.5),
                p(0.5, 0.5, -0.5),
                p(-0.5, 0.5, -0.5),
                p(-0.5, -0.5, 0.5),
                p(0.5, -0.5, 0.5),
                p(0.5, 0.5, 0.5),
                p(-0.5, 0.5, 0.5),
            ];
            let quads = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [2, 3, 7, 6], [1, 2, 6, 5], [0, 4, 7, 3]];
            let faces = quads.iter().map(|k| Face::with_group(k.to_vec(), 0)).collect();
            let mut cage = Cage { positions, faces, ..Default::default() };
            let mesh = cage.build_mesh().unwrap();
            if crease {
                let edges: Vec<[u32; 2]> = cage
                    .faces
                    .iter()
                    .flat_map(|f| (0..4).map(|i| [f.corners[i], f.corners[(i + 1) % 4]]).collect::<Vec<_>>())
                    .collect();
                for [a, b] in edges {
                    cage.set_crease(a, b, 1.0);
                }
            }
            let mut e = editor();
            let mut piece = Piece::new("Box", mesh);
            piece.cage = Some(cage);
            e.scene = Scene::new(piece);
            e
        };
        // Fully creased: two levels keep it a unit box.
        let mut e = cube(true);
        e.add_level();
        wait_job(&mut e);
        e.add_level();
        wait_job(&mut e);
        let size = {
            let b = e.scene.active().mesh.bounds();
            b.max - b.min
        };
        assert!((size - Vec3::ONE).abs().max_element() < 1e-4, "{size}");
        let corner = |e: &Editor| e.scene.active().mesh.positions.iter().map(|p| p.length()).fold(0.0, f32::max);
        assert!((corner(&e) - 0.75f32.sqrt()).abs() < 1e-4, "the corners stay");
        // Smooth: the corners round off.
        let mut g = cube(false);
        g.add_level();
        wait_job(&mut g);
        assert!(corner(&g) < 0.8, "{}", corner(&g));
    }

    #[test]
    fn low_level_edit_moves_high_level_detail() {
        let mut e = editor();
        e.add_level();
        // Sculpt detail at level 2, then inflate at level 1 and come back.
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        e.step_level(-1);
        e.brush_kind = BrushKind::Inflate;
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        let before = e.scene.active().mesh.bounds().max;
        e.step_level(1);
        assert!(e.scene.active().mesh.bounds().max.z >= before.z - 0.01, "top level follows the base edit");
    }

    #[test]
    fn topology_ops_remove_levels_and_undo_restores_them() {
        let mut e = editor();
        e.add_level();
        assert!(e.multires_level().is_some());
        e.subdivide(true);
        assert!(e.multires_level().is_none(), "single-mesh subdivide removes levels");
        e.undo();
        assert_eq!(e.multires_level(), Some((1, 2)));
        assert!(e.scene.active().multires.as_ref().unwrap().is_bound_to(&e.scene.active().mesh));
    }

    #[test]
    fn delete_higher_and_lower_levels() {
        let mut e = editor();
        e.add_level();
        e.add_level();
        e.step_level(-1);
        e.delete_higher_levels();
        assert_eq!(e.multires_level(), Some((1, 2)));
        e.delete_lower_levels();
        assert_eq!(e.multires_level(), None, "a single remaining level means no stack");
        e.undo();
        assert_eq!(e.multires_level(), Some((1, 2)));
    }

    #[test]
    fn rebuild_lower_level_under_a_kept_quad_level() {
        use oxy_mesh::retopo::{Cage, Face};
        let p = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
        let positions = vec![
            p(-0.5, -0.5, -0.5),
            p(0.5, -0.5, -0.5),
            p(0.5, 0.5, -0.5),
            p(-0.5, 0.5, -0.5),
            p(-0.5, -0.5, 0.5),
            p(0.5, -0.5, 0.5),
            p(0.5, 0.5, 0.5),
            p(-0.5, 0.5, 0.5),
        ];
        let faces = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [2, 3, 7, 6], [1, 2, 6, 5], [0, 4, 7, 3]]
            .into_iter()
            .map(|k| Face::new(k.to_vec()))
            .collect();
        let mut cage = Cage { positions, faces, ..Default::default() };
        let mesh = cage.build_mesh().unwrap();
        let mut e = editor();
        e.scene = Scene::new(Piece::new("Box", mesh));
        e.subdivision_scheme = oxy_mesh::multires::Scheme::CatmullClark;
        e.add_level();
        e.add_level();
        assert_eq!(e.multires_level(), Some((2, 3)));
        e.keep_level_only();
        assert!(e.multires_level().is_none());
        assert!(e.can_rebuild_lower_level());
        let mut fine = e.scene.active().mesh.positions.clone();
        fine.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z)));
        e.rebuild_lower_level();
        assert_eq!(e.multires_level(), Some((1, 2)), "{}", e.status);
        e.step_level(-1);
        assert_eq!(e.multires_level(), Some((0, 2)));

        // The denser hidden level determines whether recovery needs a worker.
        e.level_job_triangles = 100;
        assert!(e.can_rebuild_lower_level());
        e.rebuild_lower_level();
        assert!(e.job.is_some());
        assert_eq!(e.multires_level(), Some((0, 2)));
        wait_job(&mut e);
        assert_eq!(e.multires_level(), Some((1, 3)), "{}", e.status);
        e.rebuild_lower_level();
        wait_job(&mut e);
        assert_eq!(e.multires_level(), Some((1, 3)));
        assert!(e.status.contains("connectivity"), "{}", e.status);
        e.undo();
        assert_eq!(e.multires_level(), Some((0, 2)));
        e.redo();
        assert_eq!(e.multires_level(), Some((1, 3)));

        let dir = std::env::temp_dir().join(format!("oxy-rebuild-levels-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(e.save(&dir.join("levels")));
        let mut reopened = editor();
        reopened.open(&dir.join("levels.oxb"));
        assert_eq!(reopened.multires_level(), Some((1, 3)), "{}", reopened.status);
        reopened.step_level(1);
        let mut actual = reopened.scene.active().mesh.positions.clone();
        actual.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z)));
        assert_eq!(actual, fine);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn levels_are_saved_and_reopened() {
        let dir = std::env::temp_dir().join(format!("oxy-mr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = editor();
        e.add_level();
        e.add_level();
        e.step_level(-1);
        assert!(e.save(&dir.join("levels")));
        let mut f = editor();
        f.open(&dir.join("levels.oxb"));
        assert_eq!(f.multires_level(), Some((1, 3)));
        f.step_level(1);
        assert_eq!(f.multires_level(), Some((2, 3)));
        std::fs::remove_dir_all(dir).ok();
    }

    /// A document as OxyCharacter writes it: `OxyCharacter Body` in a
    /// project file, with or without the `.oxylink.json` sidecar.
    fn oxycharacter_doc(name: &str, sidecar: bool) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("oxy-link-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("character-1762500000.oxb");
        let scene = Scene::new(Piece::new(LINK_BODY_NAME, primitives::icosphere(3, 1.0)));
        format::save(&scene.to_data(), &path).unwrap();
        if sidecar {
            std::fs::write(Link::sidecar_for(&path), b"{\"opaque\": [1, 2, 3]}\n").unwrap();
        }
        (dir, path)
    }

    #[test]
    fn oxb_on_the_command_line_opens_as_a_project_and_detects_the_link() {
        let (dir, path) = oxycharacter_doc("detect", true);
        let mut e = editor();
        e.open(&path);
        assert_eq!(e.scene.pieces.len(), 1, "opened as the project, not imported next to the sphere");
        assert_eq!(e.scene.active().name, LINK_BODY_NAME);
        let link = e.link.as_ref().expect("linked: the sidecar exists");
        assert_eq!(link.body, Some(e.scene.active().id));
        assert!(e.send_back_available());
        assert_eq!(Link::sidecar_for(Path::new("/a/b.oxb")), Path::new("/a/b.oxb.oxylink.json"));
        // No sidecar, no link; a new document drops it.
        let (dir2, plain) = oxycharacter_doc("plain", false);
        e.open(&plain);
        assert!(e.link.is_none() && !e.send_back_available());
        e.open(&path);
        e.perform(Pending::New("sphere"));
        assert!(e.link.is_none());
        std::fs::remove_dir_all(dir).ok();
        std::fs::remove_dir_all(dir2).ok();
    }

    #[test]
    fn send_back_writes_the_original_even_after_save_as_which_copies_the_sidecar() {
        let (dir, path) = oxycharacter_doc("send", true);
        let sidecar = Link::sidecar_for(&path);
        let sidecar_bytes = std::fs::read(&sidecar).unwrap();
        let mut e = editor();
        e.open(&path);

        // Save As elsewhere: the sidecar goes along, byte for byte, and the
        // original stays where it was.
        let copy = dir.join("my sculpt.oxb");
        assert!(e.save(&copy));
        assert_eq!(std::fs::read(Link::sidecar_for(&copy)).unwrap(), sidecar_bytes);
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_bytes, "never touched");
        assert!(e.send_back_available(), "still offered: the original exists");

        // Sculpt, then send back: the original file gets the change, the
        // document keeps its Save As name, and a toast confirms it.
        let moved: Vec<u32> = vec![0];
        {
            let m = &mut e.scene.active_mut().mesh;
            m.positions[0] += Vec3::Y * 0.25;
            m.update_after_move(&moved);
        }
        let expected = e.scene.active().mesh.positions[0];
        e.send_back();
        let sent = format::load(&path).unwrap();
        let sent_piece = sent.pieces[0].clone().into_piece();
        assert!(sent_piece.mesh.positions.contains(&expected), "{}", e.status);
        assert_eq!(sent.pieces[0].name, LINK_BODY_NAME);
        assert!(sent.pieces[0].vertex_map.is_some(), "topology unchanged: VMAP written");
        assert_eq!(e.path.as_deref(), Some(copy.as_path()));
        assert!(e.toast.as_ref().is_some_and(|t| t.text.starts_with("Sent to OxyCharacter")));
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_bytes);

        // Ctrl+S on the copy keeps working and keeps its sidecar.
        assert!(e.save(&copy));
        assert!(Link::sidecar_for(&copy).is_file());

        // Once the original is gone there is nothing to send back to.
        std::fs::remove_file(&path).unwrap();
        assert!(!e.send_back_available());
        e.send_back();
        assert!(!path.exists(), "doesn't recreate a file OxyCharacter stopped watching");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn topology_hint_fires_once_on_remesh_but_not_for_sculpting_or_levels() {
        let (dir, path) = oxycharacter_doc("hint", true);
        let mut e = editor();
        e.open(&path);
        // Sculpting and subdivision levels keep the morph.
        {
            let m = &mut e.scene.active_mut().mesh;
            m.positions[3] += Vec3::X * 0.1;
            m.update_after_move(&[3]);
        }
        e.check_link_topology();
        e.add_level();
        wait_job(&mut e);
        e.check_link_topology();
        assert!(e.toast.is_none(), "no hint for strokes or levels");
        e.undo();
        e.check_link_topology();
        assert!(e.toast.is_none());

        // A voxel remesh does change it: hint, once.
        e.remesh_resolution = 32;
        e.remesh_active();
        wait_job(&mut e);
        e.check_link_topology();
        let hint = e.toast.take().expect("hint after remesh");
        assert_eq!(hint.text, LINK_TOPOLOGY_HINT);
        assert!(hint.long);
        e.undo();
        e.remesh_active();
        wait_job(&mut e);
        e.check_link_topology();
        assert!(e.toast.is_none(), "only once per document");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn human_base_meshes_open_with_their_face_groups() {
        let mut e = editor();
        for (which, name) in [("human_female", "Human (female)"), ("human_male", "Human (male)")] {
            e.perform(Pending::New(which));
            let p = e.scene.active();
            assert_eq!(p.name, name);
            let m = &p.mesh;
            assert_eq!(m.vertex_count(), 10582);
            assert_eq!(m.quad_and_triangle_counts(), (10570, 20), "quads stay quads");
            let mut groups = m.groups().to_vec();
            groups.sort_unstable();
            groups.dedup();
            assert_eq!(groups.len(), 102, "the bundle's face sets");
            // Standing on the floor, Y up, about life size.
            let b = m.bounds();
            assert!(b.min.y.abs() < 0.01 && (1.6..1.7).contains(&b.max.y), "{b:?}");
            assert!((b.min.x + b.max.x).abs() < 1e-3, "centred on X (symmetry works)");
        }
        // And as an extra piece.
        e.add_primitive("human_female");
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn inserting_a_primitive_keeps_a_pivot_that_doesnt_follow_the_mask() {
        let mut e = editor();
        e.symmetry = Symmetry::default();
        e.gizmo = Some(GizmoMode::Move);
        // Off: the pivot found once stays, even though Insert Primitive
        // masks everything that was there before.
        e.set_gizmo_pivot_follows(false);
        let kept = e.gizmo_base_pivot().unwrap();
        e.commit_inserted_primitive(Vec3::new(1.0, 0.0, 0.0), Vec3::X, 0.3, oxy_sculpt::InsertShape::Cube);
        assert!(e.status.starts_with("Inserted"), "{}", e.status);
        assert_eq!(e.gizmo_base_pivot().unwrap(), kept, "the pivot stays put");
        // Following: it moves to what can move now, the inserted shape.
        e.undo();
        e.set_gizmo_pivot_follows(true);
        let before = e.gizmo_base_pivot().unwrap();
        e.commit_inserted_primitive(Vec3::new(1.0, 0.0, 0.0), Vec3::X, 0.3, oxy_sculpt::InsertShape::Cube);
        let after = e.gizmo_base_pivot().unwrap();
        assert!(after.x > before.x + 0.3, "follows the new mask: {before} -> {after}");
    }

    #[test]
    fn the_quad_and_uv_spheres_can_be_inserted() {
        let mut e = editor();
        e.symmetry = Symmetry::default();
        for shape in [oxy_sculpt::InsertShape::QuadSphere, oxy_sculpt::InsertShape::UvSphere] {
            let before = e.scene.active().mesh.triangle_count();
            let quads = e.scene.active().mesh.quad_count();
            e.commit_inserted_primitive(Vec3::new(0.0, 1.0, 0.0), Vec3::Y, 0.2, shape);
            let m = &e.scene.active().mesh;
            assert!(m.triangle_count() > before, "{shape:?} inserted");
            assert!(m.quad_count() > quads + 100, "{shape:?} comes in as quads");
            assert_eq!(e.history.undo_labels().last(), Some(format!("Insert {}", shape.label()).as_str()));
        }
    }

    #[test]
    fn gizmo_pivot_can_stay_put_when_the_mask_changes() {
        let mut e = editor();
        e.gizmo = Some(GizmoMode::Move);
        let mask_x_above = |e: &mut Editor, x: f32| {
            let piece = e.scene.active_mut();
            let mut d = piece.mesh.to_data();
            d.mask = d.positions.iter().map(|p| if p.x > x { 1.0 } else { 0.0 }).collect();
            piece.mesh = Mesh::from_data(d);
            // A mask edit is a new history step, which drops the cached pivot.
            e.gizmo_pivot = None;
        };
        // Following (the default): the pivot moves to the new mask edge.
        assert!(e.gizmo_pivot_follows);
        mask_x_above(&mut e, 0.0);
        let a = e.gizmo_base_pivot().unwrap();
        mask_x_above(&mut e, -0.5);
        let b = e.gizmo_base_pivot().unwrap();
        assert!((a.x - b.x).abs() > 0.15, "followed the mask: {a} -> {b}");
        // Off: it stays where it was found, however the mask changes.
        e.set_gizmo_pivot_follows(false);
        let kept = e.gizmo_base_pivot().unwrap();
        mask_x_above(&mut e, 0.5);
        assert_eq!(e.gizmo_base_pivot().unwrap(), kept);
        e.clear_mask();
        assert_eq!(e.gizmo_base_pivot().unwrap(), kept);
        // Picking "Mask edge / centre" in the Pivot menu finds it again, now.
        e.set_gizmo_pivot(crate::gizmo_ops::PivotChoice::Auto);
        let again = e.gizmo_base_pivot().unwrap();
        assert!(again.distance(kept) > 0.1, "re-found at the centre: {kept} -> {again}");
        // Another piece gets its own pivot.
        e.add_primitive("torus");
        let other = e.gizmo_base_pivot().unwrap();
        assert!(other.distance(again) > 1e-3 || e.scene.active().mesh.bounds().center().distance(other) < 0.2);
        // On again: following resumes.
        e.set_gizmo_pivot_follows(true);
        assert!(e.custom_gizmo_pivot.is_none());
    }

    #[test]
    fn remesh_shell_is_an_option_with_a_thickness() {
        let mut e = editor();
        e.replace_document(Scene::new(Piece::new("Sheet", primitives::plane(8, 2.0))), None);
        e.remesh_resolution = 48;
        // Off (the default): an open sheet has nothing to fill, and says so.
        assert!(!e.remesh_shell);
        e.remesh_active();
        wait_job(&mut e);
        assert!(e.status.contains("Shell"), "{}", e.status);
        assert_eq!(e.scene.active().mesh.triangle_count(), primitives::plane(8, 2.0).triangle_count());
        // On: a wall of the thickness set, here all on the front side.
        e.remesh_shell = true;
        e.remesh_shell_thickness = 0.2;
        e.remesh_shell_side = oxy_topo::ShellSide::Outward;
        e.remesh_active();
        wait_job(&mut e);
        let b = e.scene.active().mesh.bounds();
        assert!((b.extent().y - 0.2).abs() < 0.08 && b.min.y > -0.06, "{:?} {}", b, e.status);
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), primitives::plane(8, 2.0).triangle_count());
    }

    #[test]
    fn remesh_and_merge_run_in_background_and_undo() {
        let mut e = editor();
        e.remesh_resolution = 32;
        e.remesh_active();
        wait_job(&mut e);
        assert!(e.status.starts_with("Remesh"), "{}", e.status);
        e.add_primitive("sphere");
        e.scene.active_mut().mesh = {
            let mut d = primitives::icosphere(3, 1.0).to_data();
            d.positions.iter_mut().for_each(|p| *p += Vec3::X);
            Mesh::from_data(d)
        };
        e.merge_visible();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 1, "{}", e.status);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn remesh_preserve_volume_option() {
        let mut e = editor();
        e.remesh_resolution = 32;
        let orig_vol = e.scene.active().mesh.signed_volume();
        e.remesh_preserve_volume = true;
        e.remesh_active();
        wait_job(&mut e);
        let preserved_vol = e.scene.active().mesh.signed_volume();
        let diff = (preserved_vol - orig_vol).abs() / orig_vol;
        assert!(diff < 0.005, "remesh with preserve_volume should keep volume within 0.5%: diff={diff}");
    }

    #[test]
    fn decimate_job() {
        let mut e = editor();
        let n = e.scene.active().mesh.triangle_count();
        e.decimate_percent = 25.0;
        e.decimate_active();
        wait_job(&mut e);
        assert!(e.scene.active().mesh.triangle_count() < n / 2);
    }

    #[test]
    fn save_and_reopen_project() {
        let dir = std::env::temp_dir().join(format!("oxy-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = editor();
        e.add_primitive("cube");
        assert!(e.is_modified());
        assert!(e.save(&dir.join("test")));
        assert!(!e.is_modified());
        assert!(e.title().starts_with("test.oxb"));

        let mut f = editor();
        f.open(&dir.join("test.oxb"));
        assert_eq!(f.scene.pieces.len(), 2);
        assert_eq!(f.scene.pieces[1].name, "Cube");
        assert!(!f.history.can_undo());

        // Unsaved changes require confirmation before opening another file.
        f.add_primitive("plane");
        f.open(&dir.join("test.oxb"));
        assert!(matches!(f.pending, Some(Pending::OpenProject(_))));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn carve_toggle_flips_brush_direction() {
        let mut e = Editor::default();
        assert_eq!(e.effective_brush(), (BrushKind::Draw, false));
        e.carve = true;
        assert_eq!(e.effective_brush(), (BrushKind::Draw, true));
        // Alt flips it back while held; Ctrl (mask) and Shift (smooth) ignore it.
        e.modifiers.alt = true;
        assert_eq!(e.effective_brush(), (BrushKind::Draw, false));
        e.modifiers = Modifiers { ctrl: true, ..Default::default() };
        assert_eq!(e.effective_brush(), (BrushKind::Mask, false));
        e.modifiers = Modifiers { shift: true, ..Default::default() };
        assert_eq!(e.effective_brush(), (BrushKind::Smooth, false));
    }

    #[test]
    fn gizmo_views_from_each_axis() {
        let mut e = Editor::default();
        for axis in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z] {
            e.view_from_axis(axis);
            // The camera sits on the side the axis points to, looking back at the model.
            assert!((-e.camera.forward()).dot(axis) > 0.99, "{axis:?}: forward {:?}", e.camera.forward());
        }
    }

    #[test]
    fn touch_toggles_act_like_modifier_keys() {
        let mut e = Editor::default();
        e.touch_modifiers.shift = true;
        assert_eq!(e.effective_brush(), (BrushKind::Smooth, false));
        e.touch_modifiers = Modifiers { ctrl: true, ..Default::default() };
        assert_eq!(e.effective_brush(), (BrushKind::Mask, false));
        e.touch_modifiers = Modifiers { alt: true, ..Default::default() };
        assert_eq!(e.effective_brush(), (BrushKind::Draw, true));
        // Keyboard and touch combine.
        e.modifiers.ctrl = true;
        assert_eq!(e.effective_brush(), (BrushKind::Mask, true));
    }

    #[test]
    fn surface_cursor_is_optional_and_steady_on_bumps() {
        let mut e = editor();
        assert!(!e.surface_cursor, "the ring lies flat on the screen until asked");
        assert!(e.cursor_plane(Vec2::new(400.0, 300.0), 40.0).is_none());

        e.surface_cursor = true;
        let front = e.cursor_plane(Vec2::new(400.0, 300.0), 40.0).expect("the sphere fills the view");
        assert!(front.normal.dot(-e.camera.forward()) > 0.8, "faces the camera: {}", front.normal);
        assert!(front.radius > 0.0);

        let mut data = primitives::plane(48, 2.0).to_data();
        for p in &mut data.positions {
            p.y += (p.x * 80.0).sin() * (p.z * 80.0).cos() * 0.05;
        }
        e.scene = Scene::new(Piece::new("Plane", Mesh::from_data(data)));
        e.camera.snap(0.0, 1.55);
        e.frame();
        let a = e.cursor_plane(Vec2::new(400.0, 300.0), 60.0).expect("the plane");
        let b = e.cursor_plane(Vec2::new(403.0, 302.0), 60.0).expect("still on the plane");
        assert!(a.normal.dot(b.normal) > 0.995, "cursor normal twitched: {} vs {}", a.normal, b.normal);
        assert!(a.normal.dot(Vec3::Y) > 0.9, "averaged normal left the bumps: {}", a.normal);
        assert!(e.cursor_plane(Vec2::new(2.0, 2.0), 40.0).is_none(), "off the model");
        let back = e.cursor_plane(Vec2::new(400.0, 300.0), 60.0).expect("back on the plane");
        assert!(back.normal.dot(Vec3::Y) > 0.9, "stale normal after a miss: {}", back.normal);
    }

    #[test]
    fn cursor_normal_eases_instead_of_snapping_to_noise() {
        let still = ease_cursor_normal(Vec3::Y, Vec3::ZERO, Vec3::X, Vec3::X * 0.001, 1.0);
        assert!(still.dot(Vec3::Y) > 0.99, "a tiny step kept a wild normal: {still}");
        let turned = ease_cursor_normal(Vec3::Y, Vec3::ZERO, Vec3::X, Vec3::X * 0.5, 1.0);
        assert!(turned.dot(Vec3::X) > 0.9, "a real move should follow: {turned}");
        let flipped = ease_cursor_normal(Vec3::Y, Vec3::ZERO, -Vec3::Y, Vec3::ZERO, 1.0);
        assert!(flipped.dot(-Vec3::Y) > 0.99, "the other side of a thin part snaps: {flipped}");
    }

    #[test]
    fn opening_a_file_closes_the_home_window() {
        // A file double-clicked in Finder or dropped on the window arrives
        // after startup, when the Home window may already be up.
        let dir = std::env::temp_dir().join(format!("oxy-open-home-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mesh = dir.join("tri.obj");
        std::fs::write(&mesh, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let project = dir.join("p.oxb");
        let mut e = editor();
        assert!(e.save(&project));
        for path in [&mesh, &project] {
            e.show_welcome = true;
            e.open(path);
            assert!(!e.show_welcome, "{}", path.display());
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn orbit_by_turns_the_view_and_snaps_with_the_snap_key() {
        let mut e = editor();
        let yaw = e.camera.yaw;
        e.orbit_by(Vec2::new(40.0, 0.0));
        assert!((e.camera.yaw - yaw).abs() > 0.05);
        e.modifiers.shift = true;
        for _ in 0..10 {
            e.orbit_by(Vec2::new(25.0, 0.0));
        }
        e.modifiers.shift = false;
        let step = std::f32::consts::FRAC_PI_4;
        let r = (e.camera.yaw / step).round() * step;
        assert!((e.camera.yaw - r).abs() < 1e-4, "snapped to 45°: {}", e.camera.yaw);
    }

    #[test]
    fn revert_reloads_the_saved_file_after_asking() {
        let dir = std::env::temp_dir().join(format!("oxy-revert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bust.oxb");
        let mut e = editor();
        e.show_welcome = false;
        // Not saved to a file yet: nothing to revert to.
        e.add_primitive("cube");
        assert!(!e.can_revert());
        e.revert();
        assert!(e.pending.is_none());
        assert!(e.status.contains("hasn't been saved"), "{}", e.status);
        assert!(e.save(&path));
        let saved = e.scene.pieces.len();
        // No changes since saving: nothing to do.
        assert!(!e.can_revert());
        e.revert();
        assert!(e.pending.is_none());
        // Changes, then Revert: it asks first, and changes nothing until answered.
        e.add_primitive("cube");
        e.camera.orbit(Vec2::new(90.0, 20.0));
        let camera = e.camera;
        assert!(e.can_revert());
        e.revert();
        assert!(matches!(e.pending, Some(Pending::Revert)));
        assert_eq!(e.scene.pieces.len(), saved + 1);
        e.perform(Pending::Revert);
        assert_eq!(e.scene.pieces.len(), saved, "back to the saved version");
        assert!(!e.is_modified());
        assert_eq!(e.path.as_deref(), Some(path.as_path()));
        assert_eq!(e.camera, camera, "the view stays where it was");
        assert!(e.status.starts_with("Reverted"), "{}", e.status);
        // The file has gone: the work stays as it is.
        e.add_primitive("cube");
        std::fs::remove_file(&path).unwrap();
        assert!(!e.can_revert());
        e.pending = Some(Pending::Revert);
        e.perform(Pending::Revert);
        assert_eq!(e.scene.pieces.len(), saved + 1);
        assert!(e.is_modified());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn close_asks_about_unsaved_work_then_returns_to_the_start_screen() {
        let dir = std::env::temp_dir().join(format!("oxy-close-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bust.oxb");
        let mut e = editor();
        e.show_welcome = false;
        e.add_primitive("cube");
        assert!(e.save(&path));
        // Unsaved work: Close waits for the Save / Don't save answer.
        e.add_primitive("cube");
        assert!(e.is_modified());
        e.request(Pending::Close);
        assert!(matches!(e.pending, Some(Pending::Close)));
        assert_eq!(e.scene.pieces.len(), 3, "nothing closed yet");
        // "Don't save": the project closes.
        e.perform(Pending::Close);
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.path, None);
        assert!(!e.is_modified());
        assert!(e.show_welcome, "back to the start screen");
        assert_eq!(e.status, "Closed bust.oxb");
        assert_eq!(e.history.undo_labels().count(), 0, "the closed project's history is gone");
        // With nothing unsaved, Close closes at once.
        e.show_welcome = false;
        e.request(Pending::Close);
        assert!(e.pending.is_none());
        assert!(e.show_welcome);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_failed_save_says_so_and_keeps_the_work_unsaved() {
        let mut e = editor();
        e.add_primitive("cube");
        assert!(e.is_modified());
        // A folder that doesn't exist stands in for a share that refuses the file.
        let bad = std::env::temp_dir().join(format!("oxy-no-such-dir-{}", std::process::id())).join("head.oxb");
        assert!(!e.save(&bad));
        let message = e.save_error.clone().expect("a dialog explains the failure");
        assert!(message.contains("head.oxb"), "{message}");
        assert!(e.is_modified(), "still unsaved, so quitting still asks");
        assert_eq!(e.path, None, "the document isn't now pointing at the failed location");
        // A save that works clears nothing it shouldn't and marks it saved.
        e.save_error = None;
        let good = std::env::temp_dir().join(format!("oxy-save-ok-{}.oxb", std::process::id()));
        assert!(e.save(&good));
        assert!(e.save_error.is_none() && !e.is_modified());
        let _ = std::fs::remove_file(&good);
    }

    #[test]
    fn settings_round_trip_through_the_editor() {
        use crate::settings::{Settings, UiLayout};
        let mut s = Settings {
            undo_per_piece: true,
            gizmo_done_reverts: true,
            gizmo_pivot_follows: false,
            orbit_around: crate::settings::OrbitAround::LastStroke,
            units: crate::settings::Units::Imperial,
            scene_unit_mm: 25.4,
            subdivision_quads: false,
            subdivision_smooth: false,
            radius_on_model: false,
            brush_radius_world: 0.0,
            living_strokes: true,
            living_save: false,
            living_budget_mb: 300,
            gltf_compression: oxy_io::GltfCompression::Meshopt,
            layout: UiLayout::Touch,
            ui_scale: 1.25,
            high_contrast: true,
            welcome_at_startup: true,
            autosave_minutes: 7.0,
            matcap: MatcapPreset::Bronze,
            shelf: crate::settings::ShelfPosition::Bottom,
            panels: crate::settings::PanelSide::Left,
            quick_bar: crate::settings::QuickBar::Toolbar,
            brush_order: BrushKind::ALL.into_iter().rev().collect(),
            favorite_brushes: vec![BrushKind::Mask, BrushKind::Smooth],
            favorite_presets: vec!["Soft clay".into()],
            ambient_occlusion: 0.3,
            cavity: 0.9,
            anti_aliasing: true,
            updates: crate::settings::UpdateMode::Download,
            update_channel: oxy_update::ReleaseChannel::Beta,
            update_last_check: 42,
            update_skip: "1.2.3".into(),
            update_beta_skip: "1.2.4-beta.1".into(),
            flat_shading: true,
            hard_edge_angle: 75.0,
            show_vertex_color: false,
            inactive_look: oxy_render::InactiveLook::Tint,
            inactive_strength: 0.3,
            inactive_color: [0.8, 0.1, 0.1],
            xray_scope: oxy_render::XrayScope::Active,
            wireframe: true,
            wireframe_opacity: 0.8,
            wireframe_color: [0.2, 0.22, 0.25],
            stroke_from_empty: true,
            hold_to_curve: false,
            hold_to_curve_ask: true,
            curve_move_centred: false,
            dyntopo: true,
            dyntopo_detail: 0.25,
            lighting: oxy_render::lighting::Lighting { enabled: true, exposure: 0.5, ..Default::default() },
            pressure_gamma: 1.0,
            pressure_min: 0.0,
            pressure_full: 1.0,
            pressure_shape: LINEAR_PRESSURE_SHAPE,
            surface_cursor: true,
            floor_grid: false,
            hide_cursor_during_stroke: false,
            agent_mcp: false,
            custom_matcap: String::new(),
            background_style: BackgroundStyle::Flat,
            background: [0.15, 0.16, 0.18],
            background_center: [0.3, 0.32, 0.34],
            focal_mm: 50.0,
            recent_files: vec![std::path::PathBuf::from("/tmp/a.oxb")],
            theme: crate::settings::ThemePreset::Slate,
            accent: crate::settings::AccentPreset::Cyan,
            custom_accent: [0x38, 0xBD, 0xF8],
            corner_style: crate::settings::CornerStyle::Soft,
            slider_size: crate::settings::SliderSize::Thick,
            button_color: Some([1, 2, 3]),
            ui_tint_color: Some([30, 60, 90]),
            ui_tint_intensity: 0.4,
            ui_brightness: -0.1,
            brush_icon_color: crate::settings::BrushIconColor::Accent,
            brush_icon_custom: [4, 5, 6],
            max_triangles: 48_000_000,
            extract_thickness: 0.035,
            extract_smooth: 3,
            remesh_engine: oxy_topo::RemeshEngine::Vdb,
            brush: None,
            brush_strengths: Vec::new(),
            brush_gravity: Vec::new(),
            remember_brushes: true,
            plugin_params: [("squash/amount".to_string(), vec![0.5])].into_iter().collect(),
            window: Some(crate::settings::WindowGeometry {
                width: 1000.0,
                height: 700.0,
                position: Some((10, 20)),
                maximized: false,
            }),
            show_brush_names: false,
            narrow_shelf: true,
            settings_panel: false,
            alpha_capture_size: 2048,
            panel_drag_scroll: crate::settings::PanelDragScroll::Always,
            pieces_box_height: 320.0,
            restore_session: false,
            session_files: Vec::new(),
            session_active: 0,
            ..Settings::default()
        };
        // The brush as the editor captures it: a bigger Clay brush.
        let base = Editor::default();
        let mut b = base.capture_preset("Last brush");
        b.kind = BrushKind::Clay;
        b.radius_pt = 61.0;
        b.strength = 0.33;
        b.pressure_gamma = s.pressure_gamma;
        s.brush_strengths =
            BrushKind::ALL.iter().map(|&k| (k, if k == b.kind { b.strength } else { base.strength(k) })).collect();
        s.brush = Some(b);
        let mut e = Editor::default();
        assert_ne!(e.settings(), s);
        e.apply_settings(&s);
        assert_eq!(e.settings(), s);
        let mut disabled = s.clone();
        disabled.autosave_minutes = 0.0;
        e.apply_settings(&disabled);
        assert_eq!(e.settings().autosave_minutes, 0.0);
        assert!(!e.autosaver.enabled);
        e.apply_settings(&s);
        e.reset_background();
        assert_eq!(e.view.background_style, BackgroundStyle::Gradient);
        assert_eq!(e.view.background, ViewSettings::default().background);
        assert_eq!(e.view.background_center, ViewSettings::default().background_center);
        // Reset does not put the other preferences back.
        assert_eq!(e.layout, UiLayout::Touch);
        assert!(e.view.flat_shading);
        assert_eq!(e.view.hard_edge_angle, 75.0);
        assert!(!e.view.show_vertex_color);
        assert_eq!(e.view.inactive_look, oxy_render::InactiveLook::Tint);
        assert_eq!((e.view.inactive_strength, e.view.inactive_color), (0.3, [0.8, 0.1, 0.1]));
    }

    #[test]
    fn brushes_can_be_reordered_and_number_keys_follow() {
        let mut e = Editor::default();
        assert_eq!(e.brush_for_number_key(1), Some(BrushKind::Draw));
        assert_eq!(e.number_key(BrushKind::Mask), None);
        // Drag Mask (near the end) to the front.
        let mask = e.brush_order.iter().position(|&k| k == BrushKind::Mask).unwrap();
        e.move_brush(mask, 0);
        assert_eq!(e.brush_order[0], BrushKind::Mask);
        assert_eq!(e.brush_order[1], BrushKind::Draw);
        assert_eq!(e.brush_for_number_key(1), Some(BrushKind::Mask));
        assert_eq!(e.number_key(BrushKind::Mask).as_deref(), Some("1"));
        assert_eq!(e.brush_for_number_key(0), Some(e.brush_order[9]));
        // Out-of-range moves are ignored; nothing is lost.
        e.move_brush(99, 0);
        let mut sorted = e.brush_order.clone();
        sorted.sort_by_key(|k| BrushKind::ALL.iter().position(|b| b == k));
        assert_eq!(sorted, BrushKind::ALL.to_vec());
    }

    #[test]
    fn shading_toggle_restores_strengths() {
        let mut e = Editor::default();
        assert!(e.shading_on(), "shading is on by default");
        e.view.ambient_occlusion = 0.4;
        e.view.cavity = 0.2;
        e.toggle_shading();
        assert!(!e.shading_on());
        e.toggle_shading();
        assert_eq!((e.view.ambient_occlusion, e.view.cavity), (0.4, 0.2));
        // Turned off with the sliders: the toggle brings back the defaults.
        e.view.ambient_occlusion = 0.0;
        e.view.cavity = 0.0;
        e.toggle_shading();
        assert!(e.shading_on());
    }

    #[test]
    fn large_level_changes_run_in_the_background() {
        let mut e = editor();
        e.level_job_triangles = 0; // treat every level change as large
        let base = e.scene.active().mesh.triangle_count();
        let next = e.next_level_triangles();
        e.add_level();
        assert!(e.job.is_some(), "the level is built on a worker thread");
        // Sculpting the piece waits; undo waits.
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Orbit), "no stroke while the piece is being rebuilt");
        assert!(e.status.contains("Wait"), "{}", e.status);
        e.pointer_up();
        e.undo();
        assert!(e.status.contains("Wait"), "{}", e.status);
        wait_job(&mut e);
        assert_eq!(e.scene.active().mesh.triangle_count(), next);
        assert_eq!(e.multires_level(), Some((1, 2)));
        // Level down in the background too, then undo restores level 2.
        e.step_level(-1);
        wait_job(&mut e);
        assert_eq!(e.multires_level(), Some((0, 2)));
        assert_eq!(e.scene.active().mesh.triangle_count(), base);
        e.undo();
        assert_eq!(e.multires_level(), Some((1, 2)));
        assert_eq!(e.scene.active().mesh.triangle_count(), next);
        // Sculpting works again once nothing is running.
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Stroke { .. }));
        e.pointer_up();
    }
    #[test]
    fn paint_brush_and_fills_are_undoable_and_respect_the_mask() {
        let mut e = editor();
        e.brush_kind = BrushKind::Paint;
        e.paint_color = Vec3::new(1.0, 0.0, 0.0);
        drag(&mut e, Vec2::new(380.0, 300.0), Vec2::new(420.0, 300.0));
        let mesh = &e.scene.active().mesh;
        assert!(mesh.is_painted(), "the stroke paints");
        let red = mesh.color.iter().filter(|c| c.y < 0.5).count();
        assert!(red > 0 && red < mesh.vertex_count() / 2, "only under the brush: {red}");
        let positions_unchanged = mesh.positions.clone();
        e.undo();
        assert!(!e.scene.active().mesh.is_painted(), "undo removes the paint");
        e.redo();
        assert_eq!(e.scene.active().mesh.positions, positions_unchanged, "painting never moves the surface");

        // A fill leaves masked vertices alone.
        let mesh = &mut e.scene.active_mut().mesh;
        let n = mesh.vertex_count();
        for v in 0..n {
            mesh.mask[v] = if mesh.positions[v].y > 0.0 { 1.0 } else { 0.0 };
        }
        let before = mesh.color.clone();
        e.paint_color = Vec3::new(0.0, 0.0, 1.0);
        let c = e.paint_color;
        e.edit_color("Fill color", |m| m.fill_color(c, 1.0));
        let mesh = &e.scene.active().mesh;
        for (v, old) in before.iter().enumerate().take(n) {
            if mesh.mask[v] == 1.0 {
                assert_eq!(mesh.color[v], *old);
            } else {
                assert_eq!(mesh.color[v], c);
            }
        }
        e.undo();
        assert_eq!(e.scene.active().mesh.color, before);
    }

    #[test]
    fn gizmo_moves_the_unmasked_part_and_undoes() {
        let mut e = editor();
        e.toggle_gizmo(GizmoMode::Move);
        // Hold the lower half still.
        let mesh = &mut e.scene.active_mut().mesh;
        for v in 0..mesh.vertex_count() {
            mesh.mask[v] = if mesh.positions[v].y < 0.0 { 1.0 } else { 0.0 };
        }
        let before = e.scene.active().mesh.positions.clone();
        let layout = e.gizmo_layout().expect("gizmo is shown");
        // Drag the X handle to the right by its own length.
        let end = layout.axes[0].expect("X handle visible from the front");
        let to = end + (end - layout.center);
        drag(&mut e, end, to);
        let mesh = &e.scene.active().mesh;
        let mut moved_up = 0;
        for (v, old) in before.iter().enumerate() {
            let d = mesh.positions[v] - *old;
            if old.y < 0.0 {
                assert_eq!(d, Vec3::ZERO, "masked vertices stay put");
            } else {
                assert!(d.y.abs() < 1e-5 && d.z.abs() < 1e-5, "moves along X only: {d}");
                if d.x > layout.length * 0.5 {
                    moved_up += 1;
                }
            }
        }
        assert!(moved_up > 0);
        assert_eq!(e.history.undo_labels().last(), Some("Move"));
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);

        // Rotate, then cancel with Esc: nothing changes and nothing is recorded.
        e.toggle_gizmo(GizmoMode::Rotate);
        let layout = e.gizmo_layout().unwrap();
        // A point on the blue (Z) ring, away from the other two.
        let end = layout.rings.as_ref().unwrap().points[2][9].0;
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(end + Vec2::new(0.0, 80.0));
        assert_ne!(e.scene.active().mesh.positions, before);
        let undo_steps = e.history.undo_labels().count();
        e.cancel_drag();
        assert_eq!(e.scene.active().mesh.positions, before);
        assert_eq!(e.history.undo_labels().count(), undo_steps);

        // Clicking away from the handles still sculpts.
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        assert!(e.is_stroking() || matches!(e.drag, Drag::Gizmo(_)));
        e.pointer_up();
    }

    /// The transform of the gizmo drag in progress.
    fn gizmo_current(e: &Editor) -> pose::Transform {
        match &e.drag {
            Drag::Gizmo(g) => g.current,
            _ => panic!("no gizmo drag"),
        }
    }

    #[test]
    fn t_shows_one_gizmo_that_moves_turns_and_scales() {
        let mut e = editor();
        e.camera.yaw = 0.6;
        e.camera.pitch = 0.4;
        e.perform_command(CommandId::GizmoCycle);
        assert_eq!(e.gizmo, Some(GizmoMode::Combined));
        let layout = e.gizmo_layout().unwrap();
        assert!(layout.axes.iter().all(Option::is_some), "arrows");
        assert!(layout.cubes.iter().all(Option::is_some), "scale cubes");
        assert!(layout.rings.is_some(), "rings");
        assert!(layout.scale_ring.is_some(), "even-scale circle");
        let size = e.canvas_size();

        // The X arrow moves along X.
        let end = layout.axes[0].unwrap();
        assert_eq!(layout.pick(end, 6.0), Some(Handle::Axis(0)));
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(end + (end - layout.center) * 0.5);
        let t = gizmo_current(&e);
        assert!(t.translate.x > 0.0 && t.linear == Mat3::IDENTITY, "{t:?}");
        e.cancel_drag();

        // The Y cube scales along Y.
        let cube = layout.cubes[1].unwrap();
        assert_eq!(layout.pick(cube, 6.0), Some(Handle::ScaleAxis(1)));
        e.pointer = Some(cube);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(cube + (cube - layout.center) * 0.5);
        let t = gizmo_current(&e);
        let y = t.linear * layout.axis_dirs[1];
        assert!(y.length() > 1.2 && t.translate == Vec3::ZERO, "{t:?}");
        assert!((t.linear * layout.axis_dirs[0] - layout.axis_dirs[0]).length() < 1e-5, "X unchanged");
        e.cancel_drag();

        // The Z ring turns around Z, following the pointer.
        // Grab it away from the arrows, cubes and squares (those win when
        // they're within reach), where it moves most on screen.
        let rings = layout.rings.clone().unwrap();
        let reach = pose::PICK_PT * e.pixels_per_point;
        let handles: Vec<Vec2> =
            layout.axes.iter().chain(&layout.cubes).chain(&layout.planes).flatten().copied().collect();
        let k = (0..pose::RING_SAMPLES)
            .filter(|&k| rings.points[2][k].1)
            .filter(|&k| handles.iter().all(|h| h.distance(rings.points[2][k].0) > reach * 1.5))
            .max_by(|&a, &b| rings.tangents[2][a].length().total_cmp(&rings.tangents[2][b].length()))
            .unwrap();
        let grab = rings.points[2][k].0;
        assert_eq!(layout.pick(grab, reach), Some(Handle::Ring(2)));
        let tangent = rings.tangents[2][k].normalize();
        e.pointer = Some(grab);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(grab + tangent * 15.0);
        let t = gizmo_current(&e);
        let z = layout.axis_dirs[2];
        assert!((t.linear * z - z).length() < 1e-4, "turns around Z");
        assert!((t.linear * layout.axis_dirs[0] - layout.axis_dirs[0]).length() > 1e-3, "and does turn");
        // The ring point under the pointer follows it.
        let step = std::f32::consts::TAU / pose::RING_SAMPLES as f32;
        let (b, c) = pose::plane_axes(2);
        let th = k as f32 * step;
        let world = layout.pivot
            + (layout.axis_dirs[b] * th.cos() + layout.axis_dirs[c] * th.sin())
                * layout.length
                * pose::COMBINED_RING_AT;
        let moved = e.camera.project(t.apply(layout.pivot, world), size).unwrap();
        // (Along an arc: a short drag stays within a couple of pixels.)
        assert!(moved.distance(grab + tangent * 15.0) < 2.5, "{moved} vs {}", grab + tangent * 15.0);
        // Release: one undo step, named for what it did.
        e.pointer_up();
        assert_eq!(e.history.undo_labels().last(), Some("Rotate"));

        // T again hides it.
        e.perform_command(CommandId::GizmoCycle);
        assert_eq!(e.gizmo, None);
    }

    #[test]
    fn rotate_rings_follow_the_pointer() {
        let mut e = editor();
        // Look from an angle so all three rings are open ellipses.
        e.camera.yaw = 0.6;
        e.camera.pitch = 0.4;
        e.toggle_gizmo(GizmoMode::Rotate);
        let layout = e.gizmo_layout().unwrap();
        let rings = layout.rings.clone().expect("rings in Rotate mode");
        assert!(layout.axes.iter().all(Option::is_none), "no axis handles in Rotate mode");
        let size = e.canvas_size();
        let step = std::f32::consts::TAU / pose::RING_SAMPLES as f32;
        for axis in 0..3 {
            // Grab the ring where it faces the viewer most.
            let k = (0..pose::RING_SAMPLES)
                .filter(|&k| rings.points[axis][k].1)
                .max_by(|&a, &b| rings.tangents[axis][a].length().total_cmp(&rings.tangents[axis][b].length()));
            let k = k.expect("a near half");
            let grab = rings.points[axis][k].0;
            assert_eq!(layout.pick(grab, 6.0), Some(Handle::Axis(axis)), "axis {axis}");
            // Drag 25 px along the ring.
            let t = rings.tangents[axis][k].normalize();
            e.pointer = Some(grab);
            e.pointer_down(PointerButton::Primary);
            e.pointer_moved(grab + t * 25.0);
            let tr = gizmo_current(&e);
            // The grabbed point of the ring lands under the pointer.
            let (b, c) = pose::plane_axes(axis);
            let (u, v) = (layout.axis_dirs[b], layout.axis_dirs[c]);
            let theta = k as f32 * step;
            let world = layout.pivot + (u * theta.cos() + v * theta.sin()) * layout.length;
            let moved = e.camera.project(tr.apply(layout.pivot, world), size).unwrap();
            assert!(moved.distance(grab + t * 25.0) < 3.0, "axis {axis}: {moved} vs {}", grab + t * 25.0);
            e.cancel_drag();
        }
        // The outer ring: a quarter turn clockwise on screen turns things
        // clockwise on screen, around the view direction.
        let c = layout.center;
        let r = rings.view_radius;
        let start = c + Vec2::new(r, 0.0);
        assert_eq!(layout.pick(start, 6.0), Some(Handle::Center));
        e.pointer = Some(start);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(c + Vec2::new(0.0, r));
        let tr = gizmo_current(&e);
        let right = e.camera.forward().cross(e.camera.up()).normalize();
        let probe = layout.pivot + right * layout.length;
        let before = e.camera.project(probe, size).unwrap() - c;
        let after = e.camera.project(tr.apply(layout.pivot, probe), size).unwrap() - c;
        let swept = before.perp_dot(after).atan2(before.dot(after));
        assert!((swept - std::f32::consts::FRAC_PI_2).abs() < 0.05, "swept {swept}");
        e.cancel_drag();
        // The rotation axis is the view direction: the pivot's view ray stays put.
        let fwd = e.camera.forward();
        assert!((tr.linear * fwd - fwd).length() < 1e-4);
    }

    #[test]
    fn gizmo_alt_drag_repositions_pivot_without_moving_vertices() {
        let mut e = editor();
        e.toggle_gizmo(GizmoMode::Move);
        let before_pos = e.scene.active().mesh.positions.clone();
        let layout0 = e.gizmo_layout().expect("gizmo layout");
        let orig_pivot = layout0.pivot;

        // Holding Alt while dragging a gizmo handle repositions the pivot
        e.modifiers.alt = true;
        let end = layout0.axes[0].expect("X axis handle");
        let to = end + Vec2::new(60.0, 0.0);
        drag(&mut e, end, to);
        e.modifiers.alt = false;

        // Mesh vertices must not have changed at all
        assert_eq!(e.scene.active().mesh.positions, before_pos);
        assert!(e.custom_gizmo_pivot.is_some());
        let new_pivot = e.custom_gizmo_pivot.unwrap();
        assert_ne!(new_pivot, orig_pivot);

        // Reset pivot restores unmasked centre
        e.reset_gizmo_pivot();
        assert!(e.custom_gizmo_pivot.is_none());
        assert_eq!(e.gizmo_layout().unwrap().pivot, orig_pivot);
    }

    #[test]
    fn grab_mirrors_on_an_off_centre_model() {
        // A model that isn't at the world origin (as many imports are) gets
        // its own symmetry centre when it is loaded, so Grab with X
        // symmetry moves both sides.
        let c = Vec3::new(0.4, 0.0, 0.0);
        let mut data = primitives::icosphere(4, 1.0).to_data();
        data.positions.iter_mut().for_each(|p| *p += c);
        let mut e = editor();
        e.replace_document(Scene::new(Piece::new("Off", Mesh::from_data(data))), None);
        let got = e.symmetry_center();
        assert!((got - c).abs().max_element() < 0.05, "estimated centre {got}");
        e.symmetry = Symmetry { x: true, ..Default::default() };
        e.brush_kind = BrushKind::Grab;
        *e.strength_mut(BrushKind::Grab) = 1.0;
        e.brush_radius_pt = 60.0;
        drag(&mut e, Vec2::new(520.0, 300.0), Vec2::new(600.0, 300.0));
        let b = e.scene.active().mesh.bounds();
        assert!(b.max.x > c.x + 1.05, "dragged side moved: {b:?}");
        assert!(b.min.x < c.x - 1.05, "mirrored side moved too: {b:?}");
        assert!(((b.max.x - got.x) + (b.min.x - got.x)).abs() < 0.02, "evenly: {b:?}");

        // The centre is set once: sculpting doesn't move it, and it can be
        // put back at the world origin or the shape's middle on request.
        assert_eq!(e.symmetry_center(), got);
        e.recenter_symmetry(true);
        assert_eq!(e.symmetry_center(), Vec3::ZERO);
        e.recenter_symmetry(false);
        assert_eq!(e.symmetry_center(), e.scene.active().mesh.bounds().center());

        // A mirrored duplicate mirrors its centre with it.
        e.duplicate_active(Some(Axis::X));
        let dup = e.scene.active().symmetry_center.unwrap();
        assert_eq!(dup.x, -e.scene.pieces[0].symmetry_center.unwrap().x);
    }

    #[test]
    fn centred_models_keep_the_world_origin() {
        let mut e = editor();
        e.replace_document(Scene::new(Piece::new("Sphere", primitives::icosphere(3, 1.0))), None);
        assert_eq!(e.symmetry_center(), Vec3::ZERO);
        e.add_primitive("cube");
        assert_eq!(e.scene.active().symmetry_center, Some(Vec3::ZERO));
    }

    #[test]
    fn insert_primitive_shows_a_live_preview_with_symmetry() {
        let mut e = editor();
        e.symmetry = Symmetry { x: true, ..Default::default() };
        e.brush_kind = BrushKind::InsertPrimitive;
        e.insert_shape = oxy_sculpt::InsertShape::Cylinder;
        let one = e.insert_shape.build_mesh().triangle_count();
        let p = Vec2::new(430.0, 280.0);
        e.pointer = Some(p);
        e.pointer_down(PointerButton::Primary);
        assert!(e.insert_preview.is_none(), "nothing to show before dragging");
        e.pointer_moved(p + Vec2::new(20.0, 0.0));
        let small = e.insert_preview.as_ref().expect("preview while dragging").bounds().extent().length();
        assert_eq!(e.insert_preview.as_ref().unwrap().triangle_count(), 2 * one, "mirrored copy previewed too");
        e.pointer_moved(p + Vec2::new(60.0, 0.0));
        let large = e.insert_preview.as_ref().unwrap().bounds().extent().length();
        assert!(large > small, "the preview grows with the drag: {small} -> {large}");
        let before = e.scene.active().mesh.triangle_count();
        e.pointer_up();
        assert!(e.insert_preview.is_none(), "preview cleared on release");
        assert_eq!(e.scene.active().mesh.triangle_count(), before + 2 * one, "what was shown was inserted");
    }

    #[test]
    fn cuts_follow_symmetry() {
        // An X-mirrored cut on a vertical line left of centre also cuts the right side.
        let run = |mirror: bool| {
            let mut e = editor();
            e.symmetry = Symmetry { x: mirror, ..Default::default() };
            e.brush_kind = BrushKind::CutAway;
            // Drawn upward, the trimmed side is the outside (left of the line).
            e.pointer = Some(Vec2::new(330.0, 500.0));
            e.pointer_down(PointerButton::Primary);
            e.pointer_moved(Vec2::new(330.0, 100.0));
            e.pointer_up();
            let b = e.scene.active().mesh.bounds();
            (b.min.x, b.max.x)
        };
        let (min0, max0) = run(false);
        let (min1, max1) = run(true);
        assert!(min0 > -0.95 && max0 > 0.95, "one cut on the left: {min0} .. {max0}");
        assert!(max1 < 0.95, "the mirrored cut trims the right side too: {max1}");
        assert!((min1 + max1).abs() < 0.02, "and both sides match: {min1} .. {max1}");
        assert!((min0 - min1).abs() < 0.02, "the drawn side is cut the same either way: {min0} vs {min1}");
    }

    #[test]
    fn symmetric_planes_skip_a_cut_on_the_mirror_plane() {
        let mirror = vec![glam::Mat3::IDENTITY, glam::Mat3::from_diagonal(Vec3::new(-1.0, 1.0, 1.0))];
        assert_eq!(symmetric_planes(&mirror, Vec3::ZERO, Vec3::new(0.3, 0.0, 0.0), Vec3::X, 2.0).len(), 2);
        assert_eq!(symmetric_planes(&mirror, Vec3::ZERO, Vec3::ZERO, Vec3::X, 2.0).len(), 1, "same plane: cut once");
        // About an off-origin centre, the copy lands the same distance on the
        // other side of it.
        let c = Vec3::new(0.4, 0.0, 0.0);
        let planes = symmetric_planes(&mirror, c, Vec3::new(0.7, 0.0, 0.0), Vec3::X, 2.0);
        assert_eq!(planes.len(), 2);
        assert!((planes[1].0 - Vec3::new(0.1, 0.0, 0.0)).length() < 1e-6, "{planes:?}");
        assert_eq!(symmetric_planes(&mirror, c, c, Vec3::X, 2.0).len(), 1);
    }

    #[test]
    fn pen_side_button_navigates_in_the_right_drag_preset() {
        // Issues #59 and #63: on Windows the patched winit reports a pen
        // contact with the side button held as the right mouse button.
        // In the Right-drag orbit preset that must orbit, and with Ctrl
        // zoom, both over the model and on empty space, never sculpt or mask.
        let mut e = editor();
        e.keymap.apply_navigation_preset(crate::keymap::Preset::RightDrag);
        for at in [Vec2::new(400.0, 300.0), Vec2::new(30.0, 30.0)] {
            for (ctrl, expect_zoom) in [(false, false), (true, true)] {
                e.modifiers.ctrl = ctrl;
                e.pointer = Some(at);
                e.pointer_down(PointerButton::Secondary);
                if expect_zoom {
                    assert!(matches!(e.drag, Drag::Zoom), "Ctrl + side button zooms at {at}");
                } else {
                    assert!(matches!(e.drag, Drag::Orbit), "side button orbits at {at}");
                }
                e.pointer_up();
                e.quick_menu = None;
            }
        }
        assert_eq!(e.history.undo_labels().count(), 0, "nothing was sculpted or masked");
    }

    #[test]
    fn the_pen_preset_maps_the_side_buttons() {
        // RFC 0015: lower side button (right) orbits, Shift pans, Ctrl zooms;
        // upper side button (middle) pans. Never sculpts or masks.
        let mut e = editor();
        e.keymap.apply_navigation_preset(crate::keymap::Preset::Pen);
        for at in [Vec2::new(400.0, 300.0), Vec2::new(30.0, 30.0)] {
            for (button, shift, ctrl) in [
                (PointerButton::Secondary, false, false),
                (PointerButton::Secondary, true, false),
                (PointerButton::Secondary, false, true),
                (PointerButton::Middle, false, false),
            ] {
                e.modifiers.shift = shift;
                e.modifiers.ctrl = ctrl;
                e.pointer = Some(at);
                e.pointer_down(button);
                let what = match &e.drag {
                    Drag::Orbit => "orbit",
                    Drag::Zoom => "zoom",
                    Drag::Pan => "pan",
                    _ => "other",
                };
                let expect = match (button, shift, ctrl) {
                    (PointerButton::Middle, ..) => "pan",
                    (_, true, _) => "pan",
                    (_, _, true) => "zoom",
                    _ => "orbit",
                };
                assert_eq!(what, expect, "{button:?} shift {shift} ctrl {ctrl} at {at}");
                e.pointer_up();
                e.quick_menu = None;
            }
        }
        e.modifiers.shift = false;
        e.modifiers.ctrl = false;
        assert_eq!(e.history.undo_labels().count(), 0, "nothing was sculpted or masked");
        // Alt while orbiting snaps.
        assert_eq!(e.keymap.snap, Some(crate::keymap::ModKey::Alt));
    }

    #[test]
    fn a_panel_press_counts_as_touch_with_a_pen_or_always() {
        use crate::settings::PanelDragScroll;
        use std::time::Duration;
        let mut e = editor();
        assert_eq!(e.panel_drag_scroll, PanelDragScroll::Pen, "default");
        assert!(e.press_counts_as_touch(Some(Duration::from_millis(100))), "pen pressure just now");
        assert!(!e.press_counts_as_touch(Some(Duration::from_secs(10))), "pen put away long ago");
        assert!(!e.press_counts_as_touch(None), "a mouse");
        e.panel_drag_scroll = PanelDragScroll::Always;
        assert!(e.press_counts_as_touch(None));
        e.panel_drag_scroll = PanelDragScroll::Off;
        assert!(!e.press_counts_as_touch(Some(Duration::from_millis(1))));
    }

    #[test]
    fn moved_pivot_follows_the_geometry_after_a_transform() {
        let mut e = editor();
        e.toggle_gizmo(GizmoMode::Move);
        let layout0 = e.gizmo_layout().unwrap();
        // Alt-drag the X handle: moves only the pivot.
        e.modifiers.alt = true;
        let end = layout0.axes[0].expect("X axis handle");
        drag(&mut e, end, end + Vec2::new(60.0, 0.0));
        e.modifiers.alt = false;
        let placed = e.custom_gizmo_pivot.expect("pivot placed");
        // Now move the geometry with the gizmo, from the moved pivot.
        let layout = e.gizmo_layout().unwrap();
        let end = layout.axes[0].expect("X axis handle");
        drag(&mut e, end, end + Vec2::new(0.0, -50.0) + (end - layout.center));
        let after = e.custom_gizmo_pivot.expect("pivot kept");
        assert!(after.distance(placed) > 1e-3, "the pivot moved with the geometry: {placed} -> {after}");
        let shown = e.gizmo_layout().unwrap().pivot;
        assert!(shown.distance(after) < 1e-5, "and the gizmo is drawn there, not at the old spot");
    }

    #[test]
    fn ctrl_click_on_the_model_blurs_the_mask_and_ctrl_alt_click_sharpens_it() {
        let mut e = editor();
        e.scene
            .active_mut()
            .mesh
            .mask
            .iter_mut()
            .enumerate()
            .for_each(|(i, m)| *m = if i % 2 == 0 { 1.0 } else { 0.0 });
        let at = Vec2::new(400.0, 300.0);
        let click = |e: &mut Editor, alt: bool| {
            e.pointer = Some(at);
            e.modifiers.ctrl = true;
            e.modifiers.alt = alt;
            e.pointer_down(PointerButton::Primary);
            e.pointer_up();
            e.modifiers.ctrl = false;
            e.modifiers.alt = false;
        };
        let soft = |e: &Editor| e.scene.active().mesh.mask.iter().filter(|&&m| m > 0.01 && m < 0.99).count();
        assert_eq!(soft(&e), 0);
        click(&mut e, false);
        assert!(soft(&e) > 0, "blur softens the edges: {}", e.status);
        let blurred = soft(&e);
        click(&mut e, true);
        assert!(soft(&e) < blurred, "sharpen firms them up again");
        e.undo();
        assert_eq!(soft(&e), blurred);

        // Nothing masked: a click paints a dab instead.
        let mut e = editor();
        click(&mut e, false);
        assert!(e.scene.active().mesh.mask.iter().any(|&m| m > 0.0));
    }

    #[test]
    fn gizmo_ctrl_click_mesh_snaps_pivot_and_aligns_normal() {
        let mut e = editor();
        e.toggle_gizmo(GizmoMode::Move);
        assert!(e.custom_gizmo_pivot.is_none());
        assert!(e.custom_gizmo_rotation.is_none());

        // Ctrl + click on mesh surface away from the center handle (400, 300)
        e.pointer = Some(Vec2::new(450.0, 350.0));
        e.modifiers.ctrl = true;
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::GizmoSnapOrMask { .. }));
        e.pointer_up();
        e.modifiers.ctrl = false;

        assert!(e.custom_gizmo_pivot.is_some(), "pivot should snap to hit point");
        assert!(e.custom_gizmo_rotation.is_some(), "orientation should align to surface normal");
    }

    #[test]
    fn gizmo_ctrl_drag_duplicates_unmasked_geometry() {
        let mut e = editor();
        e.toggle_gizmo(GizmoMode::Move);
        let tris_before = e.scene.active().mesh.triangle_count();
        let layout = e.gizmo_layout().expect("gizmo layout");
        let end = layout.axes[0].expect("X axis handle");

        // Ctrl + drag gizmo handle duplicates unmasked geometry
        e.modifiers.ctrl = true;
        let to = end + Vec2::new(80.0, 0.0);
        drag(&mut e, end, to);
        e.modifiers.ctrl = false;

        assert_eq!(e.scene.active().mesh.triangle_count(), tris_before * 2);
        assert!(e.history.can_undo());

        // Undo restores original mesh
        e.undo(); // undoes move
        e.undo(); // undoes duplicate
        assert_eq!(e.scene.active().mesh.triangle_count(), tris_before);
    }

    #[test]
    fn recent_files_follow_saves_and_forget_missing_files() {
        let dir = std::env::temp_dir().join(format!("oxy-recent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Editor::default();
        let a = dir.join("a.oxb");
        let b = dir.join("b.oxb");
        assert!(e.save(&a));
        assert!(e.save(&b));
        assert!(e.save(&a));
        assert_eq!(e.recent_files, vec![a.clone(), b.clone()], "most recent first, no duplicates");
        for i in 0..20 {
            e.remember_recent(&dir.join(format!("f{i}.oxb")));
        }
        assert_eq!(e.recent_files.len(), crate::settings::MAX_RECENT);
        // Opening a recent file that has gone away drops it from the list.
        let gone = dir.join("f19.oxb");
        e.open_recent(&gone);
        assert!(!e.recent_files.contains(&gone));
        assert!(e.status.contains("no longer exists"));
        // A recent project opens.
        e.remember_recent(&b);
        e.open_recent(&b);
        assert_eq!(e.path.as_deref(), Some(b.as_path()));
        assert_eq!(e.recent_files[0], b);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn presets_capture_apply_and_survive_codes() {
        let mut e = Editor::default();
        e.brush_kind = BrushKind::Crease;
        e.brush_radius_pt = 21.0;
        *e.strength_mut(BrushKind::Crease) = 0.66;
        e.falloff = oxy_sculpt::Falloff::Sharp;
        e.stroke_mode = StrokeMode::Line;
        e.stabilizer_pt = 40.0;
        e.alpha = e.alphas.iter().position(|a| a.name == "Cracks");
        e.alpha_invert = true;
        let p = e.capture_preset("  Deep cracks ");
        assert_eq!(p.name, "Deep cracks");
        let code = p.to_code();

        let mut f = Editor::default();
        assert!(f.paste_preset_code(&code));
        assert_eq!(f.brush_kind, BrushKind::Crease);
        assert_eq!(f.brush_radius_pt, 21.0);
        assert_eq!(f.strength(BrushKind::Crease), 0.66);
        assert_eq!(f.stroke_mode, StrokeMode::Line);
        assert_eq!(f.stabilizer_pt, 40.0);
        assert_eq!(f.alpha.map(|i| f.alphas[i].name.clone()).as_deref(), Some("Cracks"));
        assert!(f.alpha_invert);
        assert_eq!(f.presets.len(), 1, "a pasted code is kept in the library");
        // Same name replaces; delete removes.
        f.save_preset("Deep cracks");
        assert_eq!(f.presets.len(), 1);
        f.delete_preset("Deep cracks");
        assert!(f.presets.is_empty());
        // An alpha that isn't loaded is reported, not guessed.
        let mut missing = p.clone();
        missing.alpha = Some("My scan".into());
        f.apply_preset(&missing);
        assert!(f.alpha.is_none() && f.status.contains("isn't loaded"), "{}", f.status);
        assert!(!f.paste_preset_code("garbage"));
        f.save_preset("   ");
        assert!(f.status.contains("name"), "{}", f.status);
    }

    #[test]
    fn favorite_brushes_and_preset_rename_duplicate() {
        let mut e = Editor::default();
        e.toggle_favorite_brush(BrushKind::Clay);
        assert!(e.is_favorite_brush(BrushKind::Clay));
        e.toggle_favorite_brush(BrushKind::Clay);
        assert!(!e.is_favorite_brush(BrushKind::Clay));
        e.brush_kind = BrushKind::Draw;
        e.save_preset("Soft draw");
        e.toggle_favorite_preset("Soft draw");
        assert!(e.is_favorite_preset("Soft draw"));
        e.duplicate_preset("Soft draw", "Soft draw copy");
        assert_eq!(e.presets.len(), 2);
        e.rename_preset("Soft draw copy", "Renamed draw");
        assert!(e.presets.iter().any(|p| p.name == "Renamed draw"));
        assert!(!e.presets.iter().any(|p| p.name == "Soft draw copy"));
        e.delete_preset("Soft draw");
        assert!(!e.is_favorite_preset("Soft draw"), "delete clears the favorite");
        let mut snap = e.settings();
        snap.favorite_brushes = vec![BrushKind::Clay, BrushKind::Smooth];
        snap.favorite_presets = vec!["Renamed draw".into()];
        let back = crate::settings::Settings::from_text(&snap.to_text());
        assert_eq!(back.favorite_brushes, vec![BrushKind::Clay, BrushKind::Smooth]);
        assert_eq!(back.favorite_presets, vec!["Renamed draw".to_string()]);
    }

    #[test]
    fn strokes_can_start_on_empty_space_when_enabled() {
        let mut e = editor();
        let corner = Vec2::new(20.0, 20.0);
        e.pointer = Some(corner);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Orbit), "off by default: empty space orbits");
        e.pointer_up();

        e.stroke_from_empty = true;
        let before = e.scene.active().mesh.positions.clone();
        e.pointer = Some(corner);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::PendingStroke));
        e.pointer_moved(Vec2::new(200.0, 150.0));
        assert!(matches!(e.drag, Drag::PendingStroke), "still off the model");
        for i in 0..=20 {
            e.pointer_moved(Vec2::new(250.0 + i as f32 * 10.0, 300.0));
        }
        assert!(e.is_stroking(), "the stroke starts on reaching the model");
        e.pointer_up();
        assert_ne!(e.scene.active().mesh.positions, before);
        assert_eq!(e.history.undo_labels().count(), 1);
        // Ctrl+drag on empty space still makes a selection.
        e.modifiers.ctrl = true;
        e.pointer = Some(corner);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Select { .. }));
        e.cancel_drag();
    }

    #[test]
    fn shift_orbit_snaps_to_45_degrees() {
        let mut e = editor();
        e.pointer = Some(Vec2::new(20.0, 20.0));
        e.modifiers.shift = true;
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Orbit));
        for i in 1..=30 {
            e.pointer_moved(Vec2::new(20.0 + i as f32 * 3.0, 20.0 + i as f32));
            let q = std::f32::consts::FRAC_PI_4;
            assert!(((e.camera.yaw / q) - (e.camera.yaw / q).round()).abs() < 1e-4, "yaw {}", e.camera.yaw);
        }
        assert!(e.camera.yaw.abs() > 0.1, "a long drag reaches the next step");
        e.pointer_up();
        // Without Shift, orbiting is free again.
        e.modifiers.shift = false;
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(e.pointer.unwrap() + Vec2::new(7.0, 0.0));
        let q = std::f32::consts::FRAC_PI_4;
        assert!(((e.camera.yaw / q) - (e.camera.yaw / q).round()).abs() > 1e-3);
    }

    #[test]
    fn importing_a_file_with_objects_adds_one_piece_each() {
        let dir = std::env::temp_dir().join(format!("oxy-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("figure.obj");
        std::fs::write(&p, "o Body\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\no Arm\nv 2 0 0\nv 3 0 0\nv 2 1 0\nf 4 5 6\n")
            .unwrap();
        let mut e = editor();
        e.import(&p);
        let names: Vec<&str> = e.scene.pieces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Sphere", "Body", "Arm"]);
        assert_eq!(e.scene.active().name, "Body");
        assert!(e.status.contains("2 pieces"), "{}", e.status);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1, "one undo step removes the whole import");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn import_inspection_tracks_findings_through_fit_undo_and_tab_switches() {
        let dir = import_dir("inspection");
        let sheet = dir.join("b-sheet.obj");
        std::fs::write(&sheet, tri_obj("Sheet", 0, 60)).unwrap();
        let closed = dir.join("a-closed.obj");
        let mut file = std::fs::File::create(&closed).unwrap();
        oxy_io::write_obj(&primitives::cube(2, 0.65), &mut file).unwrap();
        drop(file);

        let mut ed = editor();
        ed.import_paths(&[sheet, closed.clone()]);
        assert!(ed.status.contains("See Inspect import"), "{}", ed.status);
        let active = ed.scene.active().id;
        let snapshot = |ed: &Editor| {
            ed.imported_topology_findings()
                .map(|(_, piece, report)| (piece.name.clone(), report.topology.boundary_edge_count))
                .collect::<Vec<_>>()
        };
        let expected = vec![("Sheet".to_string(), 3)];
        assert_eq!(snapshot(&ed), expected);
        assert_eq!(ed.scene.active().id, active, "inspection does not change selection");
        let fitted_id = ed.imported_topology_findings().next().unwrap().1.id;
        ed.undo();
        assert_eq!(snapshot(&ed), expected);
        assert_ne!(ed.imported_topology_findings().next().unwrap().1.id, fitted_id);
        ed.undo();
        assert!(snapshot(&ed).is_empty());

        ed.redo();
        ed.redo();
        assert_eq!(snapshot(&ed), expected);
        let first_tab = ed.active_document;
        ed.new_tab("empty");
        assert!(snapshot(&ed).is_empty());
        ed.import(&closed);
        assert!(snapshot(&ed).is_empty());
        assert!(!ed.status.contains("See Inspect import"));
        ed.switch_tab(first_tab);
        assert_eq!(snapshot(&ed), expected);
        ed.show_import_inspection = true;
        let reloaded = Scene::from_data(ed.scene.to_data()).unwrap();
        ed.replace_document(reloaded, None);
        assert!(snapshot(&ed).is_empty());
        assert!(!ed.show_import_inspection);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn import_repair_targets_its_row_and_updates_the_report_through_undo() {
        let dir = import_dir("repair");
        let path = dir.join("double.obj");
        std::fs::write(&path, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\nf 3 2 1\n").unwrap();
        let mut ed = editor();
        ed.import(&path);
        let (_, piece, initial) = ed.imported_topology_findings().next().unwrap();
        let id = piece.id;
        let initial = initial.clone();
        assert_eq!(initial.duplicate_triangles, 1);

        ed.scene.set_active(0);
        let active = ed.scene.active().id;
        ed.repair_import_piece(id, topo::ImportRepairAction::Faces);
        assert!(ed.job.is_some());
        wait_job(&mut ed);
        assert_eq!(ed.scene.active().id, active);
        let (_, piece, report) = ed.imported_topology_findings().next().unwrap();
        assert_eq!(piece.mesh.triangle_count(), 1);
        assert_eq!(report.duplicate_triangles, 0);
        assert_eq!(report.topology.boundary_edge_count, 3);

        ed.undo();
        let (_, piece, report) = ed.imported_topology_findings().next().unwrap();
        assert_eq!(piece.mesh.triangle_count(), 2);
        assert_eq!(*report, initial);
        ed.redo();
        assert_eq!(ed.imported_topology_findings().next().unwrap().2.duplicate_triangles, 0);

        ed.undo();
        let revision = ed.history.revision();
        ed.repair_import_piece(id, topo::ImportRepairAction::Faces);
        ed.scene.get_mut(id).unwrap().mesh.mark_all_dirty();
        wait_job(&mut ed);
        assert!(ed.status.contains("piece changed"), "{}", ed.status);
        assert_eq!(ed.history.revision(), revision);
        assert_eq!(ed.scene.get(id).unwrap().mesh.triangle_count(), 2);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn an_import_far_out_of_scale_is_scaled_by_a_power_of_ten() {
        assert_eq!(import_unit_scale(3.0, 2.0), None, "close enough: kept as it is");
        assert_eq!(import_unit_scale(15.0, 2.0), None, "within 8x");
        assert_eq!(import_unit_scale(60.0, 2.0), Some(0.1), "millimetres next to the 2-unit sphere");
        assert_eq!(import_unit_scale(180.0, 2.0), Some(0.01));
        assert_eq!(import_unit_scale(0.02, 2.0), Some(100.0), "much smaller");
        assert_eq!(import_unit_scale(60.0, f32::NEG_INFINITY), None, "empty scene");
        assert_eq!(import_unit_scale(0.0, 2.0), None);
    }

    #[test]
    fn importing_a_huge_mesh_fits_it_to_the_scene_and_undo_keeps_the_original() {
        let dir = std::env::temp_dir().join(format!("oxy-import-scale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A 60-unit triangle, as from a file in millimetres, next to the
        // 2-unit starting sphere; then a 5-unit part from the same source.
        let big = dir.join("head.obj");
        std::fs::write(&big, "v 0 0 0\nv 60 0 0\nv 0 60 0\nf 1 2 3\n").unwrap();
        let small = dir.join("eye.obj");
        std::fs::write(&small, "v 10 10 0\nv 15 10 0\nv 10 15 0\nf 1 2 3\n").unwrap();
        let size = |e: &Editor, i: usize| {
            let b = e.scene.pieces[i].mesh.bounds();
            (b.max - b.min).max_element()
        };
        let mut e = editor();
        e.import(&big);
        assert_eq!(e.scene.pieces.len(), 2);
        assert!((size(&e, 1) - 6.0).abs() < 1e-4, "scaled by 0.1: {}", size(&e, 1));
        assert!(e.status.contains("scaled by 0.1"), "{}", e.status);
        let center = e.scene.pieces[1].symmetry_center.unwrap();
        // The second part uses the same factor although it alone would not
        // be out of scale, so the two still fit together.
        e.import(&small);
        assert!((size(&e, 2) - 0.5).abs() < 1e-4, "same factor: {}", size(&e, 2));
        let eye = e.scene.pieces[2].mesh.bounds().min;
        assert!((eye - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-4, "scaled about the origin: {eye:?}");
        // One undo keeps the part at its original size, the next removes it.
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert!((size(&e, 2) - 5.0).abs() < 1e-4, "original size: {}", size(&e, 2));
        e.undo();
        assert_eq!(e.scene.pieces.len(), 2);
        e.undo();
        assert!((size(&e, 1) - 60.0).abs() < 1e-3, "original size: {}", size(&e, 1));
        assert!((e.scene.pieces[1].symmetry_center.unwrap() - center * 10.0).length() < 1e-3, "centre restored too");
        // A new document forgets the factor.
        e.replace_document(Scene::new(Piece::new("Ball", primitives::icosphere(2, 1.0))), None);
        assert_eq!(e.import_scale, None);
        std::fs::remove_dir_all(dir).ok();
    }

    fn tri_obj(object: &str, origin: i32, span: i32) -> String {
        format!("o {object}\nv {origin} 0 0\nv {} 0 0\nv {origin} {span} 0\nf 1 2 3\n", origin + span)
    }

    fn import_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oxy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn import_paths_are_sorted_by_name_because_dialogs_do_not_promise_click_order() {
        let paths = vec![PathBuf::from("/tmp/Zed.OBJ"), PathBuf::from("/tmp/aye.obj"), PathBuf::from("/tmp/Mid.obj")];
        let names: Vec<_> =
            order_import_paths(&paths).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["aye.obj", "Mid.obj", "Zed.OBJ"]);
        let same = vec![PathBuf::from("/b/part.obj"), PathBuf::from("/a/part.obj")];
        assert_eq!(order_import_paths(&same)[0], PathBuf::from("/a/part.obj"));
    }

    #[test]
    fn importing_several_files_adds_every_piece_in_name_order_as_one_undo() {
        let dir = import_dir("import-many");
        let z = dir.join("z.obj");
        let a = dir.join("a.obj");
        let m = dir.join("m.obj");
        std::fs::write(&z, tri_obj("Zed", 0, 1)).unwrap();
        std::fs::write(&a, tri_obj("Aye", 2, 1)).unwrap();
        std::fs::write(&m, tri_obj("Mid", 4, 1)).unwrap();
        let mut e = editor();
        e.show_welcome = true;
        // Passed in click order that is not name order. The dialog and a
        // drop both go through import_paths, which sorts by name.
        e.import_paths(&[z.clone(), a.clone(), m.clone()]);
        let names: Vec<&str> = e.scene.pieces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Sphere", "Aye", "Mid", "Zed"]);
        assert_eq!(e.scene.active().name, "Aye", "the first file in name order is active");
        assert!(e.status.contains("3 files"), "{}", e.status);
        assert_eq!(e.history.undo_labels().collect::<Vec<_>>(), ["Import"]);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1, "one undo removes every file in the batch");
        e.redo();
        assert_eq!(e.scene.pieces.len(), 4);
        // A drop of the same files is the same batch, and closes Home.
        e.undo();
        e.show_welcome = true;
        e.open_dropped(&[z, m, a]);
        assert!(!e.show_welcome);
        let names: Vec<&str> = e.scene.pieces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Sphere", "Aye", "Mid", "Zed"]);
        assert_eq!(e.history.undo_labels().collect::<Vec<_>>(), ["Import"]);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn shift_smooth_respects_quad_edges_on_obj_fbx_and_linked_meshes() {
        let dir = import_dir("import-smooth-quads");
        let obj = dir.join("grid.obj");
        let fbx = dir.join("grid.fbx");
        let link = dir.join("grid.oxylink.json");
        std::fs::write(
            &obj,
            "v -1 -1 0\nv 0 -1 0\nv 1 -1 0\nv -1 0 0\nv 0 0 0.2\nv 1 0 0\nv -1 1 0\nv 0 1 0\nv 1 1 0\n\
             f 1 2 5 4\nf 5 2 3 6\nf 4 5 8 7\nf 5 6 9 8\n",
        )
        .unwrap();
        std::fs::write(
            &fbx,
            r#"; FBX 7.4.0 project file
FBXHeaderExtension: {
    FBXHeaderVersion: 1003
    FBXVersion: 7400
}
Objects: {
    Model: 100, "Model::Grid", "Mesh" {
    }
    Geometry: 200, "Geometry::", "Mesh" {
        Vertices: *27 {
            a: -1,-1,0, 0,-1,0, 1,-1,0, -1,0,0, 0,0,0.2, 1,0,0, -1,1,0, 0,1,0, 1,1,0
        }
        PolygonVertexIndex: *16 {
            a: 0,1,4,-4, 4,1,2,-6, 3,4,7,-7, 4,5,8,-8
        }
    }
}
Connections: {
    C: "OO",200,100
}
"#,
        )
        .unwrap();
        std::fs::write(
            &link,
            r#"{"format":"oxybrush-link","version":1,"app":"Blender","objects":[
                {"name":"Grid","obj":"grid.obj","result":"out/grid.obj",
                 "matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]}"#,
        )
        .unwrap();

        for (path, axis) in [(&obj, Vec3::Z), (&fbx, Vec3::Z), (&link, Vec3::Y)] {
            let mut e = editor();
            e.scene.pieces[0].visible = false;
            if path == &link {
                e.open_link_now(path);
                assert!(e.bridge.is_some(), "{}", e.status);
            } else {
                e.import(path);
            }
            let mesh = &e.scene.active().mesh;
            assert_eq!(mesh.known_polygons().unwrap().0.len(), 4);
            let before = mesh.positions.clone();
            let bounds = mesh.bounds();
            let spike = before.iter().position(|p| p.dot(axis) > 0.1).unwrap();
            e.camera.frame(bounds);
            e.view_from_axis(axis);
            center(&mut e);
            e.modifiers.shift = true;
            e.pointer_down(PointerButton::Primary);
            e.pointer_up();
            let p = e.scene.active().mesh.positions[spike];
            assert!(p.dot(axis) < before[spike].dot(axis), "{path:?}: the brush lowers the spike");
            assert!(p.cross(axis).length() < 1e-6, "{path:?}: the spike stays in its edge loop");
            e.undo();
            assert_eq!(e.scene.active().mesh.positions, before, "{path:?}");
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_bad_file_among_good_ones_is_skipped_and_the_rest_are_one_undo() {
        let dir = import_dir("import-bad");
        let a = dir.join("a.obj");
        let bad = dir.join("bad.obj");
        let z = dir.join("z.obj");
        std::fs::write(&a, tri_obj("Aye", 0, 1)).unwrap();
        std::fs::write(&bad, "this is not a mesh\n").unwrap();
        std::fs::write(&z, tri_obj("Zed", 3, 1)).unwrap();
        let mut e = editor();
        e.import_paths(&[z, bad, a]);
        let names: Vec<&str> = e.scene.pieces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Sphere", "Aye", "Zed"]);
        assert!(e.status.contains("bad.obj"), "{}", e.status);
        assert!(e.status.starts_with("Imported"), "{}", e.status);
        assert_eq!(e.history.undo_labels().collect::<Vec<_>>(), ["Import"]);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        e.redo();
        assert_eq!(e.scene.pieces.len(), 3);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_batch_is_fitted_with_one_factor_so_relative_sizes_stay() {
        let dir = import_dir("import-batch-scale");
        // 5 units on its own is within 8× of the 2-unit sphere, so it would
        // not be scaled. 60 units would. Together they must share one factor
        // from the batch's overall size, or the eye would stay five times
        // too big next to the head.
        let eye = dir.join("eye.obj");
        let head = dir.join("head.obj");
        std::fs::write(&eye, tri_obj("Eye", 10, 5)).unwrap();
        std::fs::write(&head, tri_obj("Head", 0, 60)).unwrap();
        let size = |e: &Editor, i: usize| {
            let b = e.scene.pieces[i].mesh.bounds();
            (b.max - b.min).max_element()
        };
        let mut e = editor();
        e.import_paths(&[head, eye]);
        assert_eq!(e.scene.pieces.len(), 3);
        assert!((size(&e, 1) - 0.5).abs() < 1e-4, "eye scaled by the batch factor: {}", size(&e, 1));
        assert!((size(&e, 2) - 6.0).abs() < 1e-4, "head scaled by the same factor: {}", size(&e, 2));
        let eye_min = e.scene.pieces[1].mesh.bounds().min;
        // The triangle sits on y = 0, x = 10..15. Scaling about the origin
        // by 0.1 puts that corner at x = 1, not a translation of the piece.
        assert!((eye_min - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-3, "scaled about the origin: {eye_min:?}");
        assert!(e.status.contains("scaled by 0.1"), "{}", e.status);
        assert!(e.status.contains("relative"), "{}", e.status);
        assert_eq!(e.import_scale, Some(0.1));
        let labels: Vec<_> = e.history.undo_labels().collect();
        assert_eq!(labels, ["Import", "Fit import to scene"]);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert!((size(&e, 1) - 5.0).abs() < 1e-3, "one undo restores the whole batch: {}", size(&e, 1));
        assert!((size(&e, 2) - 60.0).abs() < 1e-3, "head restored with it: {}", size(&e, 2));
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1, "the next undo removes every file");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn importing_into_an_empty_scene_works_and_undo_clears_it() {
        let dir = import_dir("import-empty");
        let a = dir.join("a.obj");
        let z = dir.join("z.obj");
        std::fs::write(&a, tri_obj("Aye", 0, 1)).unwrap();
        std::fs::write(&z, tri_obj("Zed", 2, 1)).unwrap();
        let mut e = editor();
        e.scene.pieces.clear();
        e.import_paths(&[z.clone(), a.clone()]);
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.pieces[0].name, "Aye");
        assert_eq!(e.scene.pieces[1].name, "Zed");
        assert!(!e.status.contains("scaled"), "an empty scene has no size to fit to: {}", e.status);
        e.undo();
        assert!(e.scene.pieces.is_empty(), "undo returns to the empty scene");
        e.redo();
        assert_eq!(e.scene.pieces.len(), 2);
        // A single huge file into an empty scene is not fitted either.
        e.scene.pieces.clear();
        e.history.clear();
        e.import_scale = None;
        let huge = dir.join("huge.obj");
        std::fs::write(&huge, tri_obj("Huge", 0, 60)).unwrap();
        e.import(&huge);
        assert_eq!(e.scene.pieces.len(), 1);
        let b = e.scene.pieces[0].mesh.bounds();
        assert!(((b.max - b.min).max_element() - 60.0).abs() < 1e-3, "kept the file's size");
        assert!(e.import_scale.is_none());
        e.undo();
        assert!(e.scene.pieces.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_large_import_runs_as_a_background_job_and_undoes_as_one_step() {
        let dir = import_dir("import-job");
        let mut big = String::from("o Big\n# ");
        big.push_str(&"a".repeat(IMPORT_BACKGROUND_BYTES as usize));
        big.push_str("\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n");
        let big_path = dir.join("big.obj");
        std::fs::write(&big_path, big).unwrap();
        let small = dir.join("small.obj");
        std::fs::write(&small, tri_obj("Small", 2, 1)).unwrap();
        let bad = dir.join("bad.obj");
        std::fs::write(&bad, "nope\n").unwrap();
        let mut e = editor();
        e.import_paths(&[small, big_path, bad]);
        assert!(e.job.is_some(), "the read is still running, or waiting to be applied");
        assert!(e.job.as_ref().unwrap().label.contains("Importing"), "{}", e.job.as_ref().unwrap().label);
        assert_eq!(e.scene.pieces.len(), 1, "nothing is added until the job finishes");
        wait_job(&mut e);
        let names: Vec<&str> = e.scene.pieces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Sphere", "Big", "Small"]);
        assert!(e.status.contains("bad.obj"), "{}", e.status);
        assert_eq!(
            e.imported_topology_findings()
                .map(|(_, piece, report)| (piece.name.as_str(), report.topology.boundary_edge_count))
                .collect::<Vec<_>>(),
            [("Big", 3), ("Small", 3)]
        );
        assert_eq!(e.history.undo_labels().collect::<Vec<_>>(), ["Import"]);
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_new_tab_starts_with_the_material_preferences_say() {
        use crate::matcaps::CustomMatcap;
        use crate::settings::NewTabMaterial;
        let px = |v: u8| Arc::new(vec![v; (oxy_render::MATCAP_SIZE * oxy_render::MATCAP_SIZE * 4) as usize]);
        let mut e = Editor::default();
        e.show_welcome = false;
        // By default a new tab keeps the current tab's material.
        assert_eq!(e.new_tab_material, NewTabMaterial::Current);
        e.matcap = MatcapPreset::Jade;
        e.add_tab("sphere");
        assert_eq!((e.matcap, e.custom_matcap), (MatcapPreset::Jade, None), "same as the tab you were in");
        e.add_custom_matcap(CustomMatcap { name: "Wax".into(), pixels: px(10) });
        assert!(e.custom_matcap.is_some());
        e.add_tab("cube");
        assert_eq!(e.material_label(), "Wax", "a custom matcap carries over too");
        // Default material: as before this option.
        e.new_tab_material = NewTabMaterial::Default;
        e.add_tab("sphere");
        assert_eq!((e.matcap, e.custom_matcap), (MatcapPreset::Terracotta, None));
        // A chosen one: built in, then custom by name.
        e.new_tab_material = NewTabMaterial::Chosen;
        e.new_tab_matcap = MatcapPreset::GreyClay;
        e.add_tab("sphere");
        assert_eq!((e.matcap, e.custom_matcap), (MatcapPreset::GreyClay, None));
        e.new_tab_custom_matcap = "Wax".into();
        e.add_tab("sphere");
        assert_eq!(e.material_label(), "Wax");
        // A custom name that isn't loaded falls back to the built-in choice.
        e.new_tab_custom_matcap = "Gone".into();
        e.add_tab("sphere");
        assert_eq!((e.matcap, e.custom_matcap), (MatcapPreset::GreyClay, None));
        // The other tabs keep theirs.
        assert_eq!(e.documents[0].matcap, MatcapPreset::Jade);
        // Closing the last tab starts a fresh one with the chosen material too.
        while e.documents.len() > 1 {
            e.perform_close_tab(0);
        }
        e.new_tab_custom_matcap.clear();
        e.perform_close_tab(0);
        assert_eq!(e.matcap, MatcapPreset::GreyClay);
        // Saved with the settings.
        let s = e.settings();
        assert_eq!((s.new_tab_material, s.new_tab_matcap), (NewTabMaterial::Chosen, MatcapPreset::GreyClay));
        let mut f = Editor::default();
        f.apply_settings(&s);
        assert_eq!(f.new_tab_material, NewTabMaterial::Chosen);
    }

    #[test]
    fn custom_matcaps_are_remembered_by_name() {
        use crate::matcaps::CustomMatcap;
        let px = |v: u8| Arc::new(vec![v; (oxy_render::MATCAP_SIZE * oxy_render::MATCAP_SIZE * 4) as usize]);
        let mut e = Editor::default();
        e.add_custom_matcap(CustomMatcap { name: "Wax".into(), pixels: px(10) });
        e.add_custom_matcap(CustomMatcap { name: "Chalk".into(), pixels: px(200) });
        assert_eq!(e.material_label(), "Chalk");
        let s = e.settings();
        assert_eq!(s.custom_matcap, "Chalk");
        // Next start: the library loads first, then settings pick the same one.
        let mut f = Editor::default();
        f.custom_matcaps = e.custom_matcaps.clone();
        f.apply_settings(&s);
        assert_eq!(f.custom_matcap, Some(1));
        // Removing an earlier matcap keeps the selection on the same one.
        f.remove_custom_matcap(0);
        assert_eq!(f.material_label(), "Chalk");
        f.remove_custom_matcap(0);
        assert_eq!(f.custom_matcap, None);
        assert_eq!(f.material_label(), f.matcap.label());
        // A remembered matcap that is gone falls back to the built-in one.
        let mut g = Editor::default();
        g.apply_settings(&s);
        assert_eq!(g.custom_matcap, None);
    }

    #[test]
    fn split_by_groups_and_parts_then_undo() {
        // Two loose spheres in one piece, one group each by islands.
        let a = primitives::icosphere(2, 1.0).to_data();
        let mut data = a.clone();
        let n = a.positions.len() as u32;
        data.positions.extend(a.positions.iter().map(|p| *p + Vec3::X * 4.0));
        data.triangles.extend(a.triangles.iter().map(|t| t.map(|v| v + n)));
        let mut e = Editor::default();
        e.scene = Scene::new(Piece::new("Pair", Mesh::from_data(data)));
        let total = e.scene.triangle_count();
        e.split_active(false);
        assert_eq!(e.scene.pieces.len(), 1, "one face group: nothing to split");
        e.split_active(true);
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.triangle_count(), total);
        assert_eq!(e.scene.pieces[1].name, "Pair part 2");
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.pieces[0].name, "Pair");
        e.redo();
        assert_eq!(e.scene.pieces.len(), 2);
        // By face groups.
        e.undo();
        e.edit_faces("Group by islands", Mesh::groups_from_islands);
        e.split_active(false);
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn lod_chain_adds_halving_pieces_in_the_background() {
        let mut e = editor();
        let base = e.scene.active().mesh.triangle_count();
        e.make_lod_chain(3);
        wait_job(&mut e);
        let names: Vec<&str> = e.scene.pieces.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Sphere", "Sphere LOD1", "Sphere LOD2", "Sphere LOD3"]);
        for (level, p) in e.scene.pieces.iter().enumerate().skip(1) {
            let target = base >> level;
            let got = p.mesh.triangle_count();
            assert!(got <= target + target / 10 + 8, "LOD{level}: {got} for target {target}");
        }
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1, "one undo removes the whole chain");
    }

    #[test]
    fn export_keeps_pieces_and_leaves_out_hidden_ones() {
        let dir = std::env::temp_dir().join(format!("oxy-app-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = editor();
        e.add_primitive("cube");
        e.scene.pieces[0].visible = false;
        let path = dir.join("out.glb");
        e.export(&path);
        assert!(e.status.contains("1 pieces"), "{}", e.status);
        assert!(path.exists());
        std::fs::remove_dir_all(dir).ok();
    }
    #[test]
    fn right_click_opens_the_quick_menu_and_right_drag_pans() {
        let mut e = editor();
        let p = Vec2::new(400.0, 300.0);
        e.pointer = Some(p);
        e.pointer_down(PointerButton::Secondary);
        e.pointer_up();
        assert_eq!(e.quick_menu, Some(QuickMenu { pos: p, held: false }));
        e.quick_menu = None;
        let target = e.camera.target;
        e.pointer_down(PointerButton::Secondary);
        for i in 1..=10 {
            e.pointer_moved(p + Vec2::new(i as f32 * 6.0, 0.0));
        }
        e.pointer_up();
        assert!(e.quick_menu.is_none(), "a drag pans instead");
        assert_ne!(e.camera.target, target);
    }

    #[test]
    fn grab_through_reaches_the_back_of_the_model() {
        let back_moved = |through: bool| {
            let mut e = editor();
            e.brush_kind = BrushKind::Grab;
            e.grab_through = through;
            e.symmetry.x = false;
            let before = e.scene.active().mesh.positions.clone();
            drag(&mut e, Vec2::new(400.0, 300.0), Vec2::new(440.0, 300.0));
            let fwd = e.camera.forward();
            let mesh = &e.scene.active().mesh;
            mesh.positions.iter().zip(&before).filter(|(p, q)| q.dot(fwd) > 0.5 && (**p - **q).length() > 1e-4).count()
        };
        assert_eq!(back_moved(false), 0);
        assert!(back_moved(true) > 10);
    }

    #[test]
    fn focal_length_is_remembered_and_leaves_zoom_working() {
        let mut e = editor();
        let vp = Vec2::new(e.canvas[2], e.canvas[3]);
        let on_plane = e.camera.target + e.camera.up() * 0.4;
        let before = e.camera.project(on_plane, vp).unwrap();
        e.set_focal_mm(18.0);
        let after = e.camera.project(on_plane, vp).unwrap();
        assert!(before.distance(after) < 0.5, "{before} -> {after}");
        assert!((e.focal_mm - 18.0).abs() < 1e-4);
        assert!(e.status.contains("18.00"));
        assert!((e.camera.fov_y - oxy_render::fov_y_from_focal_mm(18.0)).abs() < 1e-5);

        // Orthographic framing does not move when the lens changes.
        e.camera.orthographic = true;
        let ortho = e.camera.project(on_plane, vp).unwrap();
        e.set_focal_mm(135.0);
        let ortho_after = e.camera.project(on_plane, vp).unwrap();
        assert!(ortho.distance(ortho_after) < 0.05, "{ortho} -> {ortho_after}");
        assert!(e.status.contains("Orthographic"));

        e.reset_focal_length();
        assert!((e.camera.fov_y - oxy_render::DEFAULT_FOV_Y).abs() < 1e-6);
        assert!((e.focal_mm - oxy_render::default_focal_mm()).abs() < 1e-6);

        e.camera.orthographic = false;
        e.set_focal_mm(50.0);
        let saved = e.settings();
        assert!((saved.focal_mm - 50.0).abs() < 1e-4);
        let mut next = editor();
        let span = next.camera.distance * (next.camera.fov_y * 0.5).tan();
        next.apply_settings(&saved);
        assert!((next.focal_mm - 50.0).abs() < 1e-4);
        assert!((next.camera.fov_y - oxy_render::fov_y_from_focal_mm(50.0)).abs() < 1e-5);
        let span_after = next.camera.distance * (next.camera.fov_y * 0.5).tan();
        assert!((span - span_after).abs() / span < 1e-3, "loading a lens keeps the framed size");
        // The wheel still zooms.
        next.camera.zoom(1.0);
        let zoomed = next.camera.distance * (next.camera.fov_y * 0.5).tan();
        assert!(zoomed < span_after * 0.95);

        // Out of range clamps; the default text value is not a second lens.
        e.set_focal_mm(1.0);
        assert!((e.focal_mm - 15.0).abs() < 1e-4);
        e.set_focal_mm(9_999.0);
        assert!((e.focal_mm - 200.0).abs() < 1e-3);
        e.set_focal_mm(f32::NAN);
        assert!((e.focal_mm - oxy_render::default_focal_mm()).abs() < 1e-6);
    }

    #[test]
    fn right_drag_preset_zooms_in_when_dragged_down_and_f_frames_the_active_piece() {
        let mut e = editor();
        e.keymap.apply_navigation_preset(crate::keymap::Preset::RightDrag);
        assert!(e.keymap.zoom_drag_down_in);
        let zoom_drag = |e: &mut Editor, dy: f32| {
            e.modifiers.ctrl = true;
            e.pointer = Some(Vec2::new(400.0, 300.0));
            e.pointer_down(PointerButton::Secondary);
            assert!(matches!(e.drag, Drag::Zoom));
            e.pointer_moved(Vec2::new(400.0, 300.0 + dy));
            e.pointer_up();
            e.modifiers.ctrl = false;
        };
        let d0 = e.camera.distance;
        zoom_drag(&mut e, 80.0);
        assert!(e.camera.distance < d0, "dragging down zooms in, as in ZBrush");
        // The other presets keep drag up = zoom in; the setting is saved.
        let mut e2 = editor();
        e2.keymap.apply_navigation_preset(crate::keymap::Preset::MmbOrbit);
        assert!(!e2.keymap.zoom_drag_down_in);
        let text = e.keymap.to_text();
        assert!(text.contains("zoom_drag_down_in = true"));
        assert!(crate::keymap::Keymap::from_text(&text).zoom_drag_down_in);

        // The wheel can be inverted too, and that is saved.
        e.pointer = Some(Vec2::new(400.0, 300.0));
        let d1 = e.camera.distance;
        e.scroll(1.0);
        let normal_in = e.camera.distance < d1;
        e.keymap.invert_wheel_zoom = true;
        let d2 = e.camera.distance;
        e.scroll(1.0);
        assert_eq!(e.camera.distance < d2, !normal_in, "inverted wheel zooms the other way");
        assert!(crate::keymap::Keymap::from_text(&e.keymap.to_text()).invert_wheel_zoom);

        // F frames the active piece: a small second piece far away fills the view.
        e.add_primitive("cube");
        let piece = e.scene.active_mut();
        let mut data = piece.mesh.to_data();
        data.positions.iter_mut().for_each(|p| *p = *p * 0.1 + Vec3::new(6.0, 0.0, 0.0));
        piece.mesh = Mesh::from_data(data);
        let small = e.scene.active().mesh.bounds();
        e.perform_command(CommandId::Frame);
        assert!(e.camera.target.distance(small.center()) < 1e-4, "centred on the active piece");
        let framed = e.camera.distance;
        e.perform_command(CommandId::FrameAll);
        assert!(e.camera.distance > framed * 5.0, "Alt+F frames everything");
        assert!(e.keymap.command_for(crate::keymap::Chord::parse("alt+f").unwrap()) == Some(CommandId::FrameAll));
    }

    #[test]
    fn mmb_preset_orbits_pans_and_zooms_with_the_middle_button() {
        let mut e = editor();
        e.keymap.apply_navigation_preset(crate::keymap::Preset::MmbOrbit);
        // Sculpting is unchanged: Alt still inverts.
        e.modifiers.alt = true;
        assert_eq!(e.effective_brush(), (BrushKind::Draw, true));
        e.modifiers = Modifiers::default();

        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Middle);
        assert!(matches!(e.drag, Drag::Orbit));
        e.pointer_up();

        e.modifiers.shift = true;
        e.pointer_down(PointerButton::Middle);
        assert!(matches!(e.drag, Drag::Pan), "shift+middle pans");
        e.pointer_up();

        e.modifiers = Modifiers { ctrl: true, ..Default::default() };
        let distance = e.camera.distance;
        e.pointer_down(PointerButton::Middle);
        assert!(matches!(e.drag, Drag::Zoom));
        e.pointer_moved(Vec2::new(400.0, 200.0));
        assert!(e.camera.distance < distance, "dragging up zooms in");
        e.pointer_up();

        // Left-drag on empty space still orbits, so the old gesture keeps working.
        e.modifiers = Modifiers::default();
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::Orbit));
    }

    #[test]
    fn ctrl_carve_masks_with_alt_and_uses_empty_space_for_the_mask() {
        let mut e = editor();
        e.keymap.use_ctrl_carve();
        assert_eq!(e.effective_brush(), (BrushKind::Draw, false));
        e.modifiers.ctrl = true;
        assert_eq!(e.effective_brush(), (BrushKind::Draw, true), "Ctrl carves");
        e.modifiers = Modifiers { alt: true, ..Default::default() };
        assert_eq!(e.effective_brush(), (BrushKind::Mask, false), "Alt masks");
        e.modifiers.ctrl = true;
        assert_eq!(e.effective_brush(), (BrushKind::Mask, true), "Ctrl+Alt erases the mask");

        e.modifiers = Modifiers { alt: true, ..Default::default() };
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert!(e.scene.active().mesh.mask.iter().any(|&m| m > 0.0), "Alt+drag on the mesh masks");

        let before = e.scene.active().mesh.mask.clone();
        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert_ne!(before, e.scene.active().mesh.mask, "Alt+click on empty space inverts the mask");

        e.pointer = Some(Vec2::new(5.0, 5.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(80.0, 80.0));
        e.pointer_up();
        assert!(e.scene.active().mesh.mask.iter().all(|&m| m == 0.0), "Alt+drag on empty space clears the mask");
    }

    #[test]
    fn rebound_view_command_snaps_without_a_numpad() {
        let mut e = editor();
        e.camera.yaw = 1.0;
        e.keymap.set_chord(CommandId::ViewFront, Some(0), crate::keymap::Chord::parse("h").unwrap());
        assert_eq!(e.keymap.command_for(crate::keymap::Chord::parse("h").unwrap()), Some(CommandId::ViewFront));
        assert!(e.keymap.command_for(crate::keymap::Chord::parse("numpad1").unwrap()).is_none());
        e.perform_command(CommandId::ViewFront);
        assert_eq!(e.camera.yaw, 0.0);
        e.perform_command(CommandId::ViewBack);
        assert!((e.camera.yaw - std::f32::consts::PI).abs() < 1e-5);
    }

    #[test]
    fn touch_buttons_keep_their_jobs_when_the_keys_move() {
        let mut e = Editor::default();
        e.keymap.use_ctrl_carve();
        e.touch_modifiers.ctrl = true;
        assert_eq!(e.effective_brush(), (BrushKind::Mask, false), "the on-screen Mask button still masks");
        e.touch_modifiers = Modifiers { alt: true, ..Default::default() };
        assert_eq!(e.effective_brush(), (BrushKind::Draw, true), "the on-screen Invert button still inverts");
    }

    #[test]
    fn mask_extract_previews_then_creates_piece_on_accept() {
        let mut e = Editor::default();
        assert_eq!(e.scene.pieces.len(), 1);

        // Without a mask there is nothing to preview, with a helpful status.
        e.begin_extract();
        assert!(e.extract_preview.is_none());
        assert!(e.status.contains("Nothing to extract"));

        // Mask upper hemisphere
        let active = e.scene.active_mut();
        for (i, p) in active.mesh.positions.iter().enumerate() {
            if p.y > 0.2 {
                active.mesh.mask[i] = 1.0;
            }
        }

        // Extract shows a preview only: no new piece, nothing to undo yet.
        (e.extract_thickness, e.extract_smooth) = (0.02, 1);
        let revision = e.history.revision();
        e.begin_extract();
        let thin = e.extract_preview.as_ref().expect("preview").mesh.bounds();
        assert_eq!(e.scene.pieces.len(), 1, "nothing added while previewing");
        assert_eq!(e.history.revision(), revision);
        assert!(e.preview_mesh_mut().is_some(), "the preview is drawn");

        // Changing the thickness rebuilds the preview live.
        e.extract_thickness = 0.08;
        e.update_extract_preview();
        let thick = e.extract_preview.as_ref().expect("preview").mesh.bounds();
        assert!(thick.max.y - thick.min.y > thin.max.y - thin.min.y, "a thicker shell is taller");

        // Cancel leaves the scene alone.
        e.cancel_extract();
        assert!(e.extract_preview.is_none());
        assert_eq!(e.scene.pieces.len(), 1);

        // Accept adds the piece, as one undo step.
        e.extract_smooth = 2;
        e.begin_extract();
        e.accept_extract();
        assert!(e.extract_preview.is_none());
        assert_eq!(e.scene.pieces.len(), 2, "extracted piece added to scene");
        assert_eq!(e.scene.active_index(), 1, "extracted piece is now active");
        let extracted = e.scene.active();
        assert!(extracted.name.contains("extract"));
        assert!(extracted.mesh.vertex_count() > 0);
        assert!(extracted.mesh.mask.iter().all(|&m| m == 0.0), "extracted piece mask is clear");

        // Undo removes extracted piece
        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.active_index(), 0);

        // Redo puts extracted piece back
        e.redo();
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.active_index(), 1);

        // Selecting another piece drops a preview instead of extracting from it.
        e.scene.set_active(0);
        e.begin_extract();
        assert!(e.extract_preview.is_some());
        e.scene.set_active(1);
        e.update_extract_preview();
        assert!(e.extract_preview.is_none());
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn floor_grid_follows_the_visible_pieces() {
        let mut e = Editor::default();
        let a = e.floor(&e.camera).expect("a floor under the sphere");
        let b = e.scene.bounds();
        assert!(a.height < b.min.y && a.height > b.min.y - 0.05);
        // Moving the model up moves the floor with it.
        let mesh = &mut e.scene.active_mut().mesh;
        let moved: Vec<u32> = (0..mesh.vertex_count() as u32).collect();
        for p in mesh.positions.iter_mut() {
            p.y += 3.0;
        }
        mesh.update_after_move(&moved);
        let c = e.floor(&e.camera).unwrap();
        assert!((c.height - a.height - 3.0).abs() < 1e-3, "{a:?} -> {c:?}");
    }

    #[test]
    fn insert_primitive_brush_drags_scales_and_auto_masks() {
        let mut e = editor();
        e.symmetry = Symmetry::default(); // Solo insert without mirror
        e.brush_kind = BrushKind::InsertPrimitive;
        e.insert_shape = oxy_sculpt::InsertShape::Cone;

        let orig_vcount = e.scene.active().mesh.vertex_count();
        let orig_tcount = e.scene.active().mesh.triangle_count();

        center(&mut e);
        let start_pos = e.pointer.unwrap();
        e.pointer_down(PointerButton::Primary);

        assert!(matches!(e.drag, Drag::InsertPrimitive { .. }), "mouse down enters InsertPrimitive drag");

        // Drag 50 pixels away
        e.pointer_moved(start_pos + Vec2::new(50.0, 50.0));
        if let Drag::InsertPrimitive { scale, .. } = &e.drag {
            assert!(*scale > 0.0, "dragging increases scale: scale = {scale}");
        } else {
            panic!("expected Drag::InsertPrimitive");
        }

        e.pointer_up();

        let active = e.scene.active();
        assert!(active.mesh.vertex_count() > orig_vcount, "vertices added");
        assert!(active.mesh.triangle_count() > orig_tcount, "triangles added");

        // Check auto-masking: all original vertices must be 1.0, inserted vertices 0.0
        let masked_count = active.mesh.mask.iter().filter(|&&m| m > 0.99).count();
        let unmasked_count = active.mesh.mask.iter().filter(|&&m| m < 0.01).count();
        assert_eq!(masked_count, orig_vcount, "original mesh is 100% masked");
        assert_eq!(unmasked_count, active.mesh.vertex_count() - orig_vcount, "inserted shape is 100% unmasked");

        // Face groups
        let groups: std::collections::HashSet<u32> = active.mesh.groups().iter().copied().collect();
        assert!(groups.len() >= 2, "inserted shape has a distinct face group");

        // Undo restores original mesh
        e.undo();
        assert_eq!(e.scene.active().mesh.vertex_count(), orig_vcount);
        assert_eq!(e.scene.active().mesh.triangle_count(), orig_tcount);

        // Redo re-inserts the shape
        e.redo();
        assert!(e.scene.active().mesh.vertex_count() > orig_vcount);
    }

    #[test]
    fn oxyremesh_runs_in_background_and_undo() {
        let mut e = editor();
        e.oxyremesh_target_faces = 300;
        let before = e.scene.active().mesh.triangle_count();
        e.oxyremesh_active();
        assert!(e.job.is_some(), "OxyRemesh starts a background job");
        wait_job(&mut e);
        let after = e.scene.active().mesh.triangle_count();
        // Extraction may refuse a fragmented or degenerate result (#551);
        // the piece must stay intact when that happens.
        if e.status.contains("failed") {
            assert_eq!(after, before, "failed OxyRemesh must not replace the mesh; status={}", e.status);
        } else {
            assert!(after > 0, "status={}", e.status);
            assert_ne!(after, before, "mesh should change; status={}", e.status);
            e.undo();
            assert_eq!(e.scene.active().mesh.triangle_count(), before);
        }
    }

    #[test]
    fn remesh_density_preview_defaults_off() {
        let e = editor();
        assert!(!e.show_remesh_density, "Show remesh density starts off (#552)");
    }

    #[test]
    fn plane_clip_closed_shapes_move_to_the_outline_at_the_original_depth() {
        use crate::select_shapes::{nearest_on_outline, select_outline};

        let a = Vec2::new(325.0, 245.0);
        let b = Vec2::new(475.0, 355.0);
        let box_points = [a, b];
        let lasso_points = [a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y)];
        let circle_points = [Vec2::new(400.0, 300.0), Vec2::new(470.0, 300.0)];
        for (shape, points, opposite) in [
            (SelectShape::Rectangle, box_points.as_slice(), true),
            (SelectShape::Lasso, lasso_points.as_slice(), false),
            (SelectShape::Circle, circle_points.as_slice(), false),
            (SelectShape::Ellipse, box_points.as_slice(), false),
        ] {
            let mut e = editor();
            e.canvas = [64.0, 48.0, 800.0, 600.0];
            e.camera.yaw = 0.42;
            e.camera.pitch = 0.29;
            e.symmetry = Symmetry::default();
            e.brush_kind = BrushKind::PlaneClip;
            e.cut_shape = CutterShape::Shape(shape);
            let before = e.scene.active().mesh.positions.clone();
            let origin = Vec2::new(e.canvas[0], e.canvas[1]);

            e.pointer = Some(points[0] + origin);
            e.pointer_down(PointerButton::Primary);
            assert!(matches!(e.drag, Drag::ShapeCut { shape: actual, .. } if actual == shape));
            for &p in &points[1..] {
                e.pointer_moved(p + origin);
            }
            e.modifiers.alt = opposite;
            e.pointer_up();
            assert!(matches!(e.drag, Drag::None));
            let mesh = &e.scene.active().mesh;
            assert_eq!(mesh.vertex_count(), before.len());
            let outline = select_outline(shape, points);
            let project = |p| e.camera.project(p, e.canvas_size()).unwrap();
            let mut moved = 0;
            for (&old, &new) in before.iter().zip(&mesh.positions) {
                let start = project(old);
                if point_in_polygon(start, &outline) != opposite {
                    let expected = nearest_on_outline(&outline, start);
                    assert!(project(new).distance(expected) < 0.002, "{shape:?}: {:?} vs {expected}", project(new));
                    assert!((new - old).dot(e.camera.forward()).abs() < 1e-6);
                    moved += usize::from(new != old);
                } else {
                    assert_eq!(old, new);
                }
            }
            assert!(moved > 0, "{shape:?}");
            e.undo();
            assert_eq!(e.scene.active().mesh.positions, before);
        }
    }

    #[test]
    fn curve_cutters_follow_the_clicked_path_and_undo() {
        let points = [Vec2::new(270.0, 320.0), Vec2::new(400.0, 230.0), Vec2::new(530.0, 320.0)];
        for kind in [BrushKind::PlaneClip, BrushKind::LineSplit, BrushKind::CutAway] {
            let mut e = editor();
            e.brush_kind = kind;
            e.cut_shape = CutterShape::Shape(SelectShape::Curve);
            e.symmetry = Symmetry::default();
            let before = e.scene.active().mesh.clone();
            for p in points {
                e.pointer = Some(p);
                e.pointer_down(PointerButton::Primary);
                e.pointer_up();
            }
            let curve = e.select_curve.as_ref().expect("the cutter accepts clicked control points");
            assert_eq!(curve.points, points);
            assert_eq!(e.scene.active().mesh.positions, before.positions);

            e.select_curve_apply(false);
            if kind == BrushKind::LineSplit {
                wait_job(&mut e);
            }
            let mesh = &e.scene.active().mesh;
            match kind {
                BrushKind::PlaneClip => {
                    assert_ne!(mesh.positions, before.positions);
                    assert_eq!(mesh.triangles, before.triangles);
                    let project = |p| e.camera.project(p, e.canvas_size()).unwrap();
                    for (&old, &new) in before.positions.iter().zip(&mesh.positions) {
                        let (expected, inside) = crate::select_shapes::nearest_on_curve(&points, project(old)).unwrap();
                        if inside {
                            assert!(project(new).distance(expected) < 0.002, "{:?} vs {expected}", project(new));
                            assert!((new - old).dot(e.camera.forward()).abs() < 1e-6);
                        } else {
                            assert_eq!(old, new);
                        }
                    }
                }
                BrushKind::LineSplit => {
                    assert!(mesh.triangle_count() > before.triangle_count(), "{}", e.status);
                    assert!(oxy_topo::check_watertight(mesh));
                    let project = |p| e.camera.project(p, e.canvas_size()).unwrap();
                    let curve_side = |p| crate::select_shapes::curve_side(&points, p);
                    let straight = [points[0], points[2]];
                    let mut bend_matters = false;
                    for (face, &group) in mesh.triangles.iter().zip(mesh.groups()) {
                        let c = face.iter().map(|&v| mesh.positions[v as usize]).sum::<Vec3>() / 3.0;
                        let p = project(c);
                        assert_eq!(group != 0, curve_side(p));
                        bend_matters |= crate::select_shapes::curve_side(&straight, p) != curve_side(p);
                    }
                    assert!(bend_matters, "the middle control point changes which faces are selected");
                }
                BrushKind::CutAway => assert_ne!(mesh.triangles, before.triangles),
                _ => unreachable!(),
            }
            e.undo();
            let mesh = &e.scene.active().mesh;
            assert_eq!(mesh.positions, before.positions);
            assert_eq!(mesh.triangles, before.triangles);
            assert_eq!(mesh.groups(), before.groups());
        }
    }

    #[test]
    fn closed_line_split_shapes_insert_edges_reveal_groups_and_undo() {
        let lo = Vec2::new(330.0, 240.0);
        let hi = Vec2::new(470.0, 360.0);
        let rect = [lo, hi];
        let lasso = [lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)];
        let circle = [Vec2::new(400.0, 300.0), Vec2::new(470.0, 300.0)];
        for (shape, points) in [
            (SelectShape::Rectangle, rect.as_slice()),
            (SelectShape::Lasso, lasso.as_slice()),
            (SelectShape::Circle, circle.as_slice()),
            (SelectShape::Ellipse, rect.as_slice()),
        ] {
            let mut e = editor();
            e.canvas = [0.0, 0.0, 800.0, 600.0];
            e.symmetry = Symmetry::default();
            e.brush_kind = BrushKind::LineSplit;
            e.cut_shape = CutterShape::Shape(shape);
            e.view.wireframe = true;
            e.view.show_groups = false;
            let before = e.scene.active().mesh.to_data();
            e.pointer = Some(points[0]);
            e.pointer_down(PointerButton::Primary);
            assert!(matches!(e.drag, Drag::ShapeCut { shape: actual, .. } if actual == shape));
            for &point in &points[1..] {
                e.pointer_moved(point);
            }
            e.pointer_up();
            assert!(e.job.is_some());
            wait_job(&mut e);

            let mesh = &e.scene.active().mesh;
            assert!(mesh.triangle_count() > before.triangles.len(), "{shape:?}: {}", e.status);
            assert!(oxy_topo::check_watertight(mesh), "{shape:?}");
            let groups = mesh.groups().iter().copied().collect::<std::collections::HashSet<_>>();
            assert_eq!(groups.len(), 2, "{shape:?}");
            assert!(e.view.wireframe && e.view.show_groups, "the new group is visible");
            e.undo();
            assert_eq!(e.scene.active().mesh.to_data(), before);
        }
    }

    #[test]
    fn shape_cut_rect_cut_away_removes_faces() {
        let mut e = editor();
        e.canvas = [0.0, 0.0, 800.0, 600.0];
        e.brush_kind = BrushKind::CutAway;
        e.cut_shape = CutterShape::Shape(SelectShape::Rectangle);
        let orig_tcount = e.scene.active().mesh.triangle_count();
        let orig_positions = e.scene.active().mesh.positions.clone();

        // Small rect over the centre: remove some faces, keep the rest.
        e.pointer = Some(Vec2::new(350.0, 250.0));
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::ShapeCut { shape: SelectShape::Rectangle, .. }));
        e.pointer_moved(Vec2::new(450.0, 350.0));
        e.pointer_up();

        assert!(e.scene.active().mesh.triangle_count() > 0);
        assert_ne!(e.scene.active().mesh.positions, orig_positions, "Cut Away changes the mesh");
        assert!(e.status.to_lowercase().contains("trimmed"), "status={}", e.status);

        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), orig_tcount);
        assert_eq!(e.scene.active().mesh.positions, orig_positions);
    }

    #[test]
    fn curve_cut_clip_curve_gesture_and_undo() {
        let mut e = editor();
        e.canvas = [0.0, 0.0, 800.0, 600.0];
        e.brush_kind = BrushKind::PlaneClip;
        let orig_vcount = e.scene.active().mesh.vertex_count();
        let orig_positions = e.scene.active().mesh.positions.clone();

        // Start drag across viewport cutting horizontally through center
        let p0 = Vec2::new(100.0, 300.0);
        let p1 = Vec2::new(700.0, 300.0);
        e.pointer = Some(p0);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::CurveCut { kind: BrushKind::PlaneClip, .. }));

        // Move to p1
        e.pointer_moved(p1);
        if let Drag::CurveCut { current, .. } = e.drag {
            assert_eq!(current, p1);
        } else {
            panic!("expected Drag::CurveCut");
        }

        // Test spacebar panning
        e.space_held = true;
        let p_pan = p1 + Vec2::new(50.0, -20.0);
        e.pointer_moved(p_pan);
        if let Drag::CurveCut { offset, .. } = e.drag {
            assert_eq!(offset, Vec2::new(50.0, -20.0));
        } else {
            panic!("expected offset to change with spacebar");
        }
        e.space_held = false;

        // Finish cut
        e.pointer_up();
        assert!(matches!(e.drag, Drag::None));

        // Vertex count and topology must be 100% preserved
        let active = e.scene.active();
        assert_eq!(active.mesh.vertex_count(), orig_vcount);
        // Positions should have changed on the clipped side
        assert_ne!(active.mesh.positions, orig_positions);

        // Undo restores exact original positions
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, orig_positions);

        // Redo re-applies
        e.redo();
        assert_ne!(e.scene.active().mesh.positions, orig_positions);
    }

    #[test]
    fn curve_cut_slice_curve_bisection_and_polygroup() {
        let mut e = editor();
        e.canvas = [0.0, 0.0, 800.0, 600.0];
        e.brush_kind = BrushKind::LineSplit;
        let orig_tcount = e.scene.active().mesh.triangle_count();

        let p0 = Vec2::new(100.0, 300.0);
        let p1 = Vec2::new(700.0, 300.0);
        e.pointer = Some(p0);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::CurveCut { kind: BrushKind::LineSplit, .. }));

        e.pointer_moved(p1);
        e.pointer_up();

        let active = e.scene.active();
        // Triangles should have been bisected
        assert!(active.mesh.triangle_count() > orig_tcount);
        // At least two distinct polygroups should exist
        let groups: std::collections::HashSet<u32> = active.mesh.groups().iter().copied().collect();
        assert!(groups.len() >= 2, "slice curve assigns a new polygroup");

        // Undo restores original mesh
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), orig_tcount);
        assert_eq!(e.scene.active().mesh.groups().iter().copied().collect::<std::collections::HashSet<_>>().len(), 1);
    }

    #[test]
    fn curve_cut_trim_curve_geometry_cut_and_watertight_cap() {
        let mut e = editor();
        e.canvas = [0.0, 0.0, 800.0, 600.0];
        e.brush_kind = BrushKind::CutAway;
        let orig_tcount = e.scene.active().mesh.triangle_count();

        let p0 = Vec2::new(100.0, 300.0);
        let p1 = Vec2::new(700.0, 300.0);
        e.pointer = Some(p0);
        e.pointer_down(PointerButton::Primary);
        assert!(matches!(e.drag, Drag::CurveCut { kind: BrushKind::CutAway, .. }));

        e.pointer_moved(p1);
        e.pointer_up();

        let active = e.scene.active();
        // Geometry was trimmed away and capped
        assert!(active.mesh.triangle_count() > 0);
        // Cut cap has a distinct polygroup
        let groups: std::collections::HashSet<u32> = active.mesh.groups().iter().copied().collect();
        assert!(groups.len() >= 2, "trim cap has distinct polygroup");

        // Check watertightness (Euler characteristic = 2)
        let v = active.mesh.vertex_count() as i32;
        let f = active.mesh.triangle_count() as i32;
        let mut edges = std::collections::HashSet::new();
        for tri in &active.mesh.triangles {
            for i in 0..3 {
                let a = tri[i].min(tri[(i + 1) % 3]);
                let b = tri[i].max(tri[(i + 1) % 3]);
                edges.insert((a, b));
            }
        }
        let e_count = edges.len() as i32;
        let chi = v - e_count + f;
        assert_eq!(chi, 2, "trimmed sphere with cap is a closed topological sphere");

        // Undo restores original sphere
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), orig_tcount);
    }

    /// A host sphere and a small rivet, copied onto the sphere.
    fn instanced_editor() -> (Editor, u64, u64) {
        let mut e = editor();
        e.scene.pieces.push(Piece::new("Rivet", primitives::icosphere(1, 0.1)));
        let (host, rivet) = (e.scene.pieces[0].id, e.scene.pieces[1].id);
        e.scene.set_active(0);
        e.add_instancer(rivet);
        (e, host, rivet)
    }

    #[test]
    fn surface_instances_add_undo_and_redo() {
        let (mut e, host, rivet) = instanced_editor();
        assert_eq!(e.scene.active().id, host);
        assert_eq!(e.scene.active().instancers.len(), 1);
        assert!(!e.scene.get(rivet).unwrap().visible, "the source is hidden");
        let faces = oxy_mesh::instances::polygons(&e.scene.active().mesh).len();
        assert_eq!(e.instance_count(host, 0), faces, "one copy per polygon");
        let draws = e.instance_draws();
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0].source, rivet);
        e.undo();
        assert!(e.scene.active().instancers.is_empty());
        assert!(e.scene.get(rivet).unwrap().visible, "undo shows the source again");
        assert!(e.instance_draws().is_empty());
        e.redo();
        assert_eq!(e.scene.active().instancers.len(), 1);
        assert!(!e.scene.get(rivet).unwrap().visible);
        // No copies of copies, and a source can't take copies.
        let before = e.scene.active().instancers.len();
        e.add_instancer(rivet);
        assert_eq!(e.scene.active().instancers.len(), before, "the same source twice is refused");
        e.scene.set_active(1);
        assert!(e.instance_sources().is_empty() || e.instance_sources().iter().all(|(id, _)| *id != host));
    }

    #[test]
    fn surface_instance_settings_are_one_undo_step_per_edit() {
        let (mut e, host, _) = instanced_editor();
        let first = e.instance_transforms(host, 0).unwrap();
        let mut s = e.scene.active().instancers[0].settings;
        // A slider drag: many changes, one step.
        for k in 1..=5 {
            s.spin = k as f32 * 10.0;
            e.set_instancer_settings(0, s);
        }
        e.commit_instancer_edit();
        let turned = e.instance_transforms(host, 0).unwrap();
        assert_ne!(first[0], turned[0], "the copies follow the new settings");
        let labels: Vec<&str> = e.history.undo_labels().collect();
        assert_eq!(labels, ["Add surface instances", "Change surface instances"]);
        e.undo();
        assert_eq!(e.scene.active().instancers[0].settings.spin, 0.0);
        assert_eq!(e.instance_transforms(host, 0).unwrap()[0], first[0]);
        // Placing on one face group only.
        let mut groups = vec![0u32; e.scene.active().mesh.triangle_count()];
        groups.iter_mut().take(10).for_each(|g| *g = 4);
        e.scene.active_mut().mesh.set_groups(groups);
        let mut s = e.scene.active().instancers[0].settings;
        s.place = oxy_mesh::instances::Place::Group(4);
        e.set_instancer_settings(0, s);
        e.commit_instancer_edit();
        let mesh = &e.scene.active().mesh;
        let in_group =
            oxy_mesh::instances::polygons(mesh).iter().filter(|(_, t)| mesh.groups()[t[0] as usize] == 4).count();
        assert!(in_group > 0);
        assert_eq!(e.instance_count(host, 0), in_group);
    }

    #[test]
    fn surface_instances_follow_mask_edits_and_scatter_settings() {
        use oxy_mesh::instances::Place;
        let (mut e, host, _) = instanced_editor();
        let mut settings = e.scene.active().instancers[0].settings;
        let all = e.instance_count(host, 0);
        settings.place = Place::Mask(0.5);
        e.set_instancer_settings(0, settings);
        e.commit_instancer_edit();
        assert_eq!(e.instance_count(host, 0), 0);
        let mesh = &mut e.scene.active_mut().mesh;
        mesh.mask.fill(0.6);
        mesh.mark_all_dirty();
        assert_eq!(e.instance_count(host, 0), all);
        settings.place = Place::Mask(0.7);
        e.set_instancer_settings(0, settings);
        e.commit_instancer_edit();
        assert_eq!(e.instance_count(host, 0), 0);
        e.undo();
        assert_eq!(e.instance_count(host, 0), all);

        settings.place = Place::Scatter(0.35);
        e.set_instancer_settings(0, settings);
        assert!(e.instance_transforms(host, 0).is_none(), "scatter starts off-thread");
        settings.seed = 91;
        settings.gradient = Some(oxy_mesh::instances::ScaleGradient {
            axis: oxy_mesh::instances::GradientAxis::X,
            size: [0.5, 1.0, 1.5],
            spacing: [0.5, 1.0, 2.0],
        });
        e.set_instancer_settings(0, settings);
        e.commit_instancer_edit();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let transforms = loop {
            if let Some(found) = e.instance_transforms(host, 0) {
                break found;
            }
            assert!(std::time::Instant::now() < deadline, "scatter job did not complete");
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        let piece = e.scene.active();
        let source = e.scene.get(piece.instancers[0].source).unwrap();
        let anchors = oxy_mesh::instances::anchors(&piece.mesh, &settings);
        assert!(!anchors.is_empty());
        assert_eq!(&*transforms, &oxy_mesh::instances::transforms(&piece.mesh, &source.mesh, &anchors, &settings));
    }

    #[test]
    fn surface_instances_follow_a_sculpted_host_and_an_edited_source() {
        let (mut e, host, rivet) = instanced_editor();
        let before = e.instance_transforms(host, 0).unwrap();
        // Move the host's points out: the copies move with the surface.
        let n = e.scene.active().mesh.vertex_count() as u32;
        let mesh = &mut e.scene.active_mut().mesh;
        mesh.positions.iter_mut().for_each(|p| *p *= 1.5);
        mesh.update_after_move(&(0..n).collect::<Vec<_>>());
        let after = e.instance_transforms(host, 0).unwrap();
        let (a, b) = (before[0].w_axis.truncate().length(), after[0].w_axis.truncate().length());
        assert!(b > a * 1.3, "copies sit on the moved surface: {a} -> {b}");
        // Edit source: shown alone and active; Done puts the scene back.
        e.begin_edit_source(0);
        assert_eq!(e.scene.active().id, rivet);
        assert!(e.scene.active().visible);
        assert!(!e.scene.get(host).unwrap().visible);
        let m = &mut e.scene.active_mut().mesh;
        let n = m.vertex_count() as u32;
        m.positions.iter_mut().for_each(|p| p.y *= 3.0);
        m.update_after_move(&(0..n).collect::<Vec<_>>());
        e.end_edit_source();
        assert_eq!(e.scene.active().id, host);
        assert!(e.scene.get(host).unwrap().visible);
        assert!(!e.scene.get(rivet).unwrap().visible);
        let edited = e.instance_transforms(host, 0).unwrap();
        assert_ne!(edited[0], after[0], "a taller source changes every copy's scale");
    }

    #[test]
    fn make_real_adds_a_piece_and_keeps_the_copies() {
        let (mut e, host, rivet) = instanced_editor();
        let copies = e.instance_count(host, 0);
        let per = e.scene.get(rivet).unwrap().mesh.triangle_count();
        e.make_instances_real(0);
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), 3);
        let real = e.scene.active();
        assert_eq!(real.mesh.triangle_count(), copies * per);
        assert!(real.name.contains("Rivet"), "{}", real.name);
        let mut groups = real.mesh.groups().to_vec();
        groups.sort_unstable();
        groups.dedup();
        assert_eq!(groups.len(), copies, "one face group per copy");
        assert_eq!(e.scene.get(host).unwrap().instancers.len(), 1, "the instancer is kept");
        e.undo();
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn removing_instances_shows_the_source_and_saving_keeps_them() {
        let (mut e, host, rivet) = instanced_editor();
        let data = e.scene.to_data();
        let bytes = oxy_doc::format::encode(&data);
        let back = Scene::from_data(oxy_doc::format::decode(&bytes).unwrap()).unwrap();
        assert_eq!(back.pieces[0].instancers.len(), 1);
        assert_eq!(back.pieces[0].instancers[0].source, back.pieces[1].id);
        // Deleting the host shows its source again; undo hides it.
        e.delete_active();
        assert!(e.scene.get(rivet).unwrap().visible);
        e.undo();
        assert!(!e.scene.get(rivet).unwrap().visible);
        assert_eq!(e.scene.active().id, host);
        e.remove_instancer(0);
        assert!(e.scene.get(host).unwrap().instancers.is_empty());
        assert!(e.scene.get(rivet).unwrap().visible);
        e.undo();
        assert_eq!(e.scene.get(host).unwrap().instancers.len(), 1);
        assert!(!e.scene.get(rivet).unwrap().visible);
    }

    #[test]
    fn edge_loop_at_mask_border_adds_support_loops_as_one_undo_step() {
        let mut e = editor();
        let before = e.scene.active().mesh.triangle_count();
        e.edge_loop_masked();
        assert!(e.status.starts_with("Nothing masked"), "{}", e.status);
        assert_eq!(e.scene.active().mesh.triangle_count(), before);
        let mask: Vec<f32> =
            e.scene.active().mesh.positions.iter().map(|p| if p.y > 0.3 { 1.0 } else { 0.0 }).collect();
        e.scene.active_mut().mesh.mask = mask;
        e.edge_loop_both_sides = false;
        e.edge_loop_masked();
        let one = e.scene.active().mesh.triangle_count();
        assert!(one > before, "{}", e.status);
        assert!(e.status.contains("inside the mask border"), "{}", e.status);
        let groups: std::collections::HashSet<u32> = e.scene.active().mesh.groups().iter().copied().collect();
        assert_eq!(groups.len(), 3, "the loop and the masked area are face groups of their own");
        assert!(e.status.contains("masked area"), "{}", e.status);
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), before, "one undo step");
        assert!(e.scene.active().mesh.groups().iter().all(|&g| g == 0), "the new groups undo with the loop");
        e.edge_loop_both_sides = true;
        e.edge_loop_masked();
        let both = e.scene.active().mesh.triangle_count();
        assert_eq!(both - before, 2 * (one - before), "a loop on each side");
    }

    /// Mask vertices above `y` fully and the rest not at all.
    fn mask_above(e: &mut Editor, y: f32) {
        let mask: Vec<f32> = e.scene.active().mesh.positions.iter().map(|p| if p.y > y { 1.0 } else { 0.0 }).collect();
        e.scene.active_mut().mesh.mask = mask;
    }

    /// Face groups of the triangles that existed before the loop, in that
    /// mesh's order, and of the strip the loop appended after them.
    fn groups_after_loop(e: &Editor, before: usize) -> (Vec<u32>, Vec<u32>) {
        let mesh = &e.scene.active().mesh;
        let mut original = vec![None; before];
        let mut strip = Vec::new();
        for (i, &src) in mesh.source_triangles().iter().enumerate() {
            let g = mesh.groups()[i];
            let src = src as usize;
            if src < before {
                assert!(original[src].is_none(), "triangle {src} duplicated");
                original[src] = Some(g);
            } else {
                strip.push(g);
            }
        }
        (original.into_iter().map(|g| g.expect("an original triangle was dropped")).collect(), strip)
    }

    #[test]
    fn edge_loop_gives_the_masked_area_its_own_group() {
        let mut e = editor();
        assert!(e.edge_loop_group_masked, "on by default");
        mask_above(&mut e, 0.3);
        let positions = e.scene.active().mesh.positions.clone();
        let triangles = e.scene.active().mesh.triangles.clone();
        let n = triangles.len();
        let inside = |t: &[u32; 3]| t.iter().all(|&v| positions[v as usize].y > 0.3);
        let hide_in = triangles
            .iter()
            .enumerate()
            .filter(|(_, t)| inside(t))
            .max_by(|(_, a), (_, b)| {
                let y = |t: &[u32; 3]| t.iter().map(|&v| positions[v as usize].y).sum::<f32>();
                y(a).partial_cmp(&y(b)).unwrap()
            })
            .unwrap()
            .0;
        let hide_out = triangles.iter().position(|t| t.iter().all(|&v| positions[v as usize].y < -0.5)).unwrap();
        let mut hidden = vec![false; n];
        hidden[hide_in] = true;
        hidden[hide_out] = true;
        let groups: Vec<u32> = triangles.iter().map(|t| if inside(t) { 4 } else { 1 }).collect();
        e.scene.active_mut().mesh.set_hidden(hidden);
        e.scene.active_mut().mesh.set_groups(groups.clone());
        e.edge_loop_both_sides = false;
        e.edge_loop_masked();
        assert_eq!(e.history.undo_labels().count(), 1, "the group is part of the loop's undo step");
        assert_eq!(e.history.undo_labels().last(), Some("Edge loop at mask border"));
        let masked: Vec<bool> = triangles.iter().enumerate().map(|(t, tri)| inside(tri) && t != hide_in).collect();
        let (original, strip) = groups_after_loop(&e, n);
        let inner_group = original[masked.iter().position(|&c| c).unwrap()];
        assert!(masked.iter().zip(&original).filter(|(c, _)| **c).all(|(_, g)| *g == inner_group));
        assert_ne!(inner_group, 4, "the masked area gets a new group, not the one it had");
        assert!(groups.iter().all(|&g| g != inner_group));
        assert!(!strip.is_empty());
        assert!(strip.iter().all(|&g| g == strip[0] && g != inner_group));
        for (t, &g) in original.iter().enumerate() {
            if masked[t] {
                assert_eq!(g, inner_group);
            } else {
                assert_eq!(g, groups[t], "outside and hidden faces stay");
            }
        }
        assert_eq!(original[hide_in], 4, "a hidden face inside the mask is excluded");
        assert_eq!(original[hide_out], 1);
        e.undo();
        assert_eq!(e.scene.active().mesh.triangle_count(), n);
        assert_eq!(e.scene.active().mesh.groups(), &groups[..]);
        assert_eq!(e.history.undo_labels().count(), 0);
    }

    #[test]
    fn edge_loop_group_masked_off_keeps_the_inner_groups() {
        let mut e = editor();
        mask_above(&mut e, 0.3);
        e.edge_loop_group_masked = false;
        e.edge_loop_both_sides = false;
        e.edge_loop_masked();
        let groups: std::collections::HashSet<u32> = e.scene.active().mesh.groups().iter().copied().collect();
        assert_eq!(groups.len(), 2, "only the loop is a new group");
        assert!(e.status.contains("the loop in a new face group"), "{}", e.status);
        assert!(!e.status.contains("masked area"), "{}", e.status);

        let mut e = editor();
        mask_above(&mut e, 0.3);
        let positions = e.scene.active().mesh.positions.clone();
        let triangles = e.scene.active().mesh.triangles.clone();
        let n = triangles.len();
        let groups: Vec<u32> =
            triangles.iter().map(|t| if t.iter().all(|&v| positions[v as usize].y > 0.3) { 4 } else { 1 }).collect();
        e.scene.active_mut().mesh.set_groups(groups.clone());
        e.edge_loop_group_masked = false;
        e.edge_loop_masked();
        let (original, strip) = groups_after_loop(&e, n);
        assert_eq!(original, groups, "the masked area keeps the group it had");
        assert!(!strip.is_empty());
        assert!(strip.iter().all(|&g| g == strip[0]));
        assert!(!groups.contains(&strip[0]));
        e.undo();
        assert_eq!(e.scene.active().mesh.groups(), &groups[..]);
        assert_eq!(e.scene.active().mesh.triangle_count(), n);
        assert_eq!(e.history.undo_labels().count(), 0);
    }

    #[test]
    fn edge_loop_both_sides_keeps_the_outside_groups() {
        let mut e = editor();
        mask_above(&mut e, 0.3);
        let positions = e.scene.active().mesh.positions.clone();
        let triangles = e.scene.active().mesh.triangles.clone();
        let n = triangles.len();
        let inside = |t: &[u32; 3]| t.iter().all(|&v| positions[v as usize].y > 0.3);
        let hide_in = triangles.iter().position(&inside).unwrap();
        let hide_out = triangles.iter().position(|t| t.iter().all(|&v| positions[v as usize].y < -0.5)).unwrap();
        let mut hidden = vec![false; n];
        hidden[hide_in] = true;
        hidden[hide_out] = true;
        let groups: Vec<u32> = triangles
            .iter()
            .map(|t| {
                if inside(t) {
                    4
                } else {
                    let x: f32 = t.iter().map(|&v| positions[v as usize].x).sum();
                    if x >= 0.0 { 1 } else { 2 }
                }
            })
            .collect();
        assert!(groups.contains(&1) && groups.contains(&2));
        e.scene.active_mut().mesh.set_hidden(hidden);
        e.scene.active_mut().mesh.set_groups(groups.clone());
        e.edge_loop_both_sides = true;
        e.edge_loop_group_masked = true;
        e.edge_loop_masked();
        assert_eq!(e.history.undo_labels().count(), 1, "both sides and the new group are one step");
        assert!(e.status.contains("on both sides"), "{}", e.status);
        let masked: Vec<bool> = triangles.iter().enumerate().map(|(t, tri)| inside(tri) && t != hide_in).collect();
        let (original, strip) = groups_after_loop(&e, n);
        let inner_group = original[masked.iter().position(|&c| c).unwrap()];
        assert_ne!(inner_group, 1);
        assert_ne!(inner_group, 2);
        assert_ne!(inner_group, 4);
        for (t, &g) in original.iter().enumerate() {
            if masked[t] {
                assert_eq!(g, inner_group, "the inside is one new group");
            } else {
                assert_eq!(g, groups[t], "the outside keeps its groups, hidden faces included");
            }
        }
        assert!(strip.iter().all(|&g| g == strip[0] && g != inner_group && g != 1 && g != 2));
        e.undo();
        assert_eq!(e.scene.active().mesh.groups(), &groups[..]);
        assert_eq!(e.scene.active().mesh.triangle_count(), n);
        assert_eq!(e.history.undo_labels().count(), 0);
    }

    #[test]
    fn poly_edit_paints_whole_polygons_as_one_undo_without_touching_geometry() {
        use crate::polyedit::{ElementMode, FaceAction};
        use oxy_mesh::retopo::{Cage, Face};
        let mut cage = Cage::default();
        for x in [-1.5, -0.5, 0.5, 1.5] {
            cage.positions.extend([Vec3::new(x, -0.5, 0.0), Vec3::new(x, 0.5, 0.0)]);
        }
        for i in 0..3 {
            let left = i * 2;
            cage.faces.push(Face::with_group(vec![left, left + 2, left + 3, left + 1], if i == 0 { 4 } else { 0 }));
        }
        let mut mesh = cage.build_mesh().unwrap();
        let mut hidden = mesh.hidden().to_vec();
        hidden[cage.mesh_face_triangles(&mesh, 2)[0] as usize] = true;
        mesh.set_hidden(hidden.clone());
        mesh.mask[0] = 0.4;
        let positions = mesh.positions.clone();
        let triangles = mesh.triangles.clone();
        let mut e = editor();
        let mut piece = Piece::new("Strip", mesh);
        piece.cage = Some(cage);
        e.scene = Scene::new(piece);
        let bounds = e.scene.bounds();
        e.camera.frame(bounds);
        e.start_poly_edit();
        e.set_poly_mode(ElementMode::Faces);
        let pe = e.poly_edit.as_mut().unwrap();
        pe.action = FaceAction::PaintGroup;
        pe.mirror = false;
        let left = e.camera.project(Vec3::NEG_X, e.canvas_size()).unwrap();
        let middle = e.camera.project(Vec3::ZERO, e.canvas_size()).unwrap();
        let right = e.camera.project(Vec3::X, e.canvas_size()).unwrap();

        e.pointer = Some(left);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(middle);
        assert!(matches!(&e.drag, Drag::PolyGroupPaint(stroke) if stroke.faces.len() == 2));
        e.cancel_drag();
        assert_eq!(e.history.undo_labels().count(), 0);
        assert_eq!(group_count(&e, 4), 2);

        drag(&mut e, left, right);
        assert!(e.view.show_groups);
        assert_eq!(group_count(&e, 5), 4, "both triangles of each visible polygon");
        let mesh = &e.scene.active().mesh;
        assert_eq!(mesh.positions, positions);
        assert_eq!(mesh.triangles, triangles);
        assert_eq!(mesh.hidden(), hidden);
        assert_eq!(mesh.mask[0], 0.4);
        assert_eq!(e.poly_cage().unwrap().faces.iter().map(|f| f.group).collect::<Vec<_>>(), vec![5, 5, 0]);
        assert_eq!(e.history.undo_labels().collect::<Vec<_>>(), vec!["Poly Edit: paint groups"]);
        e.undo();
        e.poly_sync();
        assert_eq!(e.poly_cage().unwrap().faces[0].group, 4);
        assert_eq!(group_count(&e, 5), 0);
        e.redo();
        e.poly_sync();
        assert_eq!(e.poly_cage().unwrap().faces[0].group, 5);
        assert_eq!(group_count(&e, 5), 4);

        e.undo();
        e.modifiers.alt = true;
        e.poly_edit.as_mut().unwrap().mirror = true;
        e.scene.active_mut().mesh.set_hidden(vec![false; triangles.len()]);
        drag(&mut e, left, middle);
        assert_eq!(group_count(&e, 4), triangles.len(), "Alt grows the starting group across Mirror");

        e.undo();
        e.modifiers.alt = false;
        e.modifiers.ctrl = true;
        e.poly_edit.as_mut().unwrap().mirror = false;
        for p in [left, right] {
            e.pointer = Some(p);
            e.pointer_down(PointerButton::Primary);
            e.pointer_up();
        }
        e.modifiers.ctrl = false;
        e.pointer = Some(left);
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert_eq!(group_count(&e, 5), 4, "clicking a picked face groups the whole pick");
        assert_eq!(e.poly_cage().unwrap().faces[1].group, 0);
    }

    /// Groups of the active piece's triangles, and how many have `g`.
    fn group_count(e: &Editor, g: u32) -> usize {
        e.scene.active().mesh.groups().iter().filter(|&&x| x == g).count()
    }

    #[test]
    fn paint_groups_makes_a_new_group_per_stroke_as_one_undo_step() {
        let mut e = editor();
        e.symmetry.x = false;
        e.brush_kind = BrushKind::PaintGroups;
        let positions = e.scene.active().mesh.positions.clone();
        let tris = e.scene.active().mesh.triangle_count();
        drag(&mut e, Vec2::new(370.0, 300.0), Vec2::new(430.0, 300.0));
        let painted = group_count(&e, 1);
        assert!(painted > 0 && painted < tris / 4, "only under the stroke: {painted}");
        assert!(e.view.show_groups, "the groups are shown while painting them");
        assert_eq!(e.scene.active().mesh.positions, positions, "painting groups never moves the surface");
        assert_eq!(e.history.undo_labels().last(), Some("Paint groups"));
        // A second stroke makes another group.
        drag(&mut e, Vec2::new(400.0, 250.0), Vec2::new(400.0, 260.0));
        assert!(group_count(&e, 2) > 0);
        e.undo();
        assert_eq!(group_count(&e, 2), 0);
        assert_eq!(group_count(&e, 1), painted, "one undo step per stroke");
        e.undo();
        assert_eq!(group_count(&e, 0), tris);
    }

    #[test]
    fn paint_groups_accepts_each_selection_shape_as_one_face_edit() {
        let start = Vec2::new(420.0, 270.0);
        let end = Vec2::new(475.0, 335.0);
        for shape in SelectShape::ALL {
            let mut e = editor();
            e.symmetry.x = false;
            e.front_faces_only = true;
            e.brush_kind = BrushKind::PaintGroups;
            e.group_paint_shape = Some(shape);
            let mesh = &mut e.scene.active_mut().mesh;
            let positions = mesh.positions.clone();
            let hidden: Vec<_> = (0..mesh.triangle_count()).map(|i| i % 3 == 0).collect();
            mesh.set_hidden(hidden.clone());
            e.pointer = Some(start);
            e.pointer_down(PointerButton::Primary);
            if shape == SelectShape::Lasso {
                e.pointer_moved(Vec2::new(end.x, start.y));
                e.pointer_moved(end);
                e.pointer_moved(Vec2::new(start.x, end.y));
            } else {
                e.pointer_moved(end);
            }
            e.pointer_up();

            let mesh = &e.scene.active().mesh;
            let painted = group_count(&e, 1);
            assert!(painted > 0, "{shape:?}");
            assert_eq!(mesh.positions, positions);
            assert_eq!(mesh.hidden(), hidden);
            for (i, (&group, &hidden)) in mesh.groups().iter().zip(&hidden).enumerate() {
                if group == 1 {
                    let [a, b, c] = mesh.triangles[i].map(|v| mesh.positions[v as usize]);
                    let view_ray = (a + b + c) / 3.0 - e.camera.eye();
                    assert!(!hidden && (b - a).cross(c - a).dot(view_ray) < 0.0);
                }
            }
            assert!(e.view.show_groups);
            assert_eq!(e.history.undo_labels().count(), 1);
            e.undo();
            assert_eq!(group_count(&e, 1), 0);
            e.redo();
            assert_eq!(group_count(&e, 1), painted);
        }
    }

    #[test]
    fn paint_groups_shape_grows_the_starting_group_and_mirrors_selection() {
        let mut e = editor();
        e.symmetry.x = true;
        e.brush_kind = BrushKind::PaintGroups;
        e.group_paint_shape = Some(SelectShape::Rectangle);
        let from = Vec2::new(437.0, 267.0);
        let to = Vec2::new(487.0, 333.0);
        let (o, d) = e.camera.ray(from, e.canvas_size());
        let mesh = &mut e.scene.active_mut().mesh;
        let first = mesh.raycast(o, d).unwrap().triangle as usize;
        let mut groups = mesh.groups().to_vec();
        groups[first] = 7;
        mesh.set_groups(groups);

        e.modifiers.alt = true;
        drag(&mut e, from, to);
        assert!(group_count(&e, 7) > 1);
        assert_eq!(group_count(&e, 8), 0);
        let mesh = &e.scene.active().mesh;
        let left = mesh
            .triangles
            .iter()
            .zip(mesh.groups())
            .any(|(t, &group)| group == 7 && t.iter().all(|&v| mesh.positions[v as usize].x < 0.0));
        assert!(left, "the drag on the right also filled the mirrored left side");
        e.undo();
        assert_eq!(group_count(&e, 7), 1);
        e.modifiers.alt = false;
        drag(&mut e, Vec2::new(30.0, 30.0), Vec2::new(55.0, 55.0));
        assert_eq!(e.history.undo_labels().count(), 0, "an empty region does nothing");
    }

    #[test]
    fn paint_groups_with_shift_smooths_group_borders_as_one_undo_step() {
        let mut e = editor();
        e.symmetry.x = false;
        e.brush_kind = BrushKind::PaintGroups;
        drag(&mut e, Vec2::new(370.0, 300.0), Vec2::new(430.0, 300.0));
        // Punch a one-face hole in the middle of the painted group.
        let mesh = &e.scene.active().mesh;
        let centroid = |t: &[u32; 3]| t.iter().map(|&v| mesh.positions[v as usize]).sum::<Vec3>() / 3.0;
        let ones: Vec<usize> = (0..mesh.triangle_count()).filter(|&f| mesh.groups()[f] == 1).collect();
        let middle = ones.iter().map(|&f| centroid(&mesh.triangles[f])).sum::<Vec3>() / ones.len() as f32;
        let hole = *ones
            .iter()
            .min_by(|&&a, &&b| {
                let da = centroid(&mesh.triangles[a]).distance(middle);
                let db = centroid(&mesh.triangles[b]).distance(middle);
                da.total_cmp(&db)
            })
            .unwrap();
        let mut groups = mesh.groups().to_vec();
        groups[hole] = 0;
        e.scene.active_mut().mesh.set_groups(groups.clone());
        let positions = e.scene.active().mesh.positions.clone();
        let undo_count = e.history.undo_labels().count();

        // Shift+drag over it: the hole fills, nothing new is painted.
        e.modifiers.shift = true;
        drag(&mut e, Vec2::new(370.0, 300.0), Vec2::new(430.0, 300.0));
        e.modifiers.shift = false;
        assert_eq!(e.scene.active().mesh.groups()[hole], 1, "the hole fills");
        assert_eq!(group_count(&e, 2), 0, "smoothing makes no new group");
        // Border points slide along the surface to smooth the line (#440):
        // they stay on the sphere (to within a sliver of its radius).
        let moved = e.scene.active().mesh.positions.iter().zip(&positions).filter(|(a, b)| a != b).count();
        assert!(moved > 0, "the border's points slide into a smoother line");
        let off = e.scene.active().mesh.positions.iter().map(|p| (p.length() - 1.0).abs()).fold(0.0, f32::max);
        assert!(off < 0.01, "{off}");
        assert_eq!(e.history.undo_labels().count(), undo_count + 1, "points and groups in one step");
        assert_eq!(e.history.undo_labels().last(), Some("Smooth groups"));
        e.undo();
        assert_eq!(e.scene.active().mesh.groups(), &groups[..]);
        assert_eq!(e.scene.active().mesh.positions, positions, "undo puts the points back too");
    }

    #[test]
    fn paint_groups_alt_grows_the_group_under_the_stroke_and_escape_cancels() {
        let mut e = editor();
        e.symmetry.x = false;
        e.brush_kind = BrushKind::PaintGroups;
        drag(&mut e, Vec2::new(390.0, 300.0), Vec2::new(410.0, 300.0));
        let first = group_count(&e, 1);
        // Alt, starting inside group 1: grows it, no new group.
        e.modifiers.alt = true;
        drag(&mut e, Vec2::new(400.0, 300.0), Vec2::new(400.0, 340.0));
        e.modifiers.alt = false;
        assert!(group_count(&e, 1) > first, "grew");
        assert_eq!(group_count(&e, 2), 0, "no new group");
        // Escape mid-stroke puts the groups back, with nothing to undo.
        let before = e.scene.active().mesh.groups().to_vec();
        let undo_count = e.history.undo_labels().count();
        e.pointer = Some(Vec2::new(350.0, 280.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(360.0, 280.0));
        assert_ne!(e.scene.active().mesh.groups(), &before[..], "shown while painting");
        e.cancel_drag();
        assert_eq!(e.scene.active().mesh.groups(), &before[..]);
        assert_eq!(e.history.undo_labels().count(), undo_count);
    }

    #[test]
    fn paint_groups_follows_symmetry_and_skips_hidden_faces() {
        let mut e = editor();
        e.symmetry.x = true;
        e.brush_kind = BrushKind::PaintGroups;
        drag(&mut e, Vec2::new(330.0, 300.0), Vec2::new(340.0, 300.0));
        let mesh = &e.scene.active().mesh;
        let side = |sign: f32| {
            mesh.triangles
                .iter()
                .zip(mesh.groups())
                .filter(|(t, g)| **g == 1 && (mesh.positions[t[0] as usize].x * sign) > 0.0)
                .count()
        };
        assert!(side(1.0) > 0 && side(-1.0) > 0, "both sides: {} {}", side(1.0), side(-1.0));
        // Hidden faces keep their group.
        e.undo();
        let tris = e.scene.active().mesh.triangle_count();
        e.scene.active_mut().mesh.set_hidden(vec![true; tris]);
        let mut mesh = e.scene.active().mesh.clone();
        assert!(!mesh.paint_group(Vec3::ZERO, 10.0, None, 5));
    }

    #[test]
    fn a_stamp_is_as_strong_as_a_short_stroke_and_follows_the_drag() {
        // Freehand: one brush-width stroke across the middle.
        let height = |e: &Editor| e.scene.active().mesh.positions.iter().map(|p| p.length()).fold(0.0, f32::max) - 1.0;
        let mut free = editor();
        free.brush_radius_pt = 40.0;
        drag(&mut free, Vec2::new(360.0, 300.0), Vec2::new(440.0, 300.0));
        let stroke = height(&free);
        // Stamp: dragging 40 px out from the middle (the same radius).
        let mut e = editor();
        e.stroke_mode = StrokeMode::Stamp;
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(420.0, 300.0));
        e.flush_drag();
        let small = height(&e);
        // Several moves within a frame stamp once, at the latest position.
        e.pointer_moved(Vec2::new(430.0, 300.0));
        e.pointer_moved(Vec2::new(440.0, 300.0));
        assert_eq!(height(&e), small, "nothing is stamped until the frame");
        e.flush_drag();
        let full = height(&e);
        assert!(small > 0.0 && full > small, "the stamp grows with the drag, live: {small} -> {full}");
        e.pointer_up();
        assert!((height(&e) - full).abs() < 1e-6, "release keeps what was shown");
        assert!(full > 0.6 * stroke, "about as strong as a short stroke: {full} vs {stroke}");
        assert_eq!(e.history.undo_labels().count(), 1, "one undo step, however long the drag");
        e.undo();
        assert!(height(&e) < 1e-4);
        // Escape while dragging takes the stamp back.
        let before = e.scene.active().mesh.positions.clone();
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(440.0, 300.0));
        e.flush_drag();
        assert_ne!(e.scene.active().mesh.positions, before);
        e.cancel_drag();
        assert_eq!(e.scene.active().mesh.positions, before);
        assert!(!e.history.can_undo());
        // A click stamps at the brush size.
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        e.pointer_up();
        assert!(height(&e) > 0.0);
    }

    #[test]
    fn dragging_the_gizmo_on_one_of_a_mirrored_pair_moves_the_other_mirrored() {
        // Two spheres, as Insert Primitive with Mirror X makes them, the
        // gizmo on the right one: dragging X moves them apart.
        let mut e = editor();
        let one = primitives::icosphere(2, 0.3).to_data();
        let mut data = one.clone();
        data.positions.iter_mut().for_each(|p| p.x += 0.6);
        let n = data.positions.len() as u32;
        data.positions.extend(one.positions.iter().map(|p| *p - Vec3::X * 0.6));
        data.triangles.extend(one.triangles.iter().map(|t| t.map(|v| v + n)));
        e.scene = Scene::new(Piece::new("Pair", Mesh::from_data(data)));
        e.symmetry.x = true;
        let bounds = e.scene.bounds();
        e.camera.frame(bounds);
        e.custom_gizmo_pivot = Some(Vec3::new(0.6, 0.0, 0.0));
        e.toggle_gizmo(GizmoMode::Move);
        let before = e.scene.active().mesh.positions.clone();
        let layout = e.gizmo_layout().expect("gizmo is shown");
        let end = layout.axes[0].expect("X handle visible from the front");
        drag(&mut e, end, end + (end - layout.center) * 0.5);
        let mesh = &e.scene.active().mesh;
        let (mut right, mut left) = (0.0, 0.0);
        for (v, old) in before.iter().enumerate() {
            let d = mesh.positions[v] - *old;
            assert!(d.y.abs() < 1e-4 && d.z.abs() < 1e-4, "along X only: {d}");
            if old.x > 0.0 { right += d.x } else { left += d.x }
        }
        assert!(right > 0.0, "the right sphere moves right");
        assert!((left + right).abs() < 1e-3 * right.abs().max(1.0), "the left moves left as far: {left} vs {right}");
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, before);
    }

    fn with_living() -> Editor {
        let mut e = editor();
        e.living.enabled = true;
        e.symmetry = Symmetry::default();
        e
    }

    #[test]
    fn subdivision_does_not_silently_bake_editable_strokes() {
        let mut e = with_living();
        e.add_level();
        assert_eq!(e.multires_level(), Some((1, 2)));
        draw_curve(&mut e);
        e.accept_curve();
        assert!(!e.living.listed(e.scene.active().id).is_empty());
        let before = e.scene.active().mesh.positions.clone();
        let revision = e.history.revision();

        e.subdivide(false);
        e.subdivide_background(false);
        e.living_sync();
        assert_eq!(e.multires_level(), Some((1, 2)));
        assert_eq!(e.scene.active().mesh.positions, before);
        assert_eq!(e.history.revision(), revision);
        assert!(!e.living.listed(e.scene.active().id).is_empty());
        assert!(e.job.is_none());
        assert!(e.status.contains("Bake all"));

        e.living_bake_active();
        e.step_level(-1);
        assert_eq!(e.multires_level(), Some((0, 2)));
    }

    #[test]
    fn adding_a_level_preserves_a_positional_stroke_through_undo_and_redo() {
        let mut e = with_living();
        draw_curve(&mut e);
        e.accept_curve();
        let id = e.living.listed(e.scene.active().id)[0].id;
        let original = e.living.listed(e.scene.active().id)[0].vertices.clone();
        e.add_level();
        e.living_sync();
        assert_eq!(e.multires_level(), Some((1, 2)));
        let projected = e.living.listed(e.scene.active().id)[0].vertices.clone();
        assert_ne!(projected, original);
        e.undo();
        e.living_sync();
        assert_eq!(e.living.listed(e.scene.active().id)[0].vertices, original);
        e.redo();
        e.living_sync();
        assert_eq!(e.living.listed(e.scene.active().id)[0].vertices, projected);
        e.living.selected = [id].into();
        let before = e.scene.active().mesh.positions.clone();
        e.living_set_strength(0.0);
        assert_ne!(e.scene.active().mesh.positions, before);
    }

    #[test]
    fn fine_layer_strength_survives_coarse_view_undo_and_reopen() {
        let mut e = with_living();
        e.add_level();
        assert_eq!(e.multires_level(), Some((1, 2)));
        let base = e.scene.active().mesh.positions.clone();
        draw_curve(&mut e);
        e.accept_curve();
        let id = e.living.listed(e.scene.active().id)[0].id;
        let full = e.scene.active().mesh.positions.clone();
        assert_ne!(base, full);
        e.step_level(-1);
        e.living_sync();
        assert_eq!(e.multires_level(), Some((0, 2)));
        e.living.selected = [id].into();
        e.living_set_strength(0.0);
        e.undo();
        assert_eq!(e.living.listed(e.scene.active().id)[0].strength, 1.0);
        e.redo();
        assert_eq!(e.living.listed(e.scene.active().id)[0].strength, 0.0);
        let bytes = format::encode(&e.scene_data());

        let mut reopened = with_living();
        let scene = Scene::from_data(format::decode(&bytes).unwrap()).unwrap();
        reopened.replace_document(scene, None);
        assert_eq!(reopened.multires_level(), Some((0, 2)));
        let id = reopened.living.listed(reopened.scene.active().id)[0].id;
        reopened.living.selected = [id].into();
        reopened.living_set_strength(0.5);
        reopened.step_level(1);
        reopened.living_sync();
        assert_eq!(reopened.multires_level(), Some((1, 2)));
        assert_eq!(reopened.living.listed(reopened.scene.active().id)[0].strength, 0.5);
        let by_position = |points: Vec<Vec3>| {
            let mut points: Vec<_> = points.into_iter().map(|p| (p * 1e4).round().as_ivec3().to_array()).collect();
            points.sort_unstable();
            points
        };
        let half: Vec<_> = base.iter().zip(full).map(|(&a, b)| a.lerp(b, 0.5)).collect();
        let mut expected = by_position(half);
        let got = by_position(reopened.scene.active().mesh.positions.clone());
        // Project-file reordering and floating point evaluation may move a
        // point by one unit at this precision.
        expected.sort_unstable();
        assert!(got.iter().zip(&expected).all(|(a, b)| a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1)));
    }

    #[test]
    fn painted_layer_strength_survives_coarse_view_preview_undo_and_reopen() {
        let mut e = with_living();
        e.add_level();
        e.brush_kind = BrushKind::Paint;
        e.paint_color = Vec3::new(0.15, 0.4, 0.65);
        *e.strength_mut(BrushKind::Paint) = 1.0;
        drag(&mut e, Vec2::new(345.0, 300.0), Vec2::new(455.0, 305.0));
        let piece = e.scene.active();
        let pid = piece.id;
        let id = e.living.listed(pid)[0].id;
        assert!(piece.mesh.is_painted());
        let fine = piece.mesh.clone();
        let expected: Vec<_> = fine.color.iter().map(|&c| Vec3::ONE.lerp(c, 0.5)).collect();
        let indices = piece.multires.as_ref().unwrap().level_indices(&fine);
        let mut expected_by_level = vec![Vec3::ONE; expected.len()];
        for (v, i) in indices.into_iter().enumerate() {
            expected_by_level[i as usize] = expected[v];
        }

        e.step_level(-1);
        assert_eq!(e.multires_level(), Some((0, 2)));
        assert_eq!(e.living.listed(pid)[0].id, id);
        let coarse = e.scene.active().mesh.color.clone();
        let coarse_error = |mesh: &Mesh| {
            mesh.color.iter().zip(&coarse).map(|(a, b)| (*a - *b).abs().max_element()).fold(0.0, f32::max)
        };
        e.living.selected = [id].into();
        e.living_preview_strength(0.0);
        assert!(!e.scene.active().mesh.is_painted());
        e.living_end_drag();
        let error = coarse_error(&e.scene.active().mesh);
        assert!(error < 1e-6, "coarse paint changed by {error}");
        e.living_set_strength(0.0);
        e.undo();
        assert_eq!(e.living.listed(pid)[0].strength, 1.0);
        let error = coarse_error(&e.scene.active().mesh);
        assert!(error < 1e-6, "coarse paint changed by {error}");
        e.redo();
        assert_eq!(e.living.listed(pid)[0].strength, 0.0);
        assert!(!e.scene.active().mesh.is_painted());

        let bytes = format::encode(&e.scene_data());
        let mut reopened = with_living();
        reopened.replace_document(Scene::from_data(format::decode(&bytes).unwrap()).unwrap(), None);
        let id = reopened.living.listed(reopened.scene.active().id)[0].id;
        reopened.living.selected = [id].into();
        reopened.living_set_strength(0.5);
        reopened.step_level(1);
        assert_eq!(reopened.multires_level(), Some((1, 2)));
        let piece = reopened.scene.active();
        let indices = piece.multires.as_ref().unwrap().level_indices(&piece.mesh);
        assert_eq!(indices.len(), expected_by_level.len());
        for (v, i) in indices.into_iter().enumerate() {
            assert!((piece.mesh.color[v] - expected_by_level[i as usize]).abs().max_element() < 1e-5);
        }
    }

    #[test]
    fn subdividing_a_stroke_with_also_paint_keeps_both_channels_editable() {
        // Inferred quad pairings can depend on geometry. Use Loop in both
        // editors to compare the same subdivision topology.
        let mut baseline = with_living();
        baseline.subdivision_scheme = oxy_mesh::multires::Scheme::Loop;
        baseline.add_level();
        let baseline = &baseline.scene.active().mesh;

        let mut e = with_living();
        e.subdivision_scheme = oxy_mesh::multires::Scheme::Loop;
        e.set_brush_also_paint(true);
        e.paint_color = Vec3::new(0.25, 0.55, 0.75);
        drag(&mut e, Vec2::new(345.0, 300.0), Vec2::new(455.0, 305.0));
        let pid = e.scene.active().id;
        let id = e.living.listed(pid)[0].id;
        e.add_level();
        let piece = e.scene.active();
        assert_eq!(e.multires_level(), Some((1, 2)));
        assert!(piece.mesh.is_painted());
        assert_ne!(piece.mesh.positions, baseline.positions);
        let full = piece.mesh.clone();
        e.living.selected = [id].into();
        e.living_set_strength(0.0);

        let piece = e.scene.active();
        let color_error = piece.mesh.color.iter().map(|&c| (c - Vec3::ONE).abs().max_element()).fold(0.0, f32::max);
        assert!(color_error < 1e-6, "subdivided paint changed by {color_error}");
        let by_level = |mesh: &Mesh| {
            let mut positions = vec![Vec3::ZERO; mesh.vertex_count()];
            for (&p, &i) in mesh.positions.iter().zip(mesh.source_vertices()) {
                positions[i as usize] = p;
            }
            positions
        };
        assert!(by_level(&piece.mesh).iter().zip(by_level(baseline)).all(|(&p, expected)| p.distance(expected) < 1e-5));
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, full.positions);
        assert_eq!(e.scene.active().mesh.color, full.color);
    }

    /// The newest recipe, replayed on `base`, matches the piece now.
    fn replay_matches(e: &Editor, base: &Mesh) {
        let recipe = e.living.strokes.iter().rev().find_map(|s| s.recipe.clone()).expect("a recipe");
        let mut again = base.clone();
        recipe.replay(&mut again, &mut |_, _| {});
        let mesh = &e.scene.active().mesh;
        assert_eq!(again.positions, mesh.positions);
        assert_eq!(again.color, mesh.color);
        assert_eq!(again.mask, mesh.mask);
    }

    #[test]
    fn kelvin_grab_mode_survives_switching_brushes_and_reopening_preferences() {
        use oxy_sculpt::{BrushPreset, KelvinGrabMode};

        let mut e = with_living();
        e.remember_brushes = true;
        e.brush_kind = BrushKind::KelvinGrab;
        e.sync_brush_look();
        e.set_kelvin_grab_mode(KelvinGrabMode::TriScale);
        let preset = BrushPreset::from_code(&e.capture_preset("Local grab").to_code()).unwrap();
        assert_eq!(preset.kelvin_grab_mode, KelvinGrabMode::TriScale);
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();

        let prefs = crate::settings::Settings::from_text(&e.settings().to_text());
        let mut restored = with_living();
        // Restoring the split-view preference lays out the canvas from this rect.
        restored.canvas_full = restored.canvas;
        restored.apply_settings(&prefs);
        restored.brush_kind = BrushKind::KelvinGrab;
        restored.sync_brush_look();
        assert_eq!(restored.kelvin_grab_mode(BrushKind::KelvinGrab), KelvinGrabMode::TriScale);
        restored.apply_preset(&BrushPreset::new("Default", BrushKind::KelvinGrab));
        assert_eq!(restored.kelvin_grab_mode(BrushKind::KelvinGrab), KelvinGrabMode::Adaptive);
        restored.apply_preset(&preset);

        restored.brush_radius_pt = 80.0;
        assert!(restored.living.enabled);
        let base = restored.scene.active().mesh.clone();
        drag(&mut restored, Vec2::new(400.0, 280.0), Vec2::new(460.0, 340.0));
        assert_ne!(restored.scene.active().mesh.positions, base.positions);
        let recipe = restored.living.strokes.last().expect("a living stroke").recipe.as_ref().expect("a grab recipe");
        assert_eq!(recipe.settings.kelvin_grab_mode, KelvinGrabMode::TriScale);
        replay_matches(&restored, &base);
        restored.undo();
        assert_eq!(restored.scene.active().mesh.positions, base.positions);
    }

    #[test]
    fn curve_stamp_line_and_a_declined_hold_keep_a_recipe() {
        let mut e = with_living();
        let base = e.scene.active().mesh.clone();
        draw_curve(&mut e);
        e.curve.as_mut().unwrap().weights[0] = (1.8, 0.4);
        e.update_curve();
        e.accept_curve();
        let recipe = e.living.strokes.last().unwrap().recipe.clone().unwrap();
        assert!(
            recipe.events.iter().any(|ev| {
                matches!(ev, oxy_sculpt::RecipeEvent::Modulation { size, strength } if *size > 1.2 && *strength < 0.9)
            }),
            "the curve point's size and strength are in the recipe"
        );
        replay_matches(&e, &base);

        for mode in [StrokeMode::Stamp, StrokeMode::Line] {
            let mut e = with_living();
            e.stroke_mode = mode;
            let base = e.scene.active().mesh.clone();
            drag(&mut e, Vec2::new(360.0, 300.0), Vec2::new(460.0, 280.0));
            assert_eq!(e.living.strokes.len(), 1, "{mode:?}");
            replay_matches(&e, &base);
        }

        let mut e = with_living();
        e.hold_to_curve_ask = true;
        let base = e.scene.active().mesh.clone();
        e.pointer = Some(Vec2::new(340.0, 300.0));
        e.pointer_down(PointerButton::Primary);
        for i in 1..=20 {
            e.pointer_moved(Vec2::new(340.0 + i as f32 * 4.0, 300.0));
        }
        assert!(e.tick_hold(Instant::now() + HOLD_TO_CURVE * 2));
        e.pointer_up();
        e.answer_hold_offer(false);
        assert_eq!(e.living.strokes.len(), 1);
        replay_matches(&e, &base);
    }

    #[test]
    fn paint_jitter_settings_and_stroke_colors_survive_undo_redo_and_replay() {
        let mut e = with_living();
        e.brush_kind = BrushKind::Paint;
        e.remember_brushes = true;
        e.settings_per_brush = false;
        e.paint_color = Vec3::new(0.75, 0.22, 0.18);
        let jitter = oxy_sculpt::PaintJitter { hue: 35.0, saturation: 25.0, value: 30.0, per_dab: true };
        e.set_paint_jitter(jitter);
        let preset = oxy_sculpt::BrushPreset::from_text(&e.capture_preset("Jitter").to_text()).unwrap();
        assert_eq!(preset.paint_jitter, jitter);
        assert_eq!(oxy_sculpt::BrushPreset::from_text("brush = paint").unwrap().paint_jitter, Default::default());
        let draft = crate::settings::Settings::from_text(&e.settings().to_text());
        let mut reopened = editor();
        reopened.apply_settings(&draft);
        assert_eq!(reopened.paint_jitter(BrushKind::Paint), jitter);
        assert_eq!(reopened.paint_jitter(BrushKind::Draw), Default::default());

        let base = e.scene.active().mesh.clone();
        let start = Vec2::new(360.0, 300.0);
        let end = Vec2::new(450.0, 310.0);
        e.sync_brush_look();
        e.spacing = 0.2;
        e.pressure = 0.55;
        e.pressure_strength = true;
        e.pressure_radius = true;
        drag(&mut e, start, end);
        let colors = e.scene.active().mesh.color.clone();
        assert_ne!(colors, base.color);
        let recipe = e.living.strokes[0].recipe.as_ref().unwrap().clone();
        assert_eq!(recipe.paint_jitter, jitter);
        assert_eq!(recipe.settings.spacing, 0.2);
        assert!(recipe.events.iter().any(|ev| matches!(ev, oxy_sculpt::RecipeEvent::Sample { sample, .. }
            if sample.pressure > 0.0 && sample.pressure < 1.0)));
        replay_matches(&e, &base);
        e.undo();
        assert!(e.scene.active().mesh.color == base.color);
        e.redo();
        assert!(e.scene.active().mesh.color == colors);
        drag(&mut e, start, end);
        assert_ne!(e.living.strokes.last().unwrap().recipe.as_ref().unwrap().paint_seed, recipe.paint_seed);
        e.undo();
        let id = e.living.strokes[0].id;
        e.living_open_edit(id).unwrap();
        assert_eq!(e.living_edit_recipe().unwrap().paint_seed, recipe.paint_seed);
        e.living_edit_setting(crate::living::StrokeSetting::Spacing(0.6), false);
        wait_job(&mut e);
        e.living_close_edit();
        assert_eq!(e.living.strokes[0].recipe.as_ref().unwrap().paint_seed, recipe.paint_seed);
        assert_ne!(e.scene.active().mesh.color, colors);
        e.undo();
        assert!(e.scene.active().mesh.color == colors);
    }

    #[test]
    fn paint_symmetry_and_grab_brushes_keep_a_recipe() {
        let mut e = with_living();
        e.brush_kind = BrushKind::Paint;
        e.paint_color = Vec3::new(0.2, 0.55, 0.1);
        let base = e.scene.active().mesh.clone();
        drag(&mut e, Vec2::new(360.0, 300.0), Vec2::new(450.0, 310.0));
        assert!(e.scene.active().mesh.color.iter().any(|c| c.x < 0.9), "paint landed");
        assert_eq!(e.living.strokes[0].recipe.as_ref().unwrap().paint, e.paint_color);
        replay_matches(&e, &base);

        let mut e = with_living();
        e.symmetry.x = true;
        e.scene.active_mut().symmetry_center = Some(Vec3::new(0.35, 0.0, 0.0));
        let base = e.scene.active().mesh.clone();
        drag(&mut e, Vec2::new(470.0, 280.0), Vec2::new(500.0, 330.0));
        let recipe = e.living.strokes.last().unwrap().recipe.clone().unwrap();
        assert_eq!(recipe.center, Vec3::new(0.35, 0.0, 0.0));
        replay_matches(&e, &base);

        let mut e = with_living();
        e.symmetry.radial = 5;
        e.symmetry.radial_axis = oxy_sculpt::Axis::Y;
        let base = e.scene.active().mesh.clone();
        drag(&mut e, Vec2::new(470.0, 300.0), Vec2::new(500.0, 340.0));
        assert_eq!(e.living.strokes.last().unwrap().recipe.as_ref().unwrap().symmetry.radial, 5);
        replay_matches(&e, &base);

        for kind in [BrushKind::TopoMove, BrushKind::KelvinTwist, BrushKind::KelvinScale] {
            let mut e = with_living();
            e.brush_kind = kind;
            e.brush_radius_pt = 80.0;
            let base = e.scene.active().mesh.clone();
            drag(&mut e, Vec2::new(400.0, 280.0), Vec2::new(460.0, 340.0));
            assert!(e.living.strokes.last().and_then(|s| s.recipe.clone()).is_some(), "{kind:?}");
            assert_ne!(e.scene.active().mesh.positions, base.positions, "{kind:?} moved the surface");
            replay_matches(&e, &base);
        }
    }

    #[test]
    fn masked_gizmo_pose_layer_fades_and_survives_a_project_round_trip() {
        let mut e = with_living();
        let piece = e.scene.active_mut();
        for (&p, mask) in piece.mesh.positions.iter().zip(&mut piece.mesh.mask) {
            *mask = if p.y < 0.0 { 1.0 } else { 0.0 };
        }
        let before = piece.mesh.positions.clone();
        let pid = piece.id;
        e.living_new_layer();
        let rotation = glam::Mat3::from_rotation_z(0.35);
        assert!(e.apply_gizmo_transform("Rotate", pose::Transform { linear: rotation, translate: Vec3::ZERO }));
        let full = e.scene.active().mesh.positions.clone();
        assert_ne!(before, full);
        assert!(before.iter().zip(&full).filter(|(p, _)| p.y < 0.0).all(|(a, b)| a == b));
        let record = e.living.listed(pid)[0];
        let group = record.group.unwrap();
        assert_eq!(record.label(), "Transform");
        e.living_set_group_strength(group, 0.0);
        assert!(e.scene.active().mesh.positions.iter().zip(&before).all(|(a, b)| a.distance(*b) < 1e-6));
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, full);
        e.redo();
        let bytes = format::encode(&e.scene_data());
        let mut loaded = with_living();
        loaded.replace_document(Scene::from_data(format::decode(&bytes).unwrap()).unwrap(), None);
        let record = loaded.living.listed(loaded.scene.active().id)[0];
        assert_eq!(record.label(), "Transform");
        let group = record.group.unwrap();
        loaded.living_set_group_strength(group, 1.0);
        let mesh = &loaded.scene.active().mesh;
        assert_eq!(mesh.vertex_count(), full.len());
        assert!(mesh.positions.iter().zip(mesh.source_vertices()).all(|(p, &v)| p.distance(full[v as usize]) < 1e-6));
    }

    #[test]
    fn dynamic_detail_curve_move_and_the_gizmo_are_not_recipes() {
        // The mesh is rebuilt: no living stroke, so no recipe.
        let mut e = dyntopo_editor();
        e.living.enabled = true;
        let before = e.scene.active().mesh.triangle_count();
        short_stroke(&mut e);
        e.living_sync();
        assert!(e.scene.active().mesh.triangle_count() > before);
        assert!(e.living.strokes.iter().all(|s| s.recipe.is_none()));

        // Dynamic detail is on, but this stroke doesn't rebuild the mesh.
        // It is still recorded without a recipe.
        let mut e = with_living();
        e.dyntopo = true;
        let (o, d) = e.camera.ray(Vec2::new(400.0, 300.0), e.canvas_size());
        let hit = e.scene.active().mesh.raycast(o, d).expect("the view hits the sphere");
        let radius = e.world_radius(hit.point, e.brush_radius_pt);
        let edge = {
            let mesh = &e.scene.active().mesh;
            let p = mesh.triangles[hit.triangle as usize].map(|v| mesh.positions[v as usize]);
            ((p[0] - p[1]).length() + (p[1] - p[2]).length() + (p[2] - p[0]).length()) / 3.0
        };
        let ratio = edge / (radius * 0.5);
        e.dyntopo_detail = ratio.clamp(0.1, 1.0).log(0.1).clamp(0.0, 1.0);
        let tris = e.scene.active().mesh.triangle_count();
        drag(&mut e, Vec2::new(380.0, 300.0), Vec2::new(440.0, 300.0));
        e.living_sync();
        assert_eq!(e.scene.active().mesh.triangle_count(), tris, "detail {ratio:.3} did not rebuild");
        assert!(e.living.strokes.iter().any(|s| s.listed()), "the stroke is still editable");
        assert!(e.living.strokes.iter().all(|s| s.recipe.is_none()), "but it has no recipe");

        let mut e = rod_editor();
        e.living.enabled = true;
        draw_along_rod(&mut e);
        let last = e.curve.as_ref().unwrap().points.len() - 1;
        let end = e.camera.project(e.curve.as_ref().unwrap().points[last].0, e.canvas_size()).unwrap();
        e.pointer = Some(end);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(end + Vec2::new(0.0, -80.0));
        e.pointer_up();
        e.accept_curve();
        assert!(e.scene.active().mesh.positions.iter().any(|p| p.y > 0.3));
        assert!(e.living.strokes.iter().all(|s| s.recipe.is_none()), "Curve Move is not a recipe");

        let mut e = with_living();
        e.toggle_gizmo(GizmoMode::Move);
        let layout = e.gizmo_layout().expect("gizmo");
        let end = layout.axes[0].expect("X handle");
        drag(&mut e, end, end + (end - layout.center));
        assert!(e.history.can_undo());
        let strokes = e.living.listed(e.scene.active().id);
        assert_eq!(strokes.len(), 1);
        assert_eq!(strokes[0].label(), "Transform");
        assert!(strokes[0].recipe.is_none(), "a gizmo move has no brush recipe");
    }

    #[test]
    fn brushes_sort_alphabetically() {
        let mut e = editor();
        e.sort_brushes_alphabetically();
        let names: Vec<String> = e.brush_order.iter().map(|k| k.label().to_lowercase()).collect();
        assert!(names.windows(2).all(|w| w[0] <= w[1]), "{names:?}");
        assert_eq!(e.brush_order.len(), BrushKind::ALL.len());
    }

    #[test]
    fn brush_size_works_in_an_empty_scene_with_the_size_on_the_model() {
        let mut e = editor();
        e.perform(Pending::New("empty"));
        e.set_radius_on_model(true);
        e.sync_model_radius();
        let range = e.world_radius_range();
        assert!(*range.end() > 0.1, "a usable size range: {range:?}");
        assert!(e.brush_radius_world <= *range.end() && e.brush_radius_pt > 2.0);
        let before = e.brush_radius_world;
        e.adjust_radius(1.25);
        assert!(e.brush_radius_world > before, "] grows the brush");
        e.adjust_radius(0.8);
        e.adjust_radius(0.8);
        assert!(e.brush_radius_world < before, "[ shrinks it");
    }

    #[test]
    fn floor_grid_shows_in_an_empty_scene() {
        let mut e = editor();
        e.perform(Pending::New("empty"));
        assert!(e.floor(&e.camera).is_some(), "the floor can be switched on with nothing in the scene");
    }

    #[test]
    fn new_empty_scene_has_no_pieces_and_stays_safe() {
        let mut e = editor();
        e.show_welcome = true;
        e.path = Some(std::path::PathBuf::from("/tmp/old.oxb"));
        e.add_primitive("cube");
        assert!(e.is_modified());
        e.request(Pending::New("empty"));
        assert!(e.pending.is_none(), "File > New opens a new tab without prompting to discard");
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.documents[0].scene.pieces.len(), 2, "original dirty tab stays untouched");
        assert_eq!(e.active_document, 1);
        assert!(e.scene.pieces.is_empty());
        assert!(e.scene.try_active().is_none());
        assert!(e.path.is_none());
        assert!(!e.show_welcome, "the Home window closes");
        assert!(!e.history.can_undo());
        assert_eq!(e.camera, Camera::default());

        // Framing and a brush dab leave the scene alone.
        e.camera.yaw = 0.4;
        e.camera.distance = 8.0;
        let cam = e.camera;
        e.frame_active();
        e.frame();
        e.perform_command(CommandId::Frame);
        assert_eq!(e.camera, cam);
        e.pointer = Some(Vec2::new(400.0, 300.0));
        e.brush_kind = BrushKind::Draw;
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(460.0, 330.0));
        e.pointer_up();
        assert!(e.scene.pieces.is_empty());
        assert!(!e.history.can_undo());
        assert!(!matches!(e.drag, Drag::Stroke { .. }));

        e.duplicate_active(None);
        e.start_poly_edit();
        e.start_retopo();
        e.toggle_gizmo(GizmoMode::Combined);
        e.remesh_active();
        e.add_level();
        e.invert_mask();
        e.subdivide(true);
        e.decimate_active();
        e.merge_visible();
        e.export(std::path::Path::new("/tmp/oxy-empty-export-should-not-exist.obj"));
        assert!(e.poly_edit.is_none());
        assert!(e.retopo.is_none());
        assert!(e.gizmo.is_none());
        assert!(e.scene.pieces.is_empty());
        assert!(e.status.contains("No piece") || e.status.contains("Nothing to export"), "{}", e.status);

        e.add_primitive("sphere");
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.active_index(), 0);
        assert!(e.scene.active().name.starts_with("Sphere"));
        e.undo();
        assert!(e.scene.pieces.is_empty(), "undo of the only piece returns to the empty scene");
        assert!(e.scene.try_active().is_none());
        e.redo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(e.scene.active().name.starts_with("Sphere"), "{}", e.scene.active().name);

        e.perform(Pending::New("empty"));
        let dir = std::env::temp_dir().join(format!("oxy-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("empty.oxb");
        assert!(e.save(&path), "{}", e.status);
        let mut f = editor();
        f.show_welcome = true;
        f.open(&path);
        assert!(!f.show_welcome);
        assert_eq!(f.scene.pieces.len(), 0, "{}", f.status);
        assert_eq!(f.path.as_deref(), Some(path.as_path()));
        let obj = dir.join("tri.obj");
        std::fs::write(&obj, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        f.import(&obj);
        assert_eq!(f.scene.pieces.len(), 1, "{}", f.status);
        assert_eq!(f.scene.active_index(), 0);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn multi_document_tab_lifecycle_and_switching() {
        let mut e = editor();
        assert_eq!(e.documents.len(), 1);
        assert_eq!(e.active_document, 0);
        assert!(e.is_empty_tab(0));

        // Tab 0 is modified
        e.add_primitive("cube");
        assert!(!e.is_empty_tab(0));
        assert_eq!(e.scene.pieces.len(), 2);
        let tab0_rev = e.history.revision();

        // New tab 1
        let tab1 = e.new_tab("plane");
        assert_eq!(tab1, 1);
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);
        assert_eq!(e.scene.pieces[0].name, "Plane");
        assert_eq!(e.history.revision(), 0);

        // Modifying tab 1 does not affect tab 0
        e.add_primitive("torus");
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.documents[0].scene.pieces.len(), 2);
        assert_eq!(e.documents[0].history.revision(), tab0_rev);

        // Switch back to tab 0
        e.switch_tab(0);
        assert_eq!(e.active_document, 0);
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.scene.pieces[1].name, "Cube");
        assert_eq!(e.history.revision(), tab0_rev);

        // Switch to tab 1 commits active stroke cleanly
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        assert!(e.is_stroking());
        e.switch_tab(1);
        assert_eq!(e.active_document, 1);
        assert!(!e.is_stroking());
    }

    #[test]
    fn open_reuses_empty_tab_or_focuses_already_open() {
        let dir = std::env::temp_dir().join(format!("oxy-tab-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path_a = dir.join("doc_a.oxb");
        let path_b = dir.join("doc_b.oxb");

        let mut e = editor();
        e.add_primitive("cube");
        assert!(e.save(&path_a));

        e.perform(Pending::New("empty"));
        e.add_primitive("plane");
        assert!(e.save(&path_b));

        // Fresh editor: tab 0 is empty starter
        let mut app = editor();
        assert!(app.is_empty_tab(0));
        app.open(&path_a);
        // Reuses empty tab 0
        assert_eq!(app.documents.len(), 1);
        assert_eq!(app.active_document, 0);
        assert_eq!(app.path.as_deref(), Some(path_a.as_path()));

        // Tab 0 has path and is not empty. Opening doc_b opens a new tab!
        app.open(&path_b);
        assert_eq!(app.documents.len(), 2);
        assert_eq!(app.active_document, 1);
        assert_eq!(app.path.as_deref(), Some(path_b.as_path()));

        // Opening path_a again switches to tab 0 instead of duplicating
        app.open(&path_a);
        assert_eq!(app.documents.len(), 2);
        assert_eq!(app.active_document, 0);

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn closing_tabs_and_last_tab_resets_welcome() {
        let mut e = editor();
        e.add_primitive("cube");
        e.new_tab("plane");
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);

        // Close clean tab 1
        e.perform_close_tab(1);
        assert_eq!(e.documents.len(), 1);
        assert_eq!(e.active_document, 0);

        // Closing last tab with unsaved work asks first, then perform resets to starter and shows welcome
        e.show_welcome = false;
        assert!(e.is_modified());
        e.request_close_tab(0);
        assert!(matches!(e.pending, Some(Pending::CloseTab(0))));
        e.perform(Pending::CloseTab(0));
        assert_eq!(e.documents.len(), 1);
        assert_eq!(e.active_document, 0);
        assert!(e.show_welcome);
        assert_eq!(e.path, None);
    }

    #[test]
    fn bound_scan_follows_a_brush_and_survives_undo_redo_and_reopen() {
        use oxy_doc::splats::SplatReference;
        use oxy_mesh::splat::Gaussian;

        let mut e = editor();
        e.symmetry.x = false;
        let near = e.camera.eye().normalize() * 1.01;
        let point = |center| Gaussian {
            center,
            radius: Vec3::splat(0.04),
            rotation: glam::Quat::IDENTITY,
            color: Vec3::X,
            opacity: 0.8,
        };
        let ctx = egui::Context::default();
        let mut preview = crate::splat_ui::Preview::default();
        let pose = |e: &Editor, preview: &mut crate::splat_ui::Preview| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let view = preview.view(&ctx, e).unwrap();
                if !preview.pending() {
                    break view.posed.unwrap();
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        e.scene.splat_reference = SplatReference::new("Two dots".into(), vec![point(near), point(-near)]);
        crate::splat_ui::start_bind(&mut e);
        wait_job(&mut e);
        assert!(e.scene.splat_reference.as_ref().unwrap().binding.is_some(), "{}", e.status);
        let rest = pose(&e, &mut preview);
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(416.0, 300.0));
        e.pointer_up();
        let moved = pose(&e, &mut preview);
        assert!(moved[0].center.distance(rest[0].center) > 0.0001);
        assert_eq!(moved[1].center, rest[1].center);

        e.undo();
        assert_eq!(pose(&e, &mut preview)[0].center, rest[0].center);
        e.redo();
        assert_eq!(pose(&e, &mut preview)[0].center, moved[0].center);

        let data = oxy_doc::format::decode(&oxy_doc::format::encode(&e.scene.to_data())).unwrap();
        let reopened = Scene::from_data(data).unwrap();
        let mut reopened_editor = editor();
        reopened_editor.scene = reopened;
        let loaded = pose(&reopened_editor, &mut preview);
        assert!(loaded[0].center.abs_diff_eq(moved[0].center, 1e-6));

        e.replace_active_mesh("Rebuild", primitives::icosphere(2, 1.0));
        assert!(preview.view(&ctx, &e).unwrap().posed.is_none());
        e.undo();
        assert_eq!(pose(&e, &mut preview)[0].center, moved[0].center);
        crate::splat_ui::restore_scan(&mut e);
        assert!(preview.view(&ctx, &e).unwrap().posed.is_none());
        e.undo();
        assert_eq!(pose(&e, &mut preview)[0].center, moved[0].center);
    }

    #[test]
    fn remesh_preserves_the_scan_pose_and_bake_keeps_only_the_crop() {
        use oxy_doc::splats::SplatReference;
        use oxy_mesh::splat::Gaussian;

        let mut e = editor();
        e.symmetry.x = false;
        let near = e.camera.eye().normalize() * 1.015;
        let splat = |center| Gaussian {
            center,
            radius: Vec3::new(0.025, 0.015, 0.04),
            rotation: glam::Quat::IDENTITY,
            color: Vec3::Y,
            opacity: 0.75,
        };
        let mut scan =
            SplatReference::new("Reference".into(), vec![splat(near), splat(-near), splat(Vec3::X * 12.0)]).unwrap();
        scan.placement.crop.x = 0.35;
        scan.placement.crop_offset.x = -1.0;
        scan.placement.opacity = 0.6;
        e.scene.splat_reference = Some(scan);
        crate::splat_ui::start_bind(&mut e);
        wait_job(&mut e);

        let pose = |scene: &Scene| {
            let scan = scene.splat_reference.as_ref().unwrap();
            let binding = scan.binding.as_ref().unwrap();
            let host = crate::splat_ui::target(scene, binding).unwrap();
            binding.data.pose(&scan.points, scan.bounds.center(), scan.to_world(), &host.mesh.positions)
        };
        let at_rest = pose(&e.scene);
        assert_eq!(at_rest.len(), 2);
        center(&mut e);
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(Vec2::new(416.0, 300.0));
        e.pointer_up();
        let edited: Vec<_> = pose(&e.scene).into_iter().map(|p| p.shape()).collect();
        assert!(edited[0].center.distance(at_rest[0].center) > 1e-4);
        let original = e.scene.splat_reference.as_ref().unwrap().clone();
        let original_topology = e.scene.active().mesh.topology_version();
        let shapes = |scene: &Scene| pose(scene).into_iter().map(|p| p.shape()).collect::<Vec<_>>();

        e.remesh_resolution = 36;
        e.oxyremesh_target_faces = 600;
        for remesh in [Editor::remesh_active, Editor::oxyremesh_active] {
            remesh(&mut e);
            wait_job(&mut e);
            assert!(e.status.contains("binding carried over"), "{}", e.status);
            assert_ne!(e.scene.active().mesh.topology_version(), original_topology);
            assert!(Arc::ptr_eq(&e.scene.splat_reference.as_ref().unwrap().points, &original.points));
            assert_eq!(shapes(&e.scene), edited);
            e.undo();
            assert_eq!(e.scene.active().mesh.topology_version(), original_topology);
            assert_eq!(e.scene.splat_reference.as_ref(), Some(&original));
            e.redo();
            assert_eq!(shapes(&e.scene), edited);
            let encoded = oxy_doc::format::encode(&e.scene.to_data());
            let loaded = Scene::from_data(oxy_doc::format::decode(&encoded).unwrap()).unwrap();
            assert_eq!(shapes(&loaded), edited);
            e.undo();
        }

        let ctx = egui::Context::default();
        let bound_export = crate::splat_ui::ExportScan::capture(&ctx, &e).unwrap();
        let revision_before_bake = e.history.revision();
        let dir = std::env::temp_dir().join(format!("oxybrush-gaussian-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = bound_export.save(dir.join("bound.ply")).unwrap();
        assert_eq!(e.history.revision(), revision_before_bake);
        let bound_read = crate::splat_ui::load(&path).unwrap();
        assert_eq!(bound_read.points.len(), edited.len());
        for (point, shape) in bound_read.points.iter().zip(&edited) {
            assert_eq!(point.center, shape.center);
            assert!(point.color.abs_diff_eq(Vec3::Y, 1e-7));
            assert!((point.opacity - 0.75).abs() < 1e-7);
        }

        crate::splat_ui::start_bake(&mut e);
        wait_job(&mut e);
        let baked = e.scene.splat_reference.as_ref().unwrap();
        assert!(baked.binding.is_none(), "{}", e.status);
        assert_eq!(baked.points.len(), 2);
        assert_eq!(baked.points[0].center, edited[0].center);
        assert_eq!(baked.placement.opacity, original.placement.opacity);
        let saved = crate::splat_ui::ExportScan::capture(&ctx, &e).unwrap().save(dir.join("baked.ply")).unwrap();
        let baked_read = crate::splat_ui::load(&saved).unwrap();
        assert_eq!(baked_read.points.len(), bound_read.points.len());
        for (baked_point, bound_point) in baked_read.points.iter().zip(bound_read.points.iter()) {
            assert!(baked_point.center.abs_diff_eq(bound_point.center, 2e-7));
            assert!(baked_point.radius.abs_diff_eq(bound_point.radius, 2e-7));
            assert!(baked_point.rotation.dot(bound_point.rotation).abs() > 0.999_999);
            assert_eq!((baked_point.color, baked_point.opacity), (bound_point.color, bound_point.opacity));
        }
        std::fs::remove_dir_all(dir).unwrap();
        e.undo();
        assert_eq!(e.scene.splat_reference.as_ref(), Some(&original));
        e.redo();
        assert_eq!(e.scene.splat_reference.as_ref().unwrap().points.len(), 2);
        assert!(e.scene.splat_reference.as_ref().unwrap().binding.is_none());
    }

    #[test]
    fn scan_mesh_adds_a_colored_piece_with_one_undo_and_honors_cancel() {
        use oxy_doc::splats::SplatReference;
        use oxy_mesh::splat::Gaussian;
        use oxy_topo::splat_mesh::Options;

        let mut e = editor();
        let scan = SplatReference::new(
            "Sample".into(),
            vec![Gaussian {
                center: Vec3::X,
                radius: Vec3::splat(0.2),
                rotation: glam::Quat::IDENTITY,
                color: Vec3::Y,
                opacity: 1.0,
            }],
        )
        .unwrap();
        e.scene.splat_reference = Some(scan.clone());
        let count = e.scene.pieces.len();
        let options = Options { resolution: 24, ..Default::default() };

        crate::splat_ui::start_mesh(&mut e, options);
        e.job.as_ref().unwrap().splat_mesh.as_ref().unwrap().cancel();
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), count);
        assert_eq!(e.status, "Scan conversion cancelled");

        crate::splat_ui::start_mesh(&mut e, options);
        e.scene.splat_reference.as_mut().unwrap().placement.offset = Vec3::Z;
        wait_job(&mut e);
        assert_eq!(e.scene.pieces.len(), count);
        assert!(e.status.contains("reference changed"));
        e.scene.splat_reference = Some(scan.clone());

        crate::splat_ui::start_mesh(&mut e, options);
        e.new_tab("empty");
        let deadline = Instant::now() + Duration::from_secs(10);
        while e.documents[0].job.is_some() && Instant::now() < deadline {
            e.poll_job();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(e.scene.pieces.is_empty());
        e.switch_tab(0);
        assert_eq!(e.scene.pieces.len(), count + 1);
        assert_eq!(e.scene.active().name, "Sample mesh");
        assert!(e.scene.active().mesh.color.iter().all(|c| c.abs_diff_eq(Vec3::Y, 1e-5)));
        assert_eq!(e.scene.splat_reference.as_ref(), Some(&scan));
        e.undo();
        assert_eq!(e.scene.pieces.len(), count);
        assert_eq!(e.scene.splat_reference.as_ref(), Some(&scan));
        e.redo();
        assert_eq!(e.scene.pieces.len(), count + 1);
    }

    #[test]
    fn background_job_tags_doc_id_and_applies_to_origin_tab() {
        let mut e = editor();
        let tab0_id = e.documents[0].id;
        let p_mesh = oxy_mesh::primitives::icosphere(2, 0.5);

        // Start job on Tab 0
        e.start_job("Background primitive".into(), Vec::new(), move || {
            Ok(JobResult::Primitive("JobPiece".into(), p_mesh))
        });
        assert!(e.documents[0].job.is_some());
        assert_eq!(e.documents[0].job.as_ref().unwrap().doc_id, tab0_id);

        // Switch to Tab 1
        e.new_tab("plane");
        assert_eq!(e.active_document, 1);
        assert_eq!(e.scene.pieces.len(), 1);

        // Wait for background worker to complete, then poll while Tab 1 is active: result must apply to Tab 0!
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut polled = false;
        while !polled && std::time::Instant::now() < deadline {
            polled = e.poll_job();
            if !polled {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        assert!(polled);
        assert!(e.documents[0].job.is_none());
        assert_eq!(e.documents[0].scene.pieces.len(), 2);
        assert_eq!(e.documents[0].scene.pieces[1].name, "JobPiece");

        // Active tab (Tab 1) must be completely untouched
        assert_eq!(e.active_document, 1);
        assert_eq!(e.scene.pieces.len(), 1);
        assert_eq!(e.scene.pieces[0].name, "Plane");
    }

    #[test]
    fn background_job_on_closed_tab_is_safely_discarded() {
        let mut e = editor();
        e.add_primitive("cube");
        e.new_tab("plane");
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);

        // Start job on Tab 1
        e.start_job("Discarded job".into(), Vec::new(), move || {
            Ok(JobResult::Primitive("Ghost".into(), oxy_mesh::primitives::cube(1, 1.0)))
        });
        assert!(e.documents[1].job.is_some());

        // Close Tab 1 while job is running
        e.perform_close_tab(1);
        assert_eq!(e.documents.len(), 1);
        assert_eq!(e.active_document, 0);

        // Polling job does not panic or touch remaining tab
        assert!(!e.poll_job());
        assert_eq!(e.scene.pieces.len(), 2);
    }

    #[test]
    fn tab_shortcuts_and_reorder_and_history() {
        let mut e = editor();
        e.add_primitive("cube");
        assert_eq!(e.documents.len(), 1);

        // NewTab via command
        e.perform_command(CommandId::NewTab);
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);
        e.add_primitive("plane");

        // Third tab
        e.perform_command(CommandId::NewTab);
        assert_eq!(e.documents.len(), 3);
        assert_eq!(e.active_document, 2);
        e.add_primitive("sphere");

        // NextTab cycles forward: 2 -> 0 -> 1 -> 2
        e.perform_command(CommandId::NextTab);
        assert_eq!(e.active_document, 0);
        e.perform_command(CommandId::NextTab);
        assert_eq!(e.active_document, 1);

        // PrevTab cycles backward: 1 -> 0 -> 2
        e.perform_command(CommandId::PrevTab);
        assert_eq!(e.active_document, 0);
        e.perform_command(CommandId::PrevTab);
        assert_eq!(e.active_document, 2);

        // Tab1..Tab9 direct switching
        e.perform_command(CommandId::Tab1);
        assert_eq!(e.active_document, 0);
        e.perform_command(CommandId::Tab2);
        assert_eq!(e.active_document, 1);
        e.perform_command(CommandId::Tab3);
        assert_eq!(e.active_document, 2);

        // Reordering tabs
        // Current order: Tab 0 (Cube), Tab 1 (Plane), Tab 2 (Sphere). Active is 2 (Sphere).
        e.reorder_tab(2, 0);
        // After moving index 2 to 0: Sphere is at 0, Cube at 1, Plane at 2. Active should track Sphere -> index 0.
        assert_eq!(e.active_document, 0);
        assert_eq!(e.documents[0].scene.pieces.len(), 2); // default + sphere
        assert_eq!(e.documents[1].scene.pieces.len(), 2); // default + cube
        assert_eq!(e.documents[2].scene.pieces.len(), 2); // default + plane

        // Closed tab history and ReopenClosedTab
        let dir = std::env::temp_dir().join(format!("oxy-tab-sc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("saved_tab.oxb");
        assert!(e.save(&path));
        let closed_path = path.clone();

        // Close active tab (Tab 0)
        e.perform_command(CommandId::CloseTab);
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.closed_tab_history.last(), Some(&closed_path));

        // ReopenClosedTab
        e.perform_command(CommandId::ReopenClosedTab);
        assert_eq!(e.documents.len(), 3);
        assert_eq!(e.path.as_ref(), Some(&closed_path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_tab_quit_request_and_save_all() {
        let mut e = editor();
        e.add_primitive("cube");
        e.new_tab("plane");
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);

        // Modify tab 0 (inactive tab)
        e.documents[0].scene.pieces[0].name = "Modified".into();
        assert!(e.documents[0].is_dirty());
        assert!(!e.documents[1].is_dirty());

        // While active tab is clean, requesting quit still detects dirty background tab
        e.request(Pending::Quit);
        assert_eq!(e.pending, Some(Pending::Quit));

        // Save doc 0 to clear dirty state
        let dir = std::env::temp_dir().join(format!("oxy-tab-quit-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("tab0.oxb");
        assert!(e.save_doc(0, &path));
        assert!(!e.documents[0].is_dirty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn revert_per_tab_keeps_other_tabs() {
        let mut e = editor();
        e.add_primitive("cube");
        let dir = std::env::temp_dir().join(format!("oxy-tab-rev-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p1 = dir.join("p1.oxb");
        assert!(e.save(&p1));

        // New tab
        e.new_tab("plane");
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);

        // Switch back to tab 0
        e.switch_tab(0);
        let orig_cam = e.camera;
        // Make an edit in tab 0
        e.add_primitive("sphere");
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.is_modified());
        assert!(e.can_revert());

        // Revert now
        e.revert_now();
        assert_eq!(e.scene.pieces.len(), 2);
        assert_eq!(e.camera.distance, orig_cam.distance);

        // Other tab (Tab 1) must remain untouched
        assert_eq!(e.documents[1].scene.pieces.len(), 1);
        assert_eq!(e.documents[1].scene.pieces[0].name, "Plane");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_restore_opens_tabs_skips_missing_and_recovery_wins() {
        let dir = std::env::temp_dir().join(format!("oxy-session-restore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a_path = dir.join("a.oxb");
        let b_path = dir.join("b.oxb");
        let missing_path = dir.join("missing.oxb");
        let auto_a_path = dir.join("autosave-1-1.oxb");
        let other_recent = dir.join("other_recent.oxb");

        let mut seed_a = editor();
        seed_a.scene.pieces[0].name = "SavedA".into();
        assert!(seed_a.save(&a_path));

        let mut seed_b = editor();
        seed_b.scene.pieces[0].name = "SavedB".into();
        assert!(seed_b.save(&b_path));

        let mut seed_auto = editor();
        seed_auto.add_primitive("cone");
        let cone_idx = seed_auto.scene.active_index();
        seed_auto.scene.pieces[cone_idx].name = "RecoveredCone".into();
        assert!(seed_auto.save(&auto_a_path));

        // When recovery holds an autosave for `a_path`, session restore skips opening `a_path`
        // (so recovery wins without opening a duplicate), skips missing files, and preserves recent_files.
        let mut e = editor();
        e.restore_session = true;
        e.recent_files = vec![other_recent.clone()];
        e.recoverable = vec![oxy_doc::autosave::Recoverable {
            path: auto_a_path.clone(),
            modified: std::time::SystemTime::now(),
            source_path: Some(a_path.clone()),
        }];
        let opened = e.restore_session(&[a_path.clone(), missing_path, b_path.clone()], 2);
        assert_eq!(opened, 1);
        assert_eq!(e.documents.len(), 1);
        assert_eq!(e.scene.pieces[0].name, "SavedB");
        assert!(e.status.contains("missing"), "{}", e.status);
        assert_eq!(e.recent_files, vec![other_recent]);

        // Recovering brings back the unsaved edits for `a_path` in its own tab without touching `b_path`.
        e.recover_all();
        assert_eq!(e.documents.len(), 2);
        assert!(e.documents.iter().any(|d| d.scene.pieces.iter().any(|p| p.name == "SavedB")));
        let recovered_doc =
            e.documents.iter().find(|d| d.scene.pieces.iter().any(|p| p.name == "RecoveredCone")).unwrap();
        assert_eq!(recovered_doc.path.as_ref(), Some(&a_path));
        assert!(recovered_doc.is_dirty());

        // Clean launch restores both saved tabs in order and selects `active`.
        let mut e2 = editor();
        e2.restore_session = true;
        let opened2 = e2.restore_session(&[a_path.clone(), b_path.clone()], 1);
        assert_eq!(opened2, 2);
        assert_eq!(e2.documents.len(), 2);
        assert_eq!(e2.active_document, 1);
        let settings = e2.settings();
        assert_eq!(settings.session_files, vec![a_path, b_path]);
        assert_eq!(settings.session_active, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_files_focuses_open_tab_and_drops_empty_tab() {
        let dir = std::env::temp_dir().join(format!("oxy-recent-focus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a_path = dir.join("a.oxb");
        let mut seed = editor();
        assert!(seed.save(&a_path));

        let mut e = editor();
        assert!(e.open_project(&a_path));
        e.add_primitive("cube");
        assert!(e.is_modified());
        let dirty_pieces = e.scene.pieces.len();

        // Opening an empty starter tab, then clicking `a.oxb` in Recent files focuses tab 0 and drops the empty tab.
        let empty_idx = e.new_tab("empty");
        assert!(e.is_empty_tab(empty_idx));
        assert_eq!(e.documents.len(), 2);
        e.open_recent(&a_path);
        assert_eq!(e.documents.len(), 1);
        assert_eq!(e.active_document, 0);
        assert_eq!(e.scene.pieces.len(), dirty_pieces);
        assert!(e.pending.is_none());

        // Clicking `a.oxb` in Recent files while already on dirty tab 0 also focuses without a discard prompt.
        e.open_recent(&a_path);
        assert!(e.pending.is_none());
        assert!(e.status.contains("Switched to"), "{}", e.status);
        assert_eq!(e.scene.pieces.len(), dirty_pieces);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_and_paste_piece_across_tabs_with_living_strokes_and_undo() {
        let mut e = editor();
        e.living.enabled = true;
        center(&mut e);
        let p = e.pointer.unwrap();
        e.pointer_down(PointerButton::Primary);
        e.pointer_moved(p + Vec2::new(10.0, 0.0));
        e.pointer_moved(p + Vec2::new(22.0, 0.0));
        e.pointer_moved(p + Vec2::new(35.0, 0.0));
        e.pointer_up();
        let parent_id = e.scene.pieces[0].id;
        assert!(!e.living.listed(parent_id).is_empty(), "expected recorded living stroke");

        e.add_primitive("cube");
        let child_id = e.scene.pieces[1].id;
        e.place_pieces_as_children(&[child_id], parent_id);
        e.documents[0].scene.set_active(0);
        e.toggle_piece_pick(1);
        let rev_before_copy = e.history.revision();
        assert_eq!(e.copy_pieces(), 2);
        assert_eq!(e.history.revision(), rev_before_copy, "copy must not edit history");

        // Paste into Tab 1 as one undo step preserving hierarchy and living strokes.
        e.new_tab("plane");
        e.living.enabled = true;
        assert_eq!(e.paste_pieces(), 2);
        assert_eq!(e.scene.pieces.len(), 3);
        let pasted_parent_id = e.scene.pieces[1].id;
        assert_eq!(e.scene.pieces[2].parent, Some(pasted_parent_id));
        assert!(!e.living.listed(pasted_parent_id).is_empty());
        assert_eq!(e.history.undo_labels().count(), 1);

        e.undo();
        assert_eq!(e.scene.pieces.len(), 1);
        assert!(e.living.listed(pasted_parent_id).is_empty());

        e.redo();
        assert_eq!(e.scene.pieces.len(), 3);
        assert_eq!(e.scene.pieces[2].parent, Some(e.scene.pieces[1].id));

        // When living stroke budget is exhausted in the destination tab, meshes still paste baked.
        e.new_tab("plane");
        e.living.enabled = true;
        e.living.budget_mb = 0;
        assert_eq!(e.paste_pieces(), 2);
        assert_eq!(e.scene.pieces.len(), 3);
        assert!(e.living.strokes.is_empty());
        assert!(e.status.contains("baked"), "{}", e.status);
    }

    #[test]
    fn shared_undo_cap_evicts_lru_inactive_tab_first() {
        let sculpt_twice = |e: &mut Editor| {
            for dx in [18.0_f32, -18.0_f32] {
                center(e);
                let p = e.pointer.unwrap();
                e.pointer_down(PointerButton::Primary);
                e.pointer_moved(p + Vec2::new(dx, 0.0));
                e.pointer_up();
            }
        };

        let mut e = editor();
        sculpt_twice(&mut e);

        e.new_tab("sphere");
        sculpt_twice(&mut e);

        e.new_tab("sphere");
        sculpt_twice(&mut e);

        // Touch Tab 1 then Tab 2 so LRU inactive order is Tab 0 (oldest) -> Tab 1 (newer), with Tab 2 active.
        e.switch_tab(1);
        e.switch_tab(2);

        e.documents[0].history.compress_inactive();
        e.documents[1].history.compress_inactive();
        assert!(e.documents[0].history.used_bytes() > 0);
        let cap = e.documents[2].history.used_bytes() + e.documents[1].history.used_bytes();
        e.shared_undo_cap_bytes = cap;
        e.enforce_shared_undo_cap();

        assert_eq!(e.documents[0].history.undo_labels().count(), 0, "LRU inactive tab should evict first");
        assert_eq!(e.documents[1].history.undo_labels().count(), 2, "newer inactive tab should remain");
        assert_eq!(e.documents[2].history.undo_labels().count(), 2, "active tab should remain intact");
    }

    #[test]
    fn wasm_plugin_preview_survives_tab_switch_and_mismatched_result_is_refused() {
        let dir = std::env::temp_dir().join(format!("oxy-app-wasm-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("prev")).unwrap();
        std::fs::write(
            dir.join("prev/plugin.json"),
            r#"{"name":"PreviewTest","api":3,"capabilities":["read_mesh","edit_mesh"],
                "commands":[{"id":"go","label":"Mask preview","preview":true}],
                "params":[{"id":"n","min":0,"max":10,"step":1,"default":1}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("prev/plugin.wat"),
            r#"(module
              (import "oxybrush" "active_piece" (func $active (result i32)))
              (import "oxybrush" "vertex_count" (func $vc (param i32) (result i32)))
              (import "oxybrush" "write_mask" (func $wm (param i32 i32 i32) (result i32)))
              (memory (export "memory") 64)
              (func (export "run") (param i32)
                (local $p i32) (local $n i32) (local $i i32)
                (local.set $p (call $active))
                (local.set $n (call $vc (local.get $p)))
                (block $d (loop $l
                  (br_if $d (i32.ge_u (local.get $i) (local.get $n)))
                  (f32.store (i32.add (i32.const 1024) (i32.mul (local.get $i) (i32.const 4))) (f32.const 0.75))
                  (local.set $i (i32.add (local.get $i) (i32.const 1)))
                  (br $l)))
                (drop (call $wm (local.get $p) (i32.const 1024) (local.get $n)))))"#,
        )
        .unwrap();

        let mut e = editor();
        e.load_wasm_plugins_from(&dir);
        let slot = e.wasm_plugins.iter().position(|p| p.name == "PreviewTest").unwrap();
        let tab0_id = e.documents[0].id;
        e.start_plugin_preview(slot, 0);
        wait_job(&mut e);
        assert!(e.plugin_preview_mut().is_some(), "preview should show on origin tab");

        // Switching to Tab 1 keeps Tab 0's preview stored without drawing it on Tab 1.
        e.new_tab("plane");
        e.update_plugin_previews();
        assert!(e.wasm_plugins[slot].preview.is_some());
        assert!(e.plugin_preview_mut().is_none());

        // Delivering a result tagged for Tab 0 while Tab 1 is active refuses to modify Tab 1.
        let tab1_mask_before = e.scene.active().mesh.mask.clone();
        let plugin = e.wasm_plugins[slot].plugin.take().unwrap();
        let mut wrong_res = oxy_plugin::RunResult::default();
        wrong_res.masks.push((0, vec![0.5; tab1_mask_before.len()]));
        let job = crate::wasm_plugins::PluginJob {
            doc_id: tab0_id,
            slot,
            plugin,
            label: "Plugin: PreviewTest — Mask preview".into(),
            pieces: vec![e.documents[0].scene.active().id],
            result: Ok(wrong_res),
            viewport_image: None,
            preview: None,
        };
        e.finish_plugin_job(job, 0.1);
        assert_eq!(e.scene.active().mesh.mask, tab1_mask_before);
        assert!(e.status.contains("discarded"), "{}", e.status);
        assert!(e.wasm_plugins[slot].plugin.is_some());
        assert!(e.wasm_plugins[slot].preview.is_some(), "existing preview should stay for Tab 0");

        // Returning to Tab 0 brings back its preview and allows accepting it.
        e.switch_tab(0);
        assert!(e.plugin_preview_mut().is_some());
        e.accept_plugin_preview(slot);
        assert!(e.scene.active().mesh.mask.iter().all(|&v| (v - 0.75).abs() < 1e-4));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bridge_link_opens_in_new_tab_and_close_removes_only_link_tab() {
        let dir = std::env::temp_dir().join(format!("oxy-bridge-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("Suzanne.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let manifest_path = dir.join("bridge.oxylink.json");
        std::fs::write(
            &manifest_path,
            r#"{
              "format": "oxybrush-link",
              "version": 1,
              "app": "Blender",
              "objects": [
                {
                  "name": "Suzanne",
                  "obj": "Suzanne.obj",
                  "result": "out/Suzanne.obj",
                  "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]
                }
              ],
              "new_pieces": "out"
            }"#,
        )
        .unwrap();

        let mut e = editor();
        e.add_primitive("cube");
        assert!(e.open_link(&manifest_path));
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);
        assert_eq!(e.documents[1].title(), "Blender link");
        assert!(e.documents[1].bridge.is_some());
        assert_eq!(e.scene.pieces[0].name, "Suzanne");

        // Sending back with close closes only the link tab and leaves Tab 0 intact.
        e.send_back_link(true);
        assert!(dir.join("out/Suzanne.obj").is_file());
        assert_eq!(e.documents.len(), 1);
        assert_eq!(e.active_document, 0);
        assert!(e.documents[0].bridge.is_none());
        assert_eq!(e.scene.pieces.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_tab_command_always_adds_tab_even_from_untouched_starter() {
        let mut e = editor();
        assert!(e.is_empty_tab(0), "initial tab should be untouched starter");
        assert_eq!(e.documents.len(), 1);

        // Explicit CommandId::NewTab (Ctrl+T) and add_tab ("+" button) always open a new tab.
        e.perform_command(CommandId::NewTab);
        assert_eq!(e.documents.len(), 2);
        assert_eq!(e.active_document, 1);

        e.add_tab("plane");
        assert_eq!(e.documents.len(), 3);
        assert_eq!(e.active_document, 2);

        // File > New on a dirty tab opens a new tab without discarding or prompting.
        e.add_primitive("cube");
        assert!(e.is_modified());
        e.request(Pending::New("cube"));
        assert!(e.pending.is_none());
        assert_eq!(e.documents.len(), 4);
        assert_eq!(e.active_document, 3);
        assert_eq!(e.scene.pieces[0].name, "Cube");
        assert_eq!(e.documents[2].scene.pieces.len(), 2);
    }
}
