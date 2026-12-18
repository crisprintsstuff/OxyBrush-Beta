//! OxyMorph (RFC 0056): sculpt and mix two editable variants.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use crate::{
    document::Document,
    editor::{Editor, JobResult},
};
use glam::{Vec2, Vec3};
use oxy_doc::{MORPH_MAX_TRIANGLES, MorphBinding, MorphCamera, MorphView, Piece, SavedMorph};
use oxy_mesh::{
    Aabb, Mesh, RayHit,
    morph::{MixBrush, MixWeight, matches_topology, oriented_face, surface_dab},
};
use rayon::prelude::*;

const MAX_PAINT_STROKES: usize = 32;
const KEEP_A: [u8; 3] = [66, 156, 245];
const KEEP_B: [u8; 3] = [248, 146, 62];
const NEUTRAL: [u8; 3] = [185, 185, 185];
pub(crate) const MATCAP_MIX: &str = "matcap-mix:";

/// A baked mix stores references to its matcaps, like other custom materials.
/// Only resolve the texture when a render slot needs to be uploaded.
pub(crate) fn mixed_matcap_pixels(ed: &Editor, key: &str) -> Option<Vec<u8>> {
    use oxy_render::MatcapPreset;
    use std::sync::OnceLock;
    static PRESETS: [OnceLock<Vec<u8>>; MatcapPreset::ALL.len()] = [const { OnceLock::new() }; MatcapPreset::ALL.len()];

    fn pixels(ed: &Editor, key: &str, remaining: u8) -> Option<Vec<u8>> {
        if let Some(recipe) = key.strip_prefix(MATCAP_MIX) {
            if remaining == 0 || recipe.len() > 4096 {
                return None;
            }
            let (mix, a, b): (u8, String, String) = serde_json::from_str(recipe).ok()?;
            let a = pixels(ed, &a, remaining - 1)?;
            let b = pixels(ed, &b, remaining - 1)?;
            let (a_weight, b_weight) = (u16::from(255 - mix), u16::from(mix));
            return Some(
                a.iter()
                    .zip(&b)
                    .map(|(&a, &b)| ((u16::from(a) * a_weight + u16::from(b) * b_weight + 127) / 255) as u8)
                    .collect(),
            );
        }
        match ed.resolve_material(key)? {
            Ok(preset) => {
                let i = MatcapPreset::ALL.iter().position(|&p| p == preset)?;
                Some(PRESETS[i].get_or_init(|| oxy_render::matcap::generate(preset, oxy_render::MATCAP_SIZE)).clone())
            }
            Err(image) => Some(image.to_vec()),
        }
    }
    pixels(ed, key, 5)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComparePane {
    A,
    Mix,
    B,
}

impl ComparePane {
    pub(crate) const ALL: [Self; 3] = [Self::A, Self::Mix, Self::B];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Mix => "Mix",
            Self::B => "B",
        }
    }

    pub(crate) fn source(self, [a, b]: [u64; 2]) -> Option<u64> {
        match self {
            Self::A => Some(a),
            Self::Mix => None,
            Self::B => Some(b),
        }
    }

    pub(crate) fn rect(self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        let gap = crate::split_view::DIVIDER_PX.min(w * 0.1);
        let side = ((w - 2.0 * gap) / 3.0).floor().max(1.0);
        let middle = (w - 2.0 * (side + gap)).max(1.0);
        match self {
            Self::A => [x, y, side, h],
            Self::Mix => [x + side + gap, y, middle, h],
            Self::B => [x + side + middle + 2.0 * gap, y, side, h],
        }
    }

    pub(crate) fn at(canvas: [f32; 4], pos: Vec2) -> Option<Self> {
        Self::ALL.into_iter().find(|pane| {
            let [x, y, w, h] = pane.rect(canvas);
            pos.x >= x && pos.x < x + w && pos.y >= y && pos.y < y + h
        })
    }
}

fn map_color(weight: MixWeight) -> Vec3 {
    let [a, b] = weight.pins();
    let rgb = |color: [u8; 3]| Vec3::from_array(color.map(|c| f32::from(c) / 255.0));
    rgb(KEEP_A) * a + rgb(KEEP_B) * b + rgb(NEUTRAL) * (1.0 - a - b).max(0.0)
}

#[derive(Clone, Copy, PartialEq)]
struct PreviewKey {
    a: [u64; 2],
    b: [u64; 2],
    mix: f32,
    show_map: bool,
    blend_paint: bool,
}

impl PreviewKey {
    fn new(a: &Mesh, b: &Mesh, state: &OxyMorph) -> Self {
        let edits = |mesh: &Mesh| [mesh.edit_version(), mesh.face_version()];
        Self { a: edits(a), b: edits(b), mix: state.mix, show_map: state.show_map, blend_paint: state.blend_paint }
    }
}

struct MixPreview {
    key: PreviewKey,
    mesh: Mesh,
}

impl MixPreview {
    fn refresh(&mut self, key: PreviewKey, a: &Mesh, positions: Vec<Vec3>, colors: Option<Vec<Vec3>>) {
        let mesh = &mut self.mesh;
        let colors = colors.as_deref();
        let update_colors = colors.is_some() || !key.show_map;
        let colors = colors.unwrap_or(&a.color);
        let mut dirty = Vec::new();
        for (v, (&before, &after)) in mesh.positions.iter().zip(&positions).enumerate() {
            let mask_changed = mesh.mask[v] != a.mask[v];
            let color_changed = update_colors && mesh.color[v] != colors[v];
            if mask_changed {
                mesh.mask[v] = a.mask[v];
            }
            if color_changed {
                mesh.color[v] = colors[v];
            }
            if before != after || mask_changed || color_changed {
                dirty.push(v as u32);
            }
        }
        if dirty.len() > (mesh.vertex_count() / 8).max(2048) {
            mesh.replace_positions(positions);
        } else {
            for &vertex in &dirty {
                mesh.positions[vertex as usize] = positions[vertex as usize];
            }
            mesh.update_after_move(&dirty);
        }
        self.key = key;
    }
}

type PaintChange = Vec<(u32, MixWeight)>;
type SavedControls = (u64, MorphView, Option<MixBrush>, [f32; 3], [bool; 3]);

/// Retain a surface for pin transfer when A changes topology or displayed level.
struct PinSurface {
    edit: u64,
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

impl PinSurface {
    fn new(mesh: &Mesh) -> Arc<Self> {
        Arc::new(Self {
            edit: mesh.edit_version(),
            positions: mesh.positions.clone(),
            triangles: mesh.triangles.clone(),
        })
    }
}

pub struct BindResult {
    session: Arc<()>,
    sources: [u64; 2],
    versions: [[u64; 2]; 2],
    binding: MorphBinding,
    pins: Option<Vec<MixWeight>>,
    pin_surface: Option<Arc<PinSurface>>,
}

fn versions(piece: &Piece) -> [u64; 2] {
    [piece.mesh.topology_version(), piece.mesh.edit_version()]
}

fn valid_source(piece: &Piece) -> bool {
    piece.spheres.is_none() && piece.link.is_none() && (1..=MORPH_MAX_TRIANGLES).contains(&piece.mesh.triangle_count())
}

fn blend_values(a: &[Vec3], b: &[Vec3], mix: f32, weights: &[MixWeight], binding: Option<&MorphBinding>) -> Vec<Vec3> {
    if let Some(binding) = binding {
        return a
            .par_iter()
            .zip(weights)
            .enumerate()
            .map(|(v, (&a, &weight))| weight.position(a, binding.sample(v, b), mix))
            .collect();
    }
    a.par_iter().zip(b).zip(weights).map(|((&a, &b), &weight)| weight.position(a, b, mix)).collect()
}

struct PaintStroke {
    brush: MixBrush,
    last: Option<Vec2>,
    // Keep the strongest dab so the stroke's strength does not depend on
    // pointer speed or the number of overlapping samples.
    sampled: HashMap<u32, (MixWeight, f32)>,
}

pub(crate) struct OxyMorph {
    session: Arc<()>,
    a: u64,
    b: Option<u64>,
    topology: u64,
    correspondence: Option<(u64, MorphBinding)>,
    pin_surface: Option<Arc<PinSurface>>,
    mix: f32,
    preview: Option<MixPreview>,
    compare: Option<ComparePane>,
    weights: Vec<MixWeight>,
    brush: Option<MixBrush>,
    radius: f32,
    strength: f32,
    show_map: bool,
    blend_paint: bool,
    blend_material: bool,
    stroke: Option<PaintStroke>,
    undo: VecDeque<PaintChange>,
    redo: Vec<PaintChange>,
}

impl OxyMorph {
    fn accepts(&self, piece: &Piece) -> bool {
        let topology = match &self.correspondence {
            Some((topology, _)) if self.b == Some(piece.id) => *topology,
            _ => self.topology,
        };
        valid_source(piece) && piece.mesh.topology_version() == topology
    }

