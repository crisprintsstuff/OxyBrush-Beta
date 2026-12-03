//! Bake sculpt masks and vertex color into editable texture layers.

use crate::editor::Editor;
use crate::texture_paint::{MaskMode, commit_layers, editable_stack, paint_uvs, preview_revision};
use crate::texture_raster;
use glam::Vec3;
use oxy_mesh::Mesh;
use oxy_mesh::render_material::{BaseColorLayerSource, BaseColorLayers, MAX_BASE_COLOR_LAYER_BYTES, RenderTexture};
use oxy_render::BaseColorPreview;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(crate) enum Source {
    SculptMask,
    FaceGroup(u32),
    Cavities,
    Peaks,
    VertexColor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mask,
    VertexColor,
}

impl Kind {
    fn working(self) -> &'static str {
        match self {
            Self::Mask => "Preparing layer mask…",
            Self::VertexColor => "Baking vertex color…",
        }
    }

    fn preview_hint(self) -> &'static str {
        match self {
            Self::Mask => "Layer mask preview · Apply or Cancel",
            Self::VertexColor => "Vertex color bake preview · Apply bake or Cancel",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    document: u64,
    piece: u64,
    layer: Option<usize>,
    history: u64,
    geometry: (u64, u64, u64, u64),
}

impl Target {
    fn capture(ed: &Editor, kind: Kind) -> Option<Self> {
        if !ed.texture_paint_active()
            || ed.viewing_shot().is_some()
            || ed.oxymorph_comparison().is_some()
            || ed.uv_draft_active()
        {
            return None;
        }
        let piece = ed.scene.try_active().filter(|p| p.visible && p.mesh.has_uvs())?;
        let stack = piece.render_textures.base_color_layers.as_ref();
        if kind == Kind::Mask {
            let stack = stack?;
            if !stack.layers.get(stack.selected)?.visible {
                return None;
            }
        }
        let mesh = &piece.mesh;
        Some(Self {
            document: ed.id,
            piece: piece.id,
            layer: stack.map(|s| s.selected),
            history: ed.history.revision(),
            geometry: (mesh.topology_version(), mesh.uv_version(), mesh.edit_version(), mesh.face_version()),
        })
    }
}

pub(crate) struct Draft {
    target: Target,
    kind: Kind,
    state: State,
}

enum State {
    PickGroup,
    Working(Pending),
    Ready(Preview),
}

struct Pending {
    cancelled: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<Preview, &'static str>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Preview {
    stack: BaseColorLayers,
    composite: RenderTexture,
    material: Option<RenderTexture>,
    revision: u64,
}

impl Draft {
    pub(crate) fn preview(&self) -> Option<BaseColorPreview<'_>> {
        let State::Ready(preview) = &self.state else { return None };
        if !preview.stack.has_color() {
            return None;
        }
        let map = &preview.composite;
        Some(BaseColorPreview::Stroke {
            size: map.size,
            rgb: &map.rgb,
            revision: preview.revision,
            baked_vertex_color: preview.stack.has_vertex_color_bake(),
        })
    }

    pub(crate) fn material_preview(&self) -> Option<BaseColorPreview<'_>> {
        let State::Ready(preview) = &self.state else { return None };
        let map = preview.material.as_ref()?;
        Some(BaseColorPreview::Stroke {
            size: map.size,
            rgb: &map.rgb,
            revision: preview.revision,
            baked_vertex_color: false,
        })
    }
}

pub(crate) fn active(ed: &Editor) -> bool {
    ed.texture_bake.as_ref().is_some_and(|draft| Target::capture(ed, draft.kind) == Some(draft.target))
}

pub(crate) fn hint(ed: &Editor) -> Option<&'static str> {
    if ed.brush_roles().ctrl || !active(ed) {
        return None;
    }
    let draft = ed.texture_bake.as_ref()?;
    Some(match draft.state {
        State::PickGroup => "Click a visible face to mask its face group",
        State::Working(_) => draft.kind.working(),
        State::Ready(_) => draft.kind.preview_hint(),
    })
}

fn target_for_start(ed: &mut Editor, kind: Kind) -> Option<Target> {
    if ed.job_blocks_active() {
        ed.status = "Wait for the current job to finish before baking".into();
        return None;
    }
    let Some(target) = Target::capture(ed, kind) else {
        ed.status = match kind {
            Kind::Mask => "Select a visible Paint or Fill layer on a piece with UVs",
            Kind::VertexColor => "Select a visible vertex-painted piece with UVs",
        }
        .into();
        return None;
    };
    let piece = ed.scene.active();
    if let Err(reason) = paint_uvs(&piece.mesh) {
        ed.status = reason.into();
        return None;
    }
    if kind == Kind::Mask {
        let stack = piece.render_textures.base_color_layers.as_ref()?;
        if !stack.valid() {
            return None;
        }
        let count = RenderTexture::byte_count(stack.size)? / 3;
        if stack.layers[stack.selected].mask.is_none() && stack.bytes() + count > MAX_BASE_COLOR_LAYER_BYTES {
            ed.status = "This piece has reached its texture layer memory limit".into();
            return None;
        }
    } else if !piece.mesh.is_painted() {
        ed.status = "Paint vertex color on this piece before baking".into();
        return None;
    }
    ed.texture_stencil.open = false;
    ed.texture_stencil.cancel();
    Some(target)
}