    fn sample_b(&self, vertex: usize, values: &[Vec3]) -> Vec3 {
        self.correspondence.as_ref().map_or_else(|| values[vertex], |(_, binding)| binding.sample(vertex, values))
    }

    fn blend(&self, a: &[Vec3], b: &[Vec3], mix: f32) -> Vec<Vec3> {
        blend_values(a, b, mix, &self.weights, self.correspondence.as_ref().map(|(_, b)| b))
    }

    fn colors(&self, a: &Mesh, b: &Mesh) -> Vec<Vec3> {
        if self.blend_paint { self.blend(&a.color, &b.color, self.mix) } else { a.color.clone() }
    }

    fn view(&self) -> MorphView {
        match self.compare {
            Some(ComparePane::A) => MorphView::CompareA,
            Some(ComparePane::Mix) => MorphView::CompareMix,
            Some(ComparePane::B) => MorphView::CompareB,
            None if self.preview.is_some() => MorphView::Preview,
            None => MorphView::Sources,
        }
    }

    fn controls(&self) -> Option<SavedControls> {
        Some((
            self.b?,
            self.view(),
            self.brush,
            [self.mix, self.radius, self.strength],
            [self.show_map, self.blend_paint, self.blend_material],
        ))
    }

    pub(crate) fn saved(&self, doc: &Document) -> Option<SavedMorph> {
        let ai = doc.scene.index_of(self.a)?;
        let bi = doc.scene.index_of(self.b?)?;
        let a = &doc.scene.pieces[ai];
        let b = &doc.scene.pieces[bi];
        if ai == bi || !self.accepts(a) || !self.accepts(b) {
            return None;
        }
        let a_order = saved_order(a);
        let b_order = saved_order(b);
        let n = self.weights.len();
        let mut weights = vec![MixWeight::default(); n];
        for (&saved_a, &pin) in a_order.iter().zip(&self.weights) {
            *weights.get_mut(saved_a as usize)? = pin;
        }
        let binding = match &self.correspondence {
            Some((_, MorphBinding::Projected(points))) => {
                let mut saved = vec![points[0]; n];
                for (&saved_a, &point) in a_order.iter().zip(points) {
                    let [a, b, c] = point.vertices;
                    saved[saved_a as usize] = oxy_mesh::morph::SurfacePoint {
                        vertices: [*b_order.get(a as usize)?, *b_order.get(b as usize)?, *b_order.get(c as usize)?],
                        bary: point.bary,
                    };
                }
                MorphBinding::Projected(saved)
            }
            bound => {
                let mut saved = vec![0; n];
                for (v, &saved_a) in a_order.iter().enumerate() {
                    let b = match bound {
                        Some((_, MorphBinding::Exact(indices))) => indices[v] as usize,
                        _ => v,
                    };
                    saved[saved_a as usize] = *b_order.get(b)?;
                }
                MorphBinding::Exact(saved)
            }
        };
        let view = match doc.scene.try_active().map(|p| p.id) {
            Some(active) if active == a.id || active == b.id => match self.view() {
                MorphView::CompareA | MorphView::CompareB if active == a.id => MorphView::CompareA,
                MorphView::CompareA | MorphView::CompareB => MorphView::CompareB,
                view => view,
            },
            _ => MorphView::Sources,
        };
        let c = doc.camera;
        Some(SavedMorph {
            a: ai as u32,
            b: bi as u32,
            mix: self.mix,
            view,
            show_map: self.show_map,
            blend_paint: self.blend_paint,
            blend_material: self.blend_material,
            brush: self.brush,
            radius: self.radius,
            strength: self.strength,
            camera: MorphCamera {
                target: c.target,
                distance: c.distance,
                yaw: c.yaw,
                pitch: c.pitch,
                fov_y: c.fov_y,
                orthographic: c.orthographic,
            },
            weights,
            binding,
        })
    }

    pub(crate) fn set_brush(&mut self, brush: Option<MixBrush>) {
        self.brush = brush;
    }

    fn set_variant(&mut self, b: Option<u64>) {
        if self.b != b {
            self.b = b;
            self.correspondence = None;
            self.pin_surface = None;
            self.preview = None;
            self.compare = None;
            self.weights.fill(MixWeight::default());
            self.stroke = None;
            self.undo.clear();
            self.redo.clear();
        }
    }

    fn update_preview(&mut self, a: &Mesh, b: &Mesh, changed: &[u32]) {
        let key = PreviewKey::new(a, b, self);
        if self.preview.as_ref().is_none_or(|p| p.key != key) {
            return;
        }
        for &vertex in changed {
            let v = vertex as usize;
            let weight = self.weights[v];
            let point = weight.position(a.positions[v], self.sample_b(v, &b.positions), self.mix);
            let color = if self.show_map {
                Some(map_color(weight))
            } else if self.blend_paint {
                Some(weight.position(a.color[v], self.sample_b(v, &b.color), self.mix))
            } else {
                None
            };
            let preview = self.preview.as_mut().expect("checked preview");
            preview.mesh.positions[v] = point;
            if let Some(color) = color {
                preview.mesh.color[v] = color;
            }
        }
        let preview = self.preview.as_mut().expect("checked preview");
        preview.mesh.update_after_move(changed);
    }
}

/// PieceData saves ordinary meshes in their current order and subdivision
/// stacks in level order.
fn saved_order(piece: &Piece) -> Vec<u32> {
    piece
        .multires
        .as_ref()
        .map_or_else(|| (0..piece.mesh.vertex_count() as u32).collect(), |levels| levels.level_indices(&piece.mesh))
}

/// A regular sculptable piece using the displayed mesh and its material.
fn variant(name: String, src: &Piece, mesh: Mesh) -> Piece {
    Piece {
        symmetry_center: src.symmetry_center,
        symmetry: src.symmetry,
        material: src.material.clone(),
        render_material: src.render_material,
        render_textures: src.render_textures.clone(),
        ..Piece::new(name, mesh)
    }
}

impl Editor {
    pub(crate) fn oxymorph_reopen(&mut self, saved: Option<SavedMorph>) -> bool {
        let Some(saved) = saved else { return true };
        let Some((a, b, binding, weights)) = reopen_correspondence(&self.scene, &saved) else {
            log::warn!("the saved OxyMorph session did not match its source pieces");
            return false;
        };
        let compare = match saved.view {
            MorphView::CompareA => Some(ComparePane::A),
            MorphView::CompareMix => Some(ComparePane::Mix),
            MorphView::CompareB => Some(ComparePane::B),
            _ => None,
        };
        let pair = [a.id, b.id];
        self.oxymorph = Some(OxyMorph {
            session: Arc::new(()),
            a: a.id,
            b: Some(b.id),
            topology: a.mesh.topology_version(),
            correspondence: Some((b.mesh.topology_version(), binding)),
            pin_surface: weights.iter().any(|pin| *pin != MixWeight::default()).then(|| PinSurface::new(&a.mesh)),
            mix: saved.mix,
            preview: None,
            compare,
            weights,
            brush: saved.brush,
            radius: saved.radius,
            strength: saved.strength,
            show_map: saved.show_map,
            blend_paint: saved.blend_paint,
            blend_material: saved.blend_material,
            stroke: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
        });
        let c = saved.camera;
        self.camera = oxy_render::Camera {
            target: c.target,
            distance: c.distance,
            yaw: c.yaw,
            pitch: c.pitch,
            roll: 0.0,
            fov_y: c.fov_y,
            orthographic: c.orthographic,
        };
        if saved.view != MorphView::Sources {
            let active = compare
                .and_then(|pane| pane.source(pair))
                .or_else(|| (!self.scene.try_active().is_some_and(|p| pair.contains(&p.id))).then_some(pair[0]));
            if let Some(index) = active.and_then(|id| self.scene.index_of(id)) {
                self.scene.set_active(index);
            }
            self.oxymorph_refresh();
            self.apply_pane_canvas();
        }
        true
    }