pub(crate) fn pick_group(ed: &mut Editor) {
    if let Some(target) = target_for_start(ed, Kind::Mask) {
        ed.texture_bake = Some(Draft { target, kind: Kind::Mask, state: State::PickGroup });
        ed.status = "Click a visible face to pick its face group".into();
    }
}

pub(crate) fn click(ed: &mut Editor, triangle: u32) -> bool {
    if !active(ed) {
        return false;
    }
    if ed.texture_bake.as_ref().is_some_and(|draft| matches!(draft.state, State::PickGroup)) {
        let group = ed.scene.active().mesh.groups()[triangle as usize];
        start(ed, Source::FaceGroup(group));
    }
    true
}

pub(crate) fn start(ed: &mut Editor, source: Source) {
    let kind = if matches!(source, Source::VertexColor) { Kind::VertexColor } else { Kind::Mask };
    let Some(target) = target_for_start(ed, kind) else { return };
    let piece = ed.scene.active();
    let mesh = piece.mesh.clone();
    let stack = editable_stack(&piece.render_textures);
    let (tx, receiver) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker_cancelled = Arc::clone(&cancelled);
    let spawned = std::thread::Builder::new().name("oxy-texture-bake".into()).spawn(move || {
        let result = prepare(mesh, source, stack, &worker_cancelled);
        let _ = tx.send(result);
    });
    if spawned.is_err() {
        ed.status = "Could not start the texture bake worker".into();
        return;
    }
    ed.texture_bake = Some(Draft { target, kind, state: State::Working(Pending { cancelled, receiver }) });
    ed.status = kind.working().into();
}

fn prepare(
    mesh: Mesh,
    source: Source,
    mut stack: BaseColorLayers,
    cancelled: &AtomicBool,
) -> Result<Preview, &'static str> {
    let no_coverage = "This source has no coverage on the visible UVs";
    if matches!(source, Source::VertexColor) {
        if !stack.add(None) {
            return Err("This piece has reached its texture layer limit");
        }
        let layer = &mut stack.layers[stack.selected];
        let BaseColorLayerSource::Paint(rgba) = &mut layer.source else { unreachable!("the new layer is Paint") };
        let pixels = Arc::make_mut(rgba).as_chunks_mut::<4>().0;
        bake_color(&mesh, stack.size, pixels, cancelled).ok_or("Texture bake canceled")?;
        if pixels.iter().all(|pixel| pixel[3] == 0) {
            return Err(no_coverage);
        }
        layer.from_vertex_color = true;
    } else {
        let mask = bake_mask(&mesh, source, stack.size, cancelled).ok_or("Texture bake canceled")?;
        if mask.iter().all(|&alpha| alpha == 0) {
            return Err(no_coverage);
        }
        stack.layers[stack.selected].mask = Some(mask.into());
    }
    if cancelled.load(Ordering::Relaxed) {
        return Err("Texture bake canceled");
    }
    let composite = stack.composite();
    let material = stack.composite_material();
    Ok(Preview { stack, composite, material, revision: preview_revision() })
}

pub(crate) fn tick(ed: &mut Editor, ctx: &egui::Context) {
    if !active(ed) {
        ed.texture_bake = None;
        return;
    }
    let Some(Draft { state: State::Working(pending), .. }) = &ed.texture_bake else { return };
    let result = match pending.receiver.try_recv() {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(Duration::from_millis(40));
            return;
        }
        Err(mpsc::TryRecvError::Disconnected) => Err("Texture bake stopped"),
    };
    match result {
        Ok(preview) => {
            if let Some(draft) = &mut ed.texture_bake {
                draft.state = State::Ready(preview);
                ed.status = draft.kind.preview_hint().into();
            }
        }
        Err(reason) => {
            ed.texture_bake = None;
            ed.status = reason.into();
        }
    }
}