    pub(crate) fn oxymorph_open(&mut self) {
        if self.oxymorph.is_some() {
            return;
        }
        let Some(piece) = self.scene.try_active() else {
            self.status = "Select a mesh piece to start OxyMorph".into();
            return;
        };
        if piece.spheres.is_some() || piece.link.is_some() || piece.mesh.triangle_count() == 0 {
            self.status = "OxyMorph needs a sculptable mesh piece".into();
            return;
        }
        if piece.mesh.triangle_count() > MORPH_MAX_TRIANGLES {
            self.status = format!("OxyMorph supports up to {MORPH_MAX_TRIANGLES} triangles at the displayed level");
            return;
        }
        self.oxymorph = Some(OxyMorph {
            session: Arc::new(()),
            a: piece.id,
            b: None,
            topology: piece.mesh.topology_version(),
            correspondence: None,
            pin_surface: None,
            mix: 0.5,
            preview: None,
            compare: None,
            weights: vec![MixWeight::default(); piece.mesh.vertex_count()],
            brush: None,
            radius: 48.0,
            strength: 1.0,
            show_map: false,
            blend_paint: false,
            blend_material: false,
            stroke: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
        });
    }

    fn oxymorph_busy(&self) -> bool {
        self.job.is_some()
            || self.tube.is_some()
            || self.tube_armed
            || self.select_curve.is_some()
            || self.spheres.is_some()
            || self.curve.is_some()
            || self.poly_edit.is_some()
            || self.retopo.is_some()
            || self.gizmo.is_some()
            || self.primitive_edit.is_some()
            || self.insert_preview.is_some()
            || self.extract_preview.is_some()
            || self.part_placement.is_some()
            || self.deform_drag.is_some()
            || self.color_filter_drag.is_some()
            || self.surface_noise_session.is_some()
    }

    pub(crate) fn oxymorph_fork(&mut self) {
        self.pointer_up();
        if self.oxymorph_busy() {
            self.status = "Finish the current tool or background job before forking an OxyMorph variant".into();
            return;
        }
        let Some(state) = &self.oxymorph else { return };
        let Some(a) = self.scene.get(state.a).filter(|p| state.accepts(p)) else {
            self.status = "OxyMorph A changed topology or level. Reopen OxyMorph to use its current mesh.".into();
            return;
        };
        let name = self.scene.unique_name(&format!("{} B", a.name));
        // Clone the indexed mesh. Rebuilding it from MeshData may change
        // vertex order when its bounds have changed during sculpting.
        let b = variant(name, a, a.mesh.clone());
        let id = b.id;
        let comparison = state.compare.is_some();
        self.add_piece(b, "Fork OxyMorph variant");
        self.oxymorph.as_mut().expect("fork session").set_variant(Some(id));
        if comparison {
            self.apply_pane_canvas();
        }
        self.status = "OxyMorph B selected. Sculpt B, then preview the mix.".into();
    }

    fn oxymorph_bind(&mut self) {
        self.pointer_up();
        if self.oxymorph_busy() {
            return;
        }
        let Some(state) = &self.oxymorph else { return };
        let Some(b) = state.b else { return };
        let sources = [state.a, b];
        self.restore_light_pieces(Some(&sources));
        let state = self.oxymorph.as_ref().expect("open OxyMorph session");
        let session = Arc::clone(&state.session);
        let [Some(a), Some(b)] = sources.map(|id| self.scene.get(id).filter(|p| valid_source(p))) else { return };
        let versions = [versions(a), versions(b)];
        let surface_a = PinSurface::new(&a.mesh);
        let surface_b = PinSurface::new(&b.mesh);
        let reach = a.mesh.bounds().extent().max_element().min(b.mesh.bounds().extent().max_element()) * 0.25;
        let changed_a = state.topology != versions[0][0];
        let older = if changed_a && state.weights.iter().any(|&pin| pin != MixWeight::default()) {
            let Some(old) = state.pin_surface.clone() else {
                self.status = "Undo the change to recover the surface that holds the OxyMorph pins".into();
                return;
            };
            Some((old, state.weights.clone()))
        } else {
            None
        };
        self.start_job("Project OxyMorph correspondence".into(), sources.to_vec(), move || {
            use oxy_topo::transfer::surface_correspondence;
            let points =
                surface_correspondence(&surface_a.positions, &surface_b.positions, &surface_b.triangles, reach)
                    .ok_or_else(|| {
                        "OxyMorph could not match every point of A. Align the two pieces and retry.".to_owned()
                    })?;
            let pins = match older {
                Some((old, values)) => {
                    let matches = surface_correspondence(&surface_a.positions, &old.positions, &old.triangles, reach)
                        .ok_or_else(|| {
                        "OxyMorph could not transfer the painted pins. Undo the surface change to recover them."
                            .to_owned()
                    })?;
                    Some(matches.par_iter().map(|point| point.pins(&values)).collect())
                }
                None if changed_a => Some(vec![MixWeight::default(); surface_a.positions.len()]),
                None => None,
            };
            Ok(JobResult::MorphBind(BindResult {
                session,
                sources,
                versions,
                binding: MorphBinding::Projected(points),
                pins,
                pin_surface: Some(surface_a),
            }))
        });
    }

    pub(crate) fn install_morph_binding(&mut self, doc_index: usize, result: BindResult) -> String {
        let doc = &mut self.documents[doc_index];
        let state = doc.oxymorph.as_mut().filter(|state| {
            Arc::ptr_eq(&state.session, &result.session) && [Some(state.a), state.b] == result.sources.map(Some)
        });
        let Some(state) = state else { return "OxyMorph projection cancelled because the session changed".into() };
        let current = result.sources.map(|id| doc.scene.get(id).map(versions));
        if current != result.versions.map(Some) {
            return "OxyMorph projection cancelled because a source changed".into();
        }
        state.topology = result.versions[0][0];
        state.correspondence = Some((result.versions[1][0], result.binding));
        if let Some(pins) = result.pins {
            state.weights = pins;
            state.undo.clear();
            state.redo.clear();
        }
        state.pin_surface = result.pin_surface;
        state.preview = None;
        doc.project_metadata_unsaved = true;
        doc.project_metadata_autosave_pending = true;
        "OxyMorph sources matched. Preview the mix to check the projection.".into()
    }

    fn oxymorph_inputs(&self) -> Option<(&Piece, &Piece)> {
        let state = self.oxymorph.as_ref()?;
        let a = self.scene.get(state.a)?;
        let b = self.scene.get(state.b?)?;
        (a.id != b.id && state.accepts(a) && state.accepts(b)).then_some((a, b))
    }

    fn oxymorph_ready_pair(&self) -> Option<(&Piece, &Piece)> {
        let (a, b) = self.oxymorph_inputs()?;
        let active = self.scene.try_active()?.id;
        (!self.oxymorph_busy() && (active == a.id || active == b.id)).then_some((a, b))
    }

    /// Comparison layout and focus do not depend on a preview being up to
    /// date. A brush can dirty an endpoint between frames.
    pub(crate) fn oxymorph_comparison(&self) -> Option<(ComparePane, [u64; 2])> {
        let pane = self.oxymorph.as_ref()?.compare?;
        let (a, b) = self.oxymorph_ready_pair()?;
        let pane = if pane == ComparePane::Mix {
            pane
        } else if self.scene.active().id == a.id {
            ComparePane::A
        } else {
            ComparePane::B
        };
        Some((pane, [a.id, b.id]))
    }

    pub(crate) fn oxymorph_compare_bounds(&self) -> Option<Aabb> {
        self.oxymorph_comparison()?;
        let (a, b) = self.oxymorph_inputs()?;
        Some(a.mesh.bounds().union(&b.mesh.bounds()))
    }

    pub(crate) fn oxymorph_focus(&mut self, pane: ComparePane) {
        let Some((previous, pair)) = self.oxymorph_comparison() else { return };
        if let Some(index) = pane.source(pair).and_then(|id| self.scene.index_of(id)) {
            self.scene.set_active(index);
        }
        self.oxymorph.as_mut().expect("comparison session").compare = Some(pane);
        if previous != pane {
            self.mark_morph_changed();
        }
        self.apply_pane_canvas();
    }

    pub(crate) fn oxymorph_set_compare(&mut self, enabled: bool) {
        if enabled && self.oxymorph_ready_pair().is_none() {
            return;
        }
        if self.oxymorph.as_ref().is_none_or(|s| s.compare.is_some() == enabled) {
            return;
        }
        self.pointer_up();
        self.oxymorph.as_mut().expect("comparison session").compare = enabled.then_some(ComparePane::Mix);
        self.mark_morph_changed();
        self.apply_pane_canvas();
        if enabled {
            self.oxymorph_refresh();
            self.frame_active();
        }
    }

    pub(crate) fn oxymorph_mix_focused(&self) -> bool {
        self.oxymorph_comparison()
            .map_or_else(|| self.oxymorph_preview_pair().is_some(), |(pane, _)| pane == ComparePane::Mix)
    }

    pub(crate) fn oxymorph_compare_hit(&self, origin: Vec3, ray: Vec3) -> Option<RayHit> {
        let (pane, pair) = self.oxymorph_comparison()?;
        let mesh = match pane.source(pair) {
            Some(id) => &self.scene.get(id)?.mesh,
            None => &self.oxymorph.as_ref()?.preview.as_ref()?.mesh,
        };
        mesh.raycast(origin, ray)
    }

    /// Only substitute the viewport surface while the cached preview
    /// still describes the current endpoints.
    pub(crate) fn oxymorph_preview_pair(&self) -> Option<[u64; 2]> {
        let state = self.oxymorph.as_ref()?;
        let preview = state.preview.as_ref()?;
        let (a, b) = self.oxymorph_ready_pair()?;
        (preview.key == PreviewKey::new(&a.mesh, &b.mesh, state)).then_some([a.id, b.id])
    }

    pub(crate) fn oxymorph_show_map(&self) -> bool {
        self.oxymorph.as_ref().is_some_and(|s| s.show_map)
    }

    pub(crate) fn oxymorph_material(&self) -> Option<String> {
        use oxy_render::GlassMaterial;
        let state = self.oxymorph.as_ref()?;
        let (a, b) = self.oxymorph_ready_pair()?;
        let mix = state.mix;
        if !state.blend_material || mix <= 0.0 || a.material == b.material {
            return a.material.clone();
        }
        if mix >= 1.0 {
            return b.material.clone();
        }
        let glass = |piece: &Piece| piece.material.as_deref().and_then(GlassMaterial::from_key);
        match (glass(a), glass(b)) {
            (Some(a), Some(b)) => {
                let blend = |a: f32, b: f32| a + (b - a) * mix;
                let pick = if mix < 0.5 { a } else { b };
                Some(
                    GlassMaterial {
                        tint: std::array::from_fn(|i| blend(f32::from(a.tint[i]), f32::from(b.tint[i])).round() as u8),
                        roughness: blend(a.roughness, b.roughness),
                        ior: blend(a.ior, b.ior),
                        absorption: blend(a.absorption, b.absorption),
                        ..pick
                    }
                    .key(),
                )
            }
            (None, None) => {
                let fallback = self
                    .custom_matcap
                    .and_then(|i| self.custom_matcaps.get(i))
                    .map_or_else(|| Self::material_key_preset(self.matcap), |m| Self::material_key_custom(&m.name));
                let material = |piece: &Piece| {
                    piece
                        .material
                        .clone()
                        .filter(|k| k.starts_with(MATCAP_MIX) || self.resolve_material(k).is_some())
                        .unwrap_or_else(|| fallback.clone())
                };
                let key = serde_json::to_string(&((mix * 255.0).round() as u8, material(a), material(b))).ok()?;
                (key.len() <= 4096).then(|| format!("{MATCAP_MIX}{key}"))
            }
            _ => {
                if mix < 0.5 {
                    a.material.clone()
                } else {
                    b.material.clone()
                }
            }
        }
    }

    pub(crate) fn oxymorph_preview_mesh_mut(&mut self) -> Option<&mut Mesh> {
        self.oxymorph.as_mut()?.preview.as_mut().map(|p| &mut p.mesh)
    }

    pub(crate) fn oxymorph_refresh_comparison(&mut self) {
        if self.oxymorph_comparison().is_some() {
            self.oxymorph_refresh();
        }
    }

    pub(crate) fn oxymorph_refresh(&mut self) {
        let doc = &mut self.documents[self.active_document];
        let Some(state) = doc.oxymorph.as_mut() else { return };
        let mix = state.mix;
        let Some((a, b)) = doc.scene.get(state.a).zip(state.b.and_then(|b| doc.scene.get(b))) else {
            state.preview = None;
            return;
        };
        if !state.accepts(a) || !state.accepts(b) {
            state.preview = None;
            return;
        }
        let key = PreviewKey::new(&a.mesh, &b.mesh, state);
        if state.preview.as_ref().is_some_and(|p| p.key == key) {
            return;
        }
        let positions = state.blend(&a.mesh.positions, &b.mesh.positions, mix);
        let old = state.preview.as_ref().filter(|p| p.key.a[1] == key.a[1]);
        let colors = if key.show_map {
            old.is_none_or(|p| !p.key.show_map).then(|| state.weights.par_iter().copied().map(map_color).collect())
        } else {
            key.blend_paint.then(|| state.colors(&a.mesh, &b.mesh))
        };
        if old.is_some() {
            state.preview.as_mut().expect("checked preview").refresh(key, &a.mesh, positions, colors);
        } else {
            let mut mesh = a.mesh.clone();
            if let Some(colors) = colors {
                mesh.color = colors;
            }
            mesh.replace_positions(positions);
            state.preview = Some(MixPreview { key, mesh });
        }
    }

    pub(crate) fn oxymorph_brush(&self) -> Option<(MixBrush, f32, egui::Color32)> {
        let state = self.oxymorph.as_ref()?;
        let brush = state.brush?;
        let [r, g, b] = match brush {
            MixBrush::KeepA => KEEP_A,
            MixBrush::KeepB => KEEP_B,
            MixBrush::Erase => NEUTRAL,
        };
        Some((brush, state.radius, egui::Color32::from_rgb(r, g, b)))
    }

    fn oxymorph_pick(&self, pos: Vec2, pair: [u64; 2]) -> Option<RayHit> {
        let local = self.canvas_local(pos);
        let size = self.canvas_size();
        if local.cmplt(Vec2::ZERO).any() || local.cmpge(size).any() {
            return None;
        }
        let (origin, ray) = self.camera.ray(local, size);
        let hit = self.oxymorph.as_ref()?.preview.as_ref()?.mesh.raycast(origin, ray)?;
        if self.oxymorph_comparison().is_some() {
            return Some(hit);
        }
        let occluded = self.scene.pieces.iter().any(|piece| {
            piece.visible
                && !pair.contains(&piece.id)
                && piece.mesh.raycast(origin, ray).is_some_and(|other| other.t < hit.t)
        });
        (!occluded).then_some(hit)
    }

    pub(crate) fn oxymorph_paint_start(&mut self, pos: Vec2) -> bool {
        let Some((brush, _, _)) = self.oxymorph_brush() else { return false };
        self.oxymorph_refresh_comparison();
        let Some(pair) = self.oxymorph_preview_pair() else { return false };
        let Some(hit) = self.oxymorph_pick(pos, pair) else { return false };
        self.oxymorph.as_mut().expect("visible OxyMorph preview").stroke =
            Some(PaintStroke { brush, last: Some(pos), sampled: HashMap::new() });
        self.oxymorph_dab(hit, pair);
        true
    }