pub(crate) fn apply(ed: &mut Editor) -> bool {
    if ed.job_blocks_active()
        || !active(ed)
        || !ed.texture_bake.as_ref().is_some_and(|draft| matches!(draft.state, State::Ready(_)))
    {
        return false;
    }
    let Some(Draft { kind, state: State::Ready(preview), .. }) = ed.texture_bake.take() else { return false };
    let (label, status, mode) = match kind {
        Kind::Mask => ("Generate texture layer mask", "Applied layer mask", Some(MaskMode::Hide)),
        Kind::VertexColor => ("Bake vertex color", "Baked vertex color to a Paint layer", None),
    };
    commit_layers(ed, preview.stack, Some(preview.composite), preview.material, label);
    ed.set_texture_mask_mode(mode);
    ed.texture_retouch.tool = crate::texture_retouch::Tool::Paint;
    ed.status = status.into();
    true
}

pub(crate) fn cancel(ed: &mut Editor) -> bool {
    let Some(draft) = ed.texture_bake.take() else { return false };
    ed.status = match draft.kind {
        Kind::Mask => "Canceled layer mask",
        Kind::VertexColor => "Canceled vertex color bake",
    }
    .into();
    true
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor, enabled: bool) {
    if active(ed) {
        let draft = ed.texture_bake.as_ref().unwrap();
        let (commit, discard) = ui
            .horizontal_wrapped(|ui| {
                let commit = match draft.state {
                    State::PickGroup => {
                        ui.label("Click a face");
                        false
                    }
                    State::Working(_) => {
                        ui.spinner();
                        ui.label(draft.kind.working());
                        false
                    }
                    State::Ready(_) => {
                        let label = if draft.kind == Kind::VertexColor {
                            "Apply bake"
                        } else {
                            let stack = ed.scene.active().render_textures.base_color_layers.as_ref().unwrap();
                            if stack.layers[stack.selected].mask.is_some() { "Replace mask" } else { "Apply" }
                        };
                        ui.add_enabled(enabled, egui::Button::new(label)).clicked()
                    }
                };
                (commit, ui.button("Cancel").clicked())
            })
            .inner;
        if commit {
            apply(ed);
        }
        if discard {
            cancel(ed);
        }
    } else {
        ui.horizontal_wrapped(|ui| {
            if Target::capture(ed, Kind::Mask).is_some() {
                ui.add_enabled_ui(enabled, |ui| {
                    ui.menu_button("Mask from…", |ui| {
                        for (label, source) in [
                            ("Sculpt mask", Source::SculptMask),
                            ("Cavities", Source::Cavities),
                            ("Peaks", Source::Peaks),
                        ] {
                            if ui.button(label).clicked() {
                                start(ed, source);
                                ui.close();
                            }
                        }
                        if ui.button("Face group…").clicked() {
                            pick_group(ed);
                            ui.close();
                        }
                    });
                });
            }
            if ui
                .add_enabled(
                    enabled && Target::capture(ed, Kind::VertexColor).is_some(),
                    egui::Button::new("Bake vertex color…"),
                )
                .on_hover_text("Transfer the visible vertex colors to a new Paint layer")
                .clicked()
            {
                start(ed, Source::VertexColor);
            }
        });
    }
}

fn bake_mask(mesh: &Mesh, source: Source, size: [u32; 2], cancelled: &AtomicBool) -> Option<Vec<u8>> {
    let curvature = match source {
        Source::Cavities => mesh.curvature(true),
        Source::Peaks => mesh.curvature(false),
        _ => Vec::new(),
    };
    let mut mask = vec![0; RenderTexture::byte_count(size)? / 3];
    let mut occupied = vec![false; mask.len()];
    for (face, &corners) in mesh.uvs().iter().enumerate() {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let weights = if mesh.hidden()[face] {
            Vec3::ZERO
        } else {
            let vertices = mesh.triangles[face].map(|i| i as usize);
            match source {
                Source::SculptMask => Vec3::from_array(vertices.map(|v| mesh.mask[v])),
                Source::FaceGroup(group) => Vec3::splat(f32::from(mesh.groups()[face] == group)),
                Source::Cavities | Source::Peaks => Vec3::from_array(vertices.map(|v| curvature[v])),
                Source::VertexColor => unreachable!("vertex color uses the color raster"),
            }
        };
        texture_raster::visit_triangle(size, corners, cancelled, |index, bary| {
            occupied[index] = true;
            let coverage = (weights.dot(bary).clamp(0.0, 1.0) * 255.0).round() as u8;
            mask[index] = mask[index].max(coverage);
        })?;
    }
    texture_raster::pad_gutter(size, &occupied, |from, to, _| {
        mask[to] = mask[from];
        true
    });
    Some(mask)
}

fn bake_color(mesh: &Mesh, size: [u32; 2], pixels: &mut [[u8; 4]], cancelled: &AtomicBool) -> Option<()> {
    let mut occupied = vec![false; pixels.len()];
    for (face, &corners) in mesh.uvs().iter().enumerate() {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let [a, b, c] = mesh.triangles[face].map(|v| mesh.color[v as usize]);
        let visible = !mesh.hidden()[face];
        texture_raster::visit_triangle(size, corners, cancelled, |index, weight| {
            occupied[index] = true;
            if visible && pixels[index][3] == 0 {
                let color = (a * weight.x + b * weight.y + c * weight.z).clamp(Vec3::ZERO, Vec3::ONE);
                let [r, g, b] = (color * 255.0).round().to_array().map(|v| v as u8);
                pixels[index] = [r, g, b, 255];
            }
        })?;
    }
    texture_raster::pad_gutter(size, &occupied, |from, to, _| {
        if pixels[from][3] == 0 {
            return false;
        }
        pixels[to] = pixels[from];
        true
    });
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec2;

    #[test]
    fn coverage_uses_face_membership_and_preserves_hidden_chart_texels() {
        let mut mesh = oxy_mesh::primitives::plane(1, 2.0);
        let mut data = mesh.to_data();
        data.uv = vec![
            [Vec2::new(0.125, 0.125), Vec2::new(0.375, 0.125), Vec2::new(0.125, 0.875)],
            [Vec2::new(0.625, 0.125), Vec2::new(0.875, 0.125), Vec2::new(0.625, 0.875)],
        ];
        mesh = Mesh::from_data(data);
        // Use the stored corner order after the mesh builder has reordered faces.
        let groups: Vec<_> = mesh.uvs().iter().map(|uv| u32::from(uv[0].x < 0.5)).collect();
        mesh.set_groups(groups);
        mesh.mask.fill(0.5);
        let stop = AtomicBool::new(false);
        let size = [16, 16];
        let left = 10 * 16 + 2;
        let right = left + 8;
        let group = bake_mask(&mesh, Source::FaceGroup(1), size, &stop).unwrap();
        assert_eq!(group[left], 255);
        assert_eq!(group[left - 1], 255, "a gutter texel is padded");
        assert_eq!(group[right], 0, "a different chart shares no vertex coverage");
        let hidden = mesh.groups().iter().map(|&group| group != 1).collect();
        mesh.set_hidden(hidden);
        let sculpt = bake_mask(&mesh, Source::SculptMask, size, &stop).unwrap();
        assert_eq!((sculpt[left], sculpt[right]), (128, 0));
        stop.store(true, Ordering::Relaxed);
        assert!(bake_mask(&mesh, Source::SculptMask, size, &stop).is_none());
    }

    #[test]
    fn vertex_color_bake_respects_hidden_faces_and_transparent_gutters() {
        let mut data = oxy_mesh::primitives::plane(1, 2.0).to_data();
        data.uv = vec![
            [Vec2::new(0.125, 0.125), Vec2::new(0.375, 0.125), Vec2::new(0.125, 0.875)],
            [Vec2::new(0.625, 0.125), Vec2::new(0.875, 0.125), Vec2::new(0.625, 0.875)],
        ];
        let mut mesh = Mesh::from_data(data);
        mesh.set_hidden(mesh.uvs().iter().map(|uv| uv[0].x > 0.5).collect());
        mesh.color.fill(Vec3::new(0.25, 0.5, 0.75));
        let mut pixels = [[0; 4]; 256];
        bake_color(&mesh, [16; 2], &mut pixels, &AtomicBool::new(false)).unwrap();
        let left = 10 * 16 + 2;
        assert_eq!(pixels[left], [64, 128, 191, 255]);
        assert_eq!(pixels[left - 1], pixels[left]);
        assert_eq!(pixels[left + 8], [0; 4]);
        assert_eq!(pixels[left + 6], [0; 4]);
    }

    #[test]
    fn curvature_separates_a_peak_from_a_cavity() {
        let mut data = oxy_mesh::primitives::plane(8, 2.0).to_data();
        for p in &mut data.positions {
            if p.z == 0.0 {
                if p.x == -0.5 {
                    p.y = 0.4;
                } else if p.x == 0.5 {
                    p.y = -0.4;
                }
            }
        }
        data.uv = data
            .triangles
            .iter()
            .map(|face| {
                face.map(|v| {
                    let p = data.positions[v as usize];
                    Vec2::new((p.x + 1.0) * 0.5, (p.z + 1.0) * 0.5)
                })
            })
            .collect();
        let mesh = Mesh::from_data(data);
        let stop = AtomicBool::new(false);
        let peaks = bake_mask(&mesh, Source::Peaks, [64, 64], &stop).unwrap();
        let cavities = bake_mask(&mesh, Source::Cavities, [64, 64], &stop).unwrap();
        let (raised, recessed) = (32 * 64 + 16, 32 * 64 + 48);
        assert!(peaks[raised] > 220 && peaks[recessed] < 30);
        assert!(cavities[recessed] > 220 && cavities[raised] < 30);
    }
}