    pub(crate) fn oxymorph_paint_move(&mut self, pos: Vec2) {
        let Some(pair) = self.oxymorph_preview_pair() else { return };
        let within_canvas = self.pointer_in_canvas();
        let spacing = (self.pixels_per_point * self.oxymorph.as_ref().unwrap().radius * 0.25).max(1.0);
        let Some(stroke) = self.oxymorph.as_mut().and_then(|s| s.stroke.as_mut()) else { return };
        if !within_canvas {
            stroke.last = None;
            return;
        }
        let last = stroke.last.unwrap_or(pos);
        let distance = pos.distance(last);
        let steps = if stroke.last.is_none() { 1 } else { (distance / spacing) as usize };
        if steps == 0 {
            return;
        }
        // Sample no more than 24 dabs per event, including fast drags.
        let count = steps.min(24);
        let end =
            if stroke.last.is_none() { pos } else { last.lerp(pos, (steps as f32 * spacing / distance).min(1.0)) };
        stroke.last = Some(end);
        for i in 1..=count {
            if let Some(hit) = self.oxymorph_pick(last.lerp(end, i as f32 / count as f32), pair) {
                self.oxymorph_dab(hit, pair);
            }
        }
    }

    fn oxymorph_dab(&mut self, hit: RayHit, [a, b]: [u64; 2]) {
        let radius = self.world_radius(hit.point, self.oxymorph.as_ref().unwrap().radius);
        let doc = &mut self.documents[self.active_document];
        let state = doc.oxymorph.as_mut().expect("visible OxyMorph preview");
        let Some(stroke) = state.stroke.as_mut() else { return };
        let preview = state.preview.as_ref().expect("visible OxyMorph preview");
        let mut changed = Vec::new();
        surface_dab(&preview.mesh, hit, radius, |v, falloff| {
            let amount = state.strength * falloff;
            let weight = &mut state.weights[v as usize];
            let (before, strongest) = stroke.sampled.entry(v).or_insert((*weight, 0.0));
            if amount > *strongest {
                *strongest = amount;
                let next = before.paint(stroke.brush, amount);
                if next != *weight {
                    *weight = next;
                    changed.push(v);
                }
            }
        });
        state.update_preview(&doc.scene.get(a).unwrap().mesh, &doc.scene.get(b).unwrap().mesh, &changed);
    }

    pub(crate) fn oxymorph_paint_end(&mut self, cancel: bool) {
        let Some(state) = self.oxymorph.as_mut() else { return };
        let Some(stroke) = state.stroke.take() else { return };
        let mut changed: PaintChange = stroke
            .sampled
            .into_iter()
            .filter_map(|(v, (before, _))| (before != state.weights[v as usize]).then_some((v, before)))
            .collect();
        if changed.is_empty() {
            return;
        }
        if cancel {
            self.oxymorph_swap_paint(&mut changed);
        } else {
            if state.undo.len() == MAX_PAINT_STROKES {
                state.undo.pop_front();
            }
            state.undo.push_back(changed);
            state.redo.clear();
            let doc = &mut self.documents[self.active_document];
            let state = doc.oxymorph.as_mut().unwrap();
            if let Some(a) = doc.scene.get(state.a).filter(|p| state.accepts(p))
                && state.pin_surface.as_ref().is_none_or(|pin| pin.edit != a.mesh.edit_version())
            {
                state.pin_surface = Some(PinSurface::new(&a.mesh));
            }
            self.mark_morph_changed();
        }
        if let Some(mesh) = self.oxymorph_preview_mesh_mut() {
            mesh.tighten_bounds();
        }
    }

    fn oxymorph_swap_paint(&mut self, entries: &mut PaintChange) {
        let doc = &mut self.documents[self.active_document];
        let state = doc.oxymorph.as_mut().expect("OxyMorph paint session");
        let vertices: Vec<_> = entries.iter().map(|&(v, _)| v).collect();
        for (v, weight) in entries {
            std::mem::swap(&mut state.weights[*v as usize], weight);
        }
        if let Some((a, b)) = doc.scene.get(state.a).zip(state.b.and_then(|id| doc.scene.get(id))) {
            state.update_preview(&a.mesh, &b.mesh, &vertices);
        }
    }

    pub(crate) fn oxymorph_history_step(&mut self, redo: bool) {
        self.oxymorph_refresh_comparison();
        if self.oxymorph_preview_pair().is_none() {
            return;
        }
        self.pointer_up();
        let state = self.oxymorph.as_mut().expect("OxyMorph paint session");
        if let Some(mut entries) = if redo { state.redo.pop() } else { state.undo.pop_back() } {
            self.oxymorph_swap_paint(&mut entries);
            if let Some(mesh) = self.oxymorph_preview_mesh_mut() {
                mesh.tighten_bounds();
            }
            let state = self.oxymorph.as_mut().expect("OxyMorph paint session");
            if redo {
                state.undo.push_back(entries)
            } else {
                state.redo.push(entries)
            }
            self.status = if redo { "Redid OxyMorph paint stroke" } else { "Undid OxyMorph paint stroke" }.into();
            self.mark_morph_changed();
        }
    }

    pub(crate) fn oxymorph_can_history(&self, redo: bool) -> Option<bool> {
        if !self.oxymorph_mix_focused() {
            return None;
        }
        let state = self.oxymorph.as_ref()?;
        Some(if redo { !state.redo.is_empty() } else { !state.undo.is_empty() })
    }

    fn oxymorph_create(&mut self) {
        if self.oxymorph_busy() || self.oxymorph.as_ref().is_none_or(|s| s.preview.is_none()) {
            return;
        }
        self.pointer_up();
        self.oxymorph_refresh();
        let Some([a, b]) = self.oxymorph_preview_pair() else {
            self.status = "The OxyMorph inputs changed. Preview the mix again before creating a piece.".into();
            return;
        };
        let material = self.oxymorph_material();
        let comparison = self.oxymorph_comparison().is_some();
        let doc = &mut self.documents[self.active_document];
        let src = doc.scene.get(a).expect("validated OxyMorph source");
        let name = doc.scene.unique_name(&format!("{} mix", src.name));
        let symmetry_center = src.symmetry_center;
        let mut state = doc.oxymorph.take().expect("validated OxyMorph state");
        let mut preview = state.preview.take().expect("validated OxyMorph preview");
        if preview.key.show_map {
            preview.mesh.color = state.colors(&src.mesh, &doc.scene.get(b).expect("validated source").mesh);
            preview.mesh.mark_all_dirty();
        }
        self.add_piece(
            Piece { symmetry_center, material, ..Piece::new(name.clone(), preview.mesh) },
            "Create OxyMorph mix",
        );
        if comparison {
            self.apply_pane_canvas();
        }
        self.status = format!("Created {name}");
    }

    pub(crate) fn oxymorph_export(&mut self, path: std::path::PathBuf) {
        self.pointer_up();
        let Some((a, b)) = self.oxymorph_ready_pair() else {
            self.status = "Open a valid OxyMorph mix before exporting it".into();
            return;
        };
        let state = self.oxymorph.as_ref().expect("valid OxyMorph session");
        let weights = state.weights.clone();
        let binding = state.correspondence.as_ref().map(|(_, binding)| binding.clone());
        let (mix, paint) = (state.mix, state.blend_paint);
        let name = format!("{} mix", a.name);
        let mut mesh = a.mesh.clone();
        let positions_b = b.mesh.positions.clone();
        let colors_b = paint.then(|| b.mesh.color.clone());
        let compression = self.gltf_compression;
        self.start_job("Export animated OxyMorph mix".into(), Vec::new(), move || {
            let blend = |a, b, mix| blend_values(a, b, mix, &weights, binding.as_ref());
            let base = blend(&mesh.positions, &positions_b, 0.0);
            let end = blend(&mesh.positions, &positions_b, 1.0);
            let shape = oxy_io::ExportShape {
                name: "OxyMorph Mix".into(),
                vertices: (0..base.len() as u32).collect(),
                deltas: base.iter().zip(&end).map(|(a, b)| *b - *a).collect(),
                weight: mix,
            };
            if let Some(colors) = colors_b {
                mesh.color = blend(&mesh.color, &colors, mix);
            }
            mesh.replace_positions(end);
            let end_normals = mesh.normals.clone();
            mesh.replace_positions(base);
            let piece = oxy_io::ExportPiece { shapes: vec![shape], ..oxy_io::ExportPiece::new(&name, &mesh) };
            oxy_io::export_animated_mix(&piece, &end_normals, &path, compression).map_err(|e| e.to_string())?;
            Ok(JobResult::MorphExported(path))
        });
    }
}

/// Saved vertex order can differ from the two runtime meshes after loading.
fn reopen_correspondence<'a>(
    scene: &'a oxy_doc::Scene,
    saved: &SavedMorph,
) -> Option<(&'a Piece, &'a Piece, MorphBinding, Vec<MixWeight>)> {
    let a = scene.pieces.get(saved.a as usize)?;
    let b = scene.pieces.get(saved.b as usize)?;
    if a.id == b.id || !valid_source(a) || !valid_source(b) || saved.weights.len() != a.mesh.vertex_count() {
        return None;
    }
    let mut runtime_b = vec![u32::MAX; b.mesh.vertex_count()];
    for (v, &saved_v) in b.mesh.source_vertices().iter().enumerate() {
        *runtime_b.get_mut(saved_v as usize)? = v as u32;
    }
    let order_a = a.mesh.source_vertices();
    let binding = match &saved.binding {
        MorphBinding::Exact(indices) => {
            let indices = order_a
                .iter()
                .map(|&v| runtime_b.get(*indices.get(v as usize)? as usize).copied())
                .collect::<Option<Vec<_>>>()?;
            if !matches_topology(&a.mesh, &b.mesh, &indices) {
                return None;
            }
            MorphBinding::Exact(indices)
        }
        MorphBinding::Projected(samples) => {
            let faces: HashSet<_> = b.mesh.triangles.iter().copied().map(oriented_face).collect();
            let points = order_a
                .iter()
                .map(|&v| {
                    let mut point = *samples.get(v as usize)?;
                    for i in &mut point.vertices {
                        *i = *runtime_b.get(*i as usize)?;
                    }
                    (point.is_valid(runtime_b.len()) && faces.contains(&oriented_face(point.vertices))).then_some(point)
                })
                .collect::<Option<Vec<_>>>()?;
            MorphBinding::Projected(points)
        }
    };
    let weights = order_a.iter().map(|&v| saved.weights.get(v as usize).copied()).collect::<Option<Vec<_>>>()?;
    Some((a, b, binding, weights))
}

enum Action {
    Fork,
    Bind,
    Select(u64),
    Create,
    Export,
    PaintHistory { redo: bool },
}

pub(crate) fn window(ctx: &egui::Context, ed: &mut Editor, ui_action: &mut Option<crate::ui::UiAction>) {
    let Some(state) = &ed.oxymorph else { return };
    let previous = state.controls();
    let a = state.a;
    let mut b = state.b;
    let mut mix = state.mix;
    let mut brush = state.brush;
    let mut radius = state.radius;
    let mut strength = state.strength;
    let mut show_map = state.show_map;
    let mut blend_paint = state.blend_paint;
    let mut blend_material = state.blend_material;
    let mut show_mix = state.preview.is_some();
    let mut compare = state.compare.is_some();
    let mut open = true;
    let mut action = None;
    let ready_a = ed.scene.get(a).is_some_and(|p| state.accepts(p));
    let ready_b = b.is_some_and(|id| ed.scene.get(id).is_some_and(|p| state.accepts(p)));
    let active_in_pair = ed.scene.try_active().is_some_and(|p| p.id == a || Some(p.id) == b);
    let idle = !ed.oxymorph_busy();
    let ready = ready_a && ready_b && active_in_pair && idle;
    show_mix &= ready;
    compare &= ready;

    let comparing = compare;
    let panel_id = if comparing { "oxymorph_comparison_panel" } else { "oxymorph_panel" };
    let offset = if comparing { 345.0 } else { 610.0 };
    egui::Window::new("OxyMorph (Beta)")
        .id(egui::Id::unique(panel_id))
        .open(&mut open)
        .default_pos([ctx.content_rect().right() - offset, 120.0])
        .default_width(285.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("A");
                if let Some(piece) = ed.scene.get(a) {
                    if ui.add_enabled(idle, egui::Button::new(&piece.name)).clicked() {
                        action = Some(Action::Select(a));
                    }
                } else {
                    ui.weak("Missing piece");
                }
            });
            ui.horizontal(|ui| {
                ui.label("B");
                egui::ComboBox::from_id_salt("oxymorph_b")
                    .selected_text(b.and_then(|id| ed.scene.get(id)).map_or("Choose a variant", |p| &p.name))
                    .show_ui(ui, |ui| {
                        for piece in &ed.scene.pieces {
                            if piece.id != a && valid_source(piece) {
                                ui.selectable_value(&mut b, Some(piece.id), &piece.name);
                            }
                        }
                    });
                if ui.add_enabled(idle && ready_a, egui::Button::new("Fork B")).clicked() {
                    action = Some(Action::Fork);
                }
                if let Some(id) = b
                    && ui.add_enabled(idle && ready_b, egui::Button::new("Select B")).clicked()
                {
                    action = Some(Action::Select(id));
                }
            });
            if !idle {
                ui.weak("Finish the current tool or background job to preview the mix.");
            } else if !ready_a || b.is_some() && !ready_b {
                ui.label("The current meshes need a new match. Undo an edit to recover an earlier match.");
            } else if b.is_none() {
                ui.weak("Fork B to make a matched piece you can sculpt independently.");
            } else if !show_mix {
                ui.weak("Use Solo in Pieces when the variants overlap.");
            }
            if idle
                && b.is_some()
                && (state.b != b || !ready_a || !ready_b)
                && ed.scene.get(a).is_some_and(valid_source)
                && b.and_then(|id| ed.scene.get(id)).is_some_and(valid_source)
                && ui
                    .button("Project B onto A")
                    .on_hover_text("Match the current surfaces while keeping both source meshes.")
                    .clicked()
            {
                action = Some(Action::Bind);
            }
            ui.separator();
            ui.add_enabled(ready, egui::Checkbox::new(&mut compare, "Compare A / Mix / B"))
                .on_hover_text("Sculpt A and B in the outer panes. Paint the mix in the center.");
            show_mix |= compare;
            ui.add_enabled(ready && !compare, egui::Checkbox::new(&mut show_mix, "Preview mix"));
            if show_mix {
                ui.add(egui::Slider::new(&mut mix, 0.0..=1.0).text("Mix (A to B)"));
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut blend_paint, "Blend vertex paint")
                        .on_hover_text("Paint follows the same pins as the shape.");
                    ui.checkbox(&mut blend_material, "Blend materials")
                        .on_hover_text("The whole result follows the mix slider.");
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut brush, None, "Orbit");
                    for (mode, label, [r, g, b]) in [
                        (MixBrush::KeepA, "Keep A", KEEP_A),
                        (MixBrush::KeepB, "Keep B", KEEP_B),
                        (MixBrush::Erase, "Erase", NEUTRAL),
                    ] {
                        let label = egui::RichText::new(label).color(egui::Color32::from_rgb(r, g, b));
                        if ui.selectable_value(&mut brush, Some(mode), label).clicked() && state.brush.is_none() {
                            show_map = true;
                        }
                    }
                });
                if brush.is_some() {
                    ui.add(egui::Slider::new(&mut radius, 6.0..=240.0).text("Radius").suffix(" pt").max_decimals(0));
                    ui.add(egui::Slider::new(&mut strength, 0.0..=1.0).text("Strength"));
                }
                ui.horizontal(|ui| {
                    ui.checkbox(&mut show_map, "Show paint map")
                        .on_hover_text("Blue pins A, orange pins B, and gray follows the global mix.");
                    if ui.add_enabled(!state.undo.is_empty(), egui::Button::new("Undo paint")).clicked() {
                        action = Some(Action::PaintHistory { redo: false });
                    }
                    if ui.add_enabled(!state.redo.is_empty(), egui::Button::new("Redo paint")).clicked() {
                        action = Some(Action::PaintHistory { redo: true });
                    }
                });
            }
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(show_mix, egui::Button::new("Create piece from mix")).clicked() {
                    action = Some(Action::Create);
                }
                if ui.add_enabled(show_mix, egui::Button::new("Export animated mix…")).clicked() {
                    action = Some(Action::Export);
                }
            });
        });

    if !open {
        ed.pointer_up();
        ed.oxymorph = None;
        if previous.is_some() {
            ed.mark_morph_changed();
        }
        ed.apply_pane_canvas();
        return;
    }
    let state = ed.oxymorph.as_mut().expect("open OxyMorph window");
    if state.b != b {
        show_mix = false;
        compare = false;
        state.set_variant(b);
    }
    if !show_mix {
        state.preview = None;
    }
    state.mix = mix;
    state.set_brush(brush);
    state.radius = radius;
    state.strength = strength;
    state.show_map = show_map;
    let reveal_paint = blend_paint && !state.blend_paint;
    state.blend_paint = blend_paint;
    state.blend_material = blend_material;
    if reveal_paint {
        ed.reveal_vertex_color();
    }
    if show_mix {
        ed.oxymorph_refresh();
    }
    ed.oxymorph_set_compare(compare);
    ed.apply_pane_canvas();
    match action {
        Some(Action::Fork) => ed.oxymorph_fork(),
        Some(Action::Bind) => ed.oxymorph_bind(),
        Some(Action::Select(id)) => {
            if compare {
                ed.oxymorph_focus(if id == a { ComparePane::A } else { ComparePane::B });
            } else if let Some(index) = ed.scene.index_of(id) {
                ed.scene.set_active(index);
                ed.oxymorph.as_mut().expect("open OxyMorph window").preview = None;
            }
        }
        Some(Action::Create) => ed.oxymorph_create(),
        Some(Action::Export) => *ui_action = Some(crate::ui::UiAction::ExportMorph),
        Some(Action::PaintHistory { redo }) => {
            ed.oxymorph_history_step(redo);
        }
        None => {}
    }
    if previous != ed.oxymorph.as_ref().and_then(OxyMorph::controls) {
        ed.mark_morph_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{Drag, PointerButton};
    use glam::{Vec2, Vec3};
    use oxy_doc::Scene;

    #[test]
    fn comparison_panes_cover_the_canvas_with_two_gaps() {
        let canvas = [40.0, 60.0, 803.0, 520.0];
        let [a, mix, b] = ComparePane::ALL.map(|pane| pane.rect(canvas));
        assert_eq!(a[0], canvas[0]);
        assert_eq!(mix[0], a[0] + a[2] + crate::split_view::DIVIDER_PX);
        assert_eq!(b[0], mix[0] + mix[2] + crate::split_view::DIVIDER_PX);
        assert_eq!(b[0] + b[2], canvas[0] + canvas[2]);
        for pane in ComparePane::ALL {
            let [x, y, w, h] = pane.rect(canvas);
            assert_eq!(ComparePane::at(canvas, Vec2::new(x + w / 2.0, y + h / 2.0)), Some(pane));
        }
        assert_eq!(ComparePane::at(canvas, Vec2::new(mix[0] - 1.0, 100.0)), None);
    }

    fn fork() -> (Editor, u64, u64) {
        let mut ed = Editor::default();
        ed.scene = Scene::new(Piece::new("Source", oxy_mesh::primitives::cube(2, 1.0)));
        let a = ed.scene.active().id;
        ed.oxymorph_open();
        ed.oxymorph_fork();
        let b = ed.scene.active().id;
        assert_ne!(a, b);
        (ed, a, b)
    }

    fn wait_for_job(ed: &mut Editor) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ed.poll_job() {
            assert!(std::time::Instant::now() < deadline, "{}", ed.status);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn projected_pairs_survive_reopen_and_transfer_pins_to_a_new_level() {
        use oxy_doc::format;
        let mut ed = Editor::default();
        let a_mesh = oxy_mesh::primitives::cube(2, 1.0);
        ed.scene = Scene::new(Piece::new("A", a_mesh));
        ed.oxymorph_open();
        let mut mesh_b = oxy_mesh::primitives::cube(4, 1.0);
        mesh_b.replace_positions(mesh_b.positions.iter().map(|p| *p + Vec3::Y * 0.02).collect());
        let b = Piece::new("B", mesh_b);
        let b_id = b.id;
        ed.add_piece(b, "Add B");
        ed.oxymorph.as_mut().unwrap().set_variant(Some(b_id));
        assert!(ed.oxymorph_ready_pair().is_none());
        ed.oxymorph_bind();
        wait_for_job(&mut ed);
        assert!(ed.oxymorph_ready_pair().is_some(), "{}", ed.status);

        let state = ed.oxymorph.as_mut().unwrap();
        state.weights.fill(MixWeight::from_pins([0.25, 0.5]).unwrap());
        state.blend_paint = true;
        state.blend_material = true;
        ed.oxymorph_set_compare(true);
        let saved = format::decode(&format::encode(&ed.scene_data())).unwrap();
        let saved_morph = saved.oxymorph.clone();
        assert!(matches!(saved_morph.as_ref().unwrap().binding, MorphBinding::Projected(_)));
        let mut ed = Editor::default();
        ed.scene = Scene::from_data(saved).unwrap();
        assert!(ed.oxymorph_reopen(saved_morph));
        assert!(ed.oxymorph_comparison().is_some());
        let state = ed.oxymorph.as_ref().unwrap();
        assert!(state.blend_paint && state.blend_material);
        let a = state.a;
        let b = state.b.unwrap();
        ed.oxymorph_set_compare(false);
        let original_b = ed.scene.get(b).unwrap().mesh.positions.clone();
        let previous_count = ed.scene.get(a).unwrap().mesh.vertex_count();
        let a_index = ed.scene.index_of(a).unwrap();
        ed.scene.set_active(a_index);
        ed.subdivision_smooth = false;
        ed.add_level();
        if ed.job.is_some() {
            wait_for_job(&mut ed);
        }
        let count = ed.scene.get(a).unwrap().mesh.vertex_count();
        assert!(count > previous_count);
        assert!(ed.oxymorph_ready_pair().is_none());
        ed.oxymorph_bind();
        wait_for_job(&mut ed);
        assert!(ed.oxymorph_ready_pair().is_some(), "{}", ed.status);
        let state = ed.oxymorph.as_ref().unwrap();
        assert_eq!(state.weights.len(), count);
        assert!(state.weights.iter().all(|weight| {
            let [a, b] = weight.pins();
            (a - 0.25).abs() < 1e-5 && (b - 0.5).abs() < 1e-5
        }));
        assert_eq!(ed.scene.get(b).unwrap().mesh.positions, original_b);
    }

    #[test]
    fn painted_weights_and_materials_survive_baking_with_the_map_open() {
        let (mut ed, a, b) = fork();
        for (id, color, matcap) in
            [(a, Vec3::X, oxy_render::MatcapPreset::ALL[0]), (b, Vec3::Z, oxy_render::MatcapPreset::ALL[1])]
        {
            let piece = ed.scene.get_mut(id).unwrap();
            piece.mesh.color.fill(color);
            piece.material = Some(Editor::material_key_preset(matcap));
        }
        let state = ed.oxymorph.as_mut().unwrap();
        state.blend_paint = true;
        state.blend_material = true;
        state.weights[0] = MixWeight::default().paint(MixBrush::KeepB, 1.0);
        ed.oxymorph_refresh();
        assert_eq!(ed.preview_mesh_mut().unwrap().color[0], Vec3::Z);
        assert_eq!(ed.preview_mesh_mut().unwrap().color[1], Vec3::new(0.5, 0.0, 0.5));
        let blended_key = ed.oxymorph_material().unwrap();
        let left = mixed_matcap_pixels(&ed, ed.scene.get(a).unwrap().material.as_deref().unwrap()).unwrap();
        let right = mixed_matcap_pixels(&ed, ed.scene.get(b).unwrap().material.as_deref().unwrap()).unwrap();
        let blended = mixed_matcap_pixels(&ed, &blended_key).unwrap();
        assert_ne!(left, blended);
        assert_ne!(right, blended);
        ed.oxymorph.as_mut().unwrap().show_map = true;
        ed.oxymorph_refresh();
        assert_ne!(ed.preview_mesh_mut().unwrap().color[0], Vec3::Z);
        ed.oxymorph_create();
        let piece = ed.scene.active();
        assert_eq!(piece.mesh.color[0], Vec3::Z);
        assert_eq!(piece.material.as_deref(), Some(blended_key.as_str()));
        assert_eq!(ed.scene.get(a).unwrap().mesh.color[0], Vec3::X);
    }

    #[test]
    fn dense_fork_previews_past_the_original_triangle_limit() {
        let mut ed = Editor::default();
        let mesh = oxy_mesh::primitives::icosphere(7, 1.0);
        let triangles = mesh.triangle_count();
        assert!(triangles > 200_000);
        ed.scene = Scene::new(Piece::new("Dense", mesh));
        ed.oxymorph_open();
        ed.oxymorph_fork();
        let start = std::time::Instant::now();
        ed.oxymorph_refresh();
        println!("{triangles} triangles, {:?} to build preview", start.elapsed());
        assert_eq!(ed.oxymorph_preview_mesh_mut().unwrap().triangle_count(), triangles);
    }

    #[test]
    fn animated_mix_export_leaves_the_session_and_sources_editable() {
        let (mut ed, a, b) = fork();
        let mesh = &mut ed.scene.get_mut(b).unwrap().mesh;
        mesh.replace_positions(mesh.positions.iter().map(|p| *p + Vec3::X * 0.2).collect());
        ed.oxymorph_refresh();
        let before = ed.scene_data();
        let path = std::env::temp_dir().join(format!("oxybrush-test-morph-{}.glb", std::process::id()));
        ed.oxymorph_export(path.clone());
        wait_for_job(&mut ed);
        assert!(ed.status.starts_with("Exported animated OxyMorph mix"), "{}", ed.status);
        let blend = oxy_io::import(&path).unwrap();
        assert_eq!(blend.triangle_count(), ed.scene.get(a).unwrap().mesh.triangle_count());
        assert_eq!(ed.scene_data().pieces, before.pieces);
        assert_eq!(ed.scene_data().oxymorph, before.oxymorph);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn fork_preview_rebuild_and_create_preserve_the_sources() {
        let (mut ed, a, b) = fork();
        let original = ed.scene.get(a).unwrap().mesh.positions.clone();
        let shifted = |distance: f32| original.iter().map(|p| *p + Vec3::X * distance).collect::<Vec<_>>();
        let b_mesh = &mut ed.scene.get_mut(b).unwrap().mesh;
        b_mesh.replace_positions(shifted(4.0));
        let preview_revision = ed.history.revision();
        ed.oxymorph_refresh();
        assert_eq!(ed.preview_in_place(), Some(a));
        assert_eq!(ed.preview_mesh_mut().unwrap().positions, shifted(2.0));
        ed.oxymorph.as_mut().unwrap().mix = 0.25;
        ed.oxymorph_refresh();
        assert_eq!(ed.preview_mesh_mut().unwrap().positions, shifted(1.0));
        assert_eq!(ed.history.revision(), preview_revision);

        ed.oxymorph_create();
        let result = ed.scene.active().id;
        assert_ne!(result, a);
        assert_ne!(result, b);
        assert_eq!(ed.scene.active().mesh.positions, shifted(1.0));
        assert_eq!(ed.scene.get(a).unwrap().mesh.positions, original);
        assert_eq!(ed.scene.get(b).unwrap().mesh.positions, shifted(4.0));
        assert_eq!(ed.history.undo_labels().last(), Some("Create OxyMorph mix"));
        ed.undo();
        assert_eq!(ed.scene.pieces.len(), 2);
        assert!(ed.scene.get(result).is_none());
        ed.redo();
        assert_eq!(ed.scene.get(result).unwrap().mesh.positions, shifted(1.0));
    }

    #[test]
    fn stale_endpoints_disable_preview_and_result_creation() {
        let (mut ed, a, b) = fork();
        ed.oxymorph_refresh();
        assert_eq!(ed.oxymorph_preview_pair(), Some([a, b]));
        // Matching counts are insufficient after a rebuild.
        let piece = ed.scene.get_mut(b).unwrap();
        piece.mesh = Mesh::from_data(piece.mesh.to_data());
        assert!(ed.preview_in_place().is_none());
        ed.oxymorph_create();
        assert_eq!(ed.scene.pieces.len(), 2);
        assert!(ed.preview_mesh_mut().is_none());
    }

    #[test]
    fn painted_preview_preserves_attributes_and_follows_edited_endpoints() {
        let (mut ed, a, b) = fork();
        let src = &mut ed.scene.get_mut(a).unwrap().mesh;
        src.color[0] = Vec3::Y;
        src.mask[0] = 0.8;
        src.mark_all_dirty();
        let color = src.color.clone();
        let mask = src.mask.clone();
        let original_b = ed.scene.get(b).unwrap().mesh.positions.clone();
        let state = ed.oxymorph.as_mut().unwrap();
        state.weights[0] = MixWeight::default().paint(MixBrush::KeepA, 1.0);
        state.weights[1] = MixWeight::default().paint(MixBrush::KeepB, 1.0);
        state.show_map = true;
        state.mix = 1.0;
        ed.oxymorph_refresh();
        assert_ne!(ed.preview_mesh_mut().unwrap().color, color);

        // Simulate returning to edit A, then turning the preview back on.
        ed.oxymorph.as_mut().unwrap().preview = None;
        let src = &mut ed.scene.get_mut(a).unwrap().mesh;
        let edited_a: Vec<_> = src.positions.iter().map(|p| *p + Vec3::Y * 0.25).collect();
        src.replace_positions(edited_a.clone());
        for mix in [0.0, 1.0] {
            ed.oxymorph.as_mut().unwrap().mix = mix;
            ed.oxymorph_refresh();
            let mesh = ed.preview_mesh_mut().unwrap();
            assert_eq!(mesh.positions[0], edited_a[0]);
            assert_eq!(mesh.positions[1], original_b[1]);
            assert_eq!(mesh.positions[2], if mix == 0.0 { edited_a[2] } else { original_b[2] });
        }
        ed.oxymorph_create();
        assert_eq!(ed.scene.active().mesh.positions[0], edited_a[0]);
        assert_eq!(ed.scene.active().mesh.color, color);
        assert_eq!(ed.scene.active().mesh.mask, mask);
        assert_eq!(ed.scene.get(a).unwrap().mesh.color, color);
        assert_eq!(ed.scene.get(a).unwrap().mesh.mask, mask);
    }

    #[test]
    fn preview_orbits_and_closing_it_leaves_endpoint_geometry_intact() {
        let (mut ed, a, b) = fork();
        ed.canvas = [0.0, 0.0, 800.0, 600.0];
        let before = ed.scene.get(b).unwrap().mesh.positions.clone();
        let revision = ed.history.revision();
        ed.oxymorph_refresh();
        ed.pointer = Some(Vec2::new(400.0, 300.0));
        ed.pointer_down(PointerButton::Primary);
        assert!(matches!(ed.drag, Drag::Orbit));
        ed.pointer_moved(Vec2::new(425.0, 300.0));
        ed.pointer_up();
        ed.oxymorph = None;
        assert!(ed.preview_in_place().is_none());
        assert_eq!(ed.scene.get(a).unwrap().mesh.positions, before);
        assert_eq!(ed.scene.get(b).unwrap().mesh.positions, before);
        assert_eq!(ed.history.revision(), revision);
    }
}
