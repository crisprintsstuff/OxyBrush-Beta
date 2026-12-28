//! Surface Noise window (RFC 0045 / #541): whole-piece procedural
//! displacement along normals. Live preview from a snapshot; Apply bakes
//! one undo step. Closing without Apply restores the snapshot.

use crate::editor::Editor;
use crate::tips;
use egui::RichText;
use glam::{Mat2, Vec2, Vec3};
use oxy_mesh::surface_noise::{
    NoisePattern, SurfaceNoiseOptions, apply_surface_noise, displace_along_normals, displace_using_uvs,
};
use oxy_sculpt::Alpha;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum AlphaPlane {
    #[default]
    Xy,
    Xz,
    Yz,
}

impl AlphaPlane {
    fn project(self, p: Vec3) -> Vec2 {
        match self {
            Self::Xy => Vec2::new(p.x, p.y),
            Self::Xz => Vec2::new(p.x, p.z),
            Self::Yz => Vec2::new(p.y, p.z),
        }
    }
}

/// Panel knobs (remembered while the window is open).
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceNoiseSettings {
    pub scale: f32,
    pub strength: f32,
    pub octaves: u32,
    pub seed: u32,
    pub pattern: NoisePattern,
    pub use_mask: bool,
    invert: bool,
    use_uvs: bool,
    alpha_plane: AlphaPlane,
    alpha_offset: Vec2,
    alpha_angle: f32,
}

impl Default for SurfaceNoiseSettings {
    fn default() -> Self {
        let d = SurfaceNoiseOptions::default();
        Self {
            scale: d.scale,
            strength: d.strength,
            octaves: d.octaves,
            seed: d.seed,
            pattern: d.pattern,
            use_mask: true,
            invert: false,
            use_uvs: false,
            alpha_plane: AlphaPlane::default(),
            alpha_offset: Vec2::ZERO,
            alpha_angle: 0.0,
        }
    }
}

impl SurfaceNoiseSettings {
    fn options(&self) -> SurfaceNoiseOptions {
        SurfaceNoiseOptions {
            scale: self.scale,
            strength: if self.invert { -self.strength } else { self.strength },
            octaves: self.octaves,
            seed: self.seed,
            pattern: self.pattern,
            offset: Vec3::ZERO,
        }
    }
}

/// Snapshot of the piece while the window is open.
pub struct SurfaceNoiseSession {
    pub piece: u64,
    original: Vec<Vec3>,
    normals: Vec<Vec3>,
    extent: f32,
    center: Vec3,
    alpha: Option<Alpha>,
    /// History has been begun for an uncommitted preview.
    pub previewing: bool,
}

impl Editor {
    fn surface_noise_weights(mesh: &oxy_mesh::Mesh, use_mask: bool) -> Vec<f32> {
        (0..mesh.vertex_count())
            .map(|v| {
                if mesh.is_vertex_hidden(v as u32) {
                    0.0
                } else if use_mask {
                    (1.0 - mesh.mask[v]).clamp(0.0, 1.0)
                } else {
                    1.0
                }
            })
            .collect()
    }

    /// Open the window and capture a snapshot of the active piece.
    pub fn surface_noise_open(&mut self) -> bool {
        if self.show_surface_noise && self.surface_noise_session.is_some() {
            return true;
        }
        if !self.need_piece() {
            return false;
        }
        if self.deform_drag.is_some() {
            self.deform_end();
        }
        if self.color_filter_drag.is_some() {
            self.color_filter_end();
        }
        if self.job_blocks_active() {
            self.status = "Wait for the background job to finish before Surface Noise".into();
            return false;
        }
        self.pointer_up();
        if !self.scene.active().mesh.has_uvs() {
            self.surface_noise.use_uvs = false;
        }
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active();
        let mesh = &piece.mesh;
        if mesh.vertex_count() == 0 {
            self.status = "Nothing to displace".into();
            return false;
        }
        let bounds = mesh.bounds();
        doc.surface_noise_session = Some(SurfaceNoiseSession {
            piece: piece.id,
            original: mesh.positions.clone(),
            normals: mesh.normals.clone(),
            extent: bounds.extent().max_element().max(1e-6),
            center: bounds.center(),
            alpha: None,
            previewing: false,
        });
        self.show_surface_noise = true;
        self.status = "Surface Noise: adjust, then Apply".into();
        true
    }

    pub fn surface_noise_set_alpha(&mut self, alpha: Option<Alpha>) {
        if let Some(session) = self.documents[self.active_document].surface_noise_session.as_mut() {
            session.alpha = alpha;
            self.surface_noise_preview();
        }
    }

    /// Refresh the live preview from the current settings.
    pub fn surface_noise_preview(&mut self) {
        let Some(session) = self.surface_noise_session.as_ref() else { return };
        let piece_id = session.piece;
        let settings = &self.surface_noise;
        let opts = settings.options();
        let Some(piece) = self.scene.get(piece_id) else {
            self.surface_noise_close();
            return;
        };
        if piece.mesh.vertex_count() != session.original.len() {
            let previewing = session.previewing;
            let doc = &mut self.documents[self.active_document];
            if previewing {
                doc.history.cancel();
            }
            doc.surface_noise_session = None;
            self.show_surface_noise = false;
            return;
        }
        let weights = Self::surface_noise_weights(&piece.mesh, settings.use_mask);
        let rotation = Mat2::from_angle(-settings.alpha_angle.to_radians());
        let positions = if settings.use_uvs {
            if !piece.mesh.has_uvs() {
                self.surface_noise_cancel_preview();
                self.status = "Unwrap this piece before using UV mapping".into();
                return;
            }
            displace_using_uvs(
                &piece.mesh,
                &session.original,
                &session.normals,
                &weights,
                session.extent,
                opts.strength,
                |uv| {
                    // Center on the UV tile. Alpha coordinates span -1..1.
                    let q = rotation * ((uv - Vec2::splat(0.5)) / opts.scale.max(0.01) - settings.alpha_offset);
                    if let Some(alpha) = &session.alpha {
                        alpha.sample_wrapped(q * 2.0)
                    } else {
                        opts.sample_pattern(q.extend(0.0))
                    }
                },
            )
        } else if let Some(alpha) = &session.alpha {
            let frequency = 2.0 / (opts.scale * session.extent);
            displace_along_normals(&session.original, &session.normals, &weights, session.extent, opts.strength, |p| {
                let uv = settings.alpha_plane.project(p - session.center) * frequency;
                let uv = rotation * (uv - settings.alpha_offset * 2.0);
                alpha.sample_wrapped(uv)
            })
        } else {
            apply_surface_noise(&session.original, &session.normals, &weights, session.extent, opts)
        };

        let doc = &mut self.documents[self.active_document];
        let i = doc.scene.index_of(piece_id).expect("preview piece was checked");
        let needs_begin = doc.surface_noise_session.as_ref().is_some_and(|s| !s.previewing);
        if needs_begin {
            let piece = &doc.scene.pieces[i];
            let id = piece.id;
            let nchunks = piece.mesh.chunks.len() as u32;
            doc.history.begin("Surface Noise", id, &piece.mesh);
            for c in 0..nchunks {
                doc.history.touch(&doc.scene.pieces[i].mesh, c);
            }
            if let Some(session) = doc.surface_noise_session.as_mut() {
                session.previewing = true;
            }
        }
        doc.scene.pieces[i].mesh.replace_positions(positions);
        self.status =
            format!("Surface Noise preview · scale {:.2} · strength {:.0}%", opts.scale, opts.strength * 100.0);
    }

    /// Bake the current preview as one undo step and keep the window open.
    pub fn surface_noise_apply(&mut self) {
        if self.surface_noise_session.is_none() && !self.surface_noise_open() {
            return;
        }
        if !self.surface_noise_session.as_ref().is_some_and(|s| s.previewing) {
            self.surface_noise_preview();
        }
        let doc = &mut self.documents[self.active_document];
        let (piece_id, previewing) = match doc.surface_noise_session.as_ref() {
            Some(s) => (s.piece, s.previewing),
            None => return,
        };
        let Some(i) = doc.scene.index_of(piece_id) else {
            doc.history.cancel();
            doc.surface_noise_session = None;
            return;
        };
        if !previewing {
            return;
        }
        doc.scene.pieces[i].mesh.tighten_bounds();
        doc.history.commit();
        let mesh = &doc.scene.pieces[i].mesh;
        let bounds = mesh.bounds();
        if let Some(session) = doc.surface_noise_session.as_mut() {
            session.original.clone_from(&mesh.positions);
            session.normals.clone_from(&mesh.normals);
            session.extent = bounds.extent().max_element().max(1e-6);
            session.center = bounds.center();
            session.previewing = false;
        }
        self.status = "Surface Noise applied".into();
    }

    /// Escape: restore the snapshot and drop the open undo, keep the window.
    pub fn surface_noise_cancel_preview(&mut self) {
        let doc = &mut self.documents[self.active_document];
        let (piece, original, previewing) = match doc.surface_noise_session.as_ref() {
            Some(s) => (s.piece, s.original.clone(), s.previewing),
            None => return,
        };
        if !previewing {
            return;
        }
        if let Some(i) = doc.scene.index_of(piece)
            && doc.scene.pieces[i].mesh.vertex_count() == original.len()
        {
            doc.scene.pieces[i].mesh.replace_positions(original);
        }
        doc.history.cancel();
        if let Some(session) = doc.surface_noise_session.as_mut() {
            session.previewing = false;
        }
        self.status = "Surface Noise preview cancelled".into();
    }

    /// Close the window and restore any uncommitted preview.
    pub fn surface_noise_close(&mut self) {
        self.surface_noise_cancel_preview();
        self.documents[self.active_document].surface_noise_session = None;
        self.show_surface_noise = false;
    }
}

pub fn surface_noise_window(ctx: &egui::Context, ed: &mut Editor) -> bool {
    if !ed.show_surface_noise {
        if ed.surface_noise_session.is_some() {
            ed.surface_noise_close();
        }
        return false;
    }
    if ed.surface_noise_session.is_none() && !ed.surface_noise_open() {
        ed.show_surface_noise = false;
        return false;
    }

    let mut open = true;
    let mut load_alpha = false;
    let mut clear_alpha = false;
    let before = ed.surface_noise.clone();
    egui::Window::new("Surface Noise")
        .open(&mut open)
        .default_pos([ctx.content_rect().right() - 420.0, 160.0])
        .default_width(300.0)
        .resizable(true)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(
                    "Displace the whole piece along its normals. Preview updates as you change \
                     the controls; Apply bakes it. Closing without Apply puts the piece back.",
                )
                .weak()
                .small(),
            );
            ui.add_space(6.0);
            let alpha = ed.surface_noise_session.as_ref().and_then(|s| s.alpha.as_ref());
            let has_alpha = alpha.is_some();
            ui.horizontal(|ui| {
                ui.label("Source");
                ui.label(alpha.map_or("Procedural", |alpha| alpha.name.as_str()));
            });
            ui.horizontal(|ui| {
                load_alpha = ui.button("Load alpha…").clicked();
                if has_alpha {
                    clear_alpha = ui.button("Use procedural").clicked();
                }
            });

            let has_uvs =
                ed.surface_noise_session.as_ref().and_then(|s| ed.scene.get(s.piece)).is_some_and(|p| p.mesh.has_uvs());
            ui.horizontal(|ui| {
                ui.label("Mapping");
                ui.selectable_value(&mut ed.surface_noise.use_uvs, false, "Piece");
                ui.add_enabled_ui(has_uvs, |ui| {
                    ui.selectable_value(&mut ed.surface_noise.use_uvs, true, "UV")
                        .on_hover_text("Follow the piece’s UV layout. Shared vertices average the heights at seams.")
                        .on_disabled_hover_text("Unwrap this piece in UV View first.");
                });
            });
            let uv = ed.surface_noise.use_uvs;
            tips::hover(
                ui.add(egui::Slider::new(&mut ed.surface_noise.scale, 0.05..=2.0).text("Scale")),
                if uv {
                    "Size in UV tiles. At 1 an alpha covers the whole 0–1 tile."
                } else {
                    "Feature size relative to the piece. Larger = broader bumps."
                },
            );
            tips::hover(
                ui.add(egui::Slider::new(&mut ed.surface_noise.strength, 0.0..=1.0).text("Strength")),
                "How far points move along the normal, relative to the piece size.",
            );
            ui.checkbox(&mut ed.surface_noise.invert, "Invert")
                .on_hover_text("Reverse the displacement along the surface normals.");
            if has_alpha && !uv {
                ui.horizontal(|ui| {
                    ui.label("Projection plane");
                    for (plane, label) in [(AlphaPlane::Xy, "XY"), (AlphaPlane::Xz, "XZ"), (AlphaPlane::Yz, "YZ")] {
                        ui.selectable_value(&mut ed.surface_noise.alpha_plane, plane, label);
                    }
                });
            }
            if has_alpha || uv {
                ui.add(egui::Slider::new(&mut ed.surface_noise.alpha_offset.x, -1.0..=1.0).text(if uv {
                    "U offset"
                } else {
                    "X offset"
                }));
                ui.add(egui::Slider::new(&mut ed.surface_noise.alpha_offset.y, -1.0..=1.0).text(if uv {
                    "V offset"
                } else {
                    "Y offset"
                }));
                ui.add(
                    egui::Slider::new(&mut ed.surface_noise.alpha_angle, -180.0..=180.0).text("Rotation").suffix("°"),
                );
            }
            if !has_alpha {
                tips::hover(
                    ui.add(egui::Slider::new(&mut ed.surface_noise.octaves, 1..=8).text("Octaves")),
                    "Finer detail layers for Smooth and Turbulent. Cellular ignores this.",
                );
                ui.horizontal(|ui| {
                    tips::hover(
                        ui.add(egui::DragValue::new(&mut ed.surface_noise.seed).speed(1.0).prefix("Seed ")),
                        "Changes which pattern you get at the same scale.",
                    );
                    if ui.button("New seed").clicked() {
                        ed.surface_noise.seed = ed.surface_noise.seed.wrapping_add(1).max(1);
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("Pattern");
                    for p in NoisePattern::ALL {
                        if ui.selectable_label(ed.surface_noise.pattern == p, p.label()).clicked() {
                            ed.surface_noise.pattern = p;
                        }
                    }
                });
            }
            tips::hover(
                ui.checkbox(&mut ed.surface_noise.use_mask, "Use mask"),
                "When on, masked vertices stay put. Turn off to displace the whole piece.",
            );

            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Apply").clicked() {
                    ed.surface_noise_apply();
                }
                if ui.button("Cancel preview").clicked() {
                    ed.surface_noise_cancel_preview();
                }
            });
        });

    if clear_alpha {
        ed.surface_noise_set_alpha(None);
    } else if ed.surface_noise != before {
        ed.surface_noise_preview();
    }
    if !open {
        ed.surface_noise_close();
    }
    load_alpha && open
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> Editor {
        let mut e = Editor::default();
        e.show_welcome = false;
        e
    }

    fn uv_editor() -> Editor {
        let mut e = editor();
        let mut mesh = oxy_mesh::Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]]);
        // U increases along Y, unrelated to the default XY projection.
        let mut uvs = vec![[Vec2::splat(0.25), Vec2::new(0.25, 0.75), Vec2::new(0.75, 0.25)]];
        assert!(mesh.swap_uvs(&mut uvs));
        assert!(mesh.swap_uv_pins(&mut vec![1]));
        e.scene.active_mut().mesh = mesh;
        assert!(e.surface_noise_open());
        e.surface_noise.use_uvs = true;
        e.surface_noise.scale = 1.0;
        e.surface_noise.strength = 1.0;
        e
    }

    #[test]
    fn uv_alpha_follows_layout_rotation_and_offset_and_preserves_pins_on_undo() {
        let mut e = uv_editor();
        let original = e.scene.active().mesh.positions.clone();
        let uvs = e.scene.active().mesh.uvs().to_vec();
        // Use the native minimum alpha size so import does not filter the two halves.
        let pixels: [u8; 256] = std::array::from_fn(|i| if i % 16 < 8 { 0 } else { 255 });
        e.surface_noise_set_alpha(Alpha::from_luma("Right", 16, 16, &pixels));
        let raised = e.scene.active().mesh.positions.clone();
        assert_eq!(raised, [Vec3::ZERO, Vec3::X, Vec3::Y + Vec3::Z * 0.25]);
        e.surface_noise.alpha_angle = 90.0;
        e.surface_noise_preview();
        let rotated = e.scene.active().mesh.positions.clone();
        assert!((rotated[1].z - 0.25).abs() < 1e-6);
        assert!(rotated[2].z.abs() < 1e-6);
        e.surface_noise.alpha_angle = 0.0;
        e.surface_noise.alpha_offset.x = 0.5;
        e.surface_noise_preview();
        let preview = e.scene.active().mesh.positions.clone();
        assert_eq!(preview, [Vec3::Z * 0.25, Vec3::X + Vec3::Z * 0.25, Vec3::Y]);
        e.surface_noise_apply();
        assert_eq!(e.scene.active().mesh.positions, preview);
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, original);
        e.redo();
        assert_eq!(e.scene.active().mesh.positions, preview);
        assert_eq!(e.scene.active().mesh.uvs(), uvs);
        assert_eq!(e.scene.active().mesh.uv_pins(), [1]);
    }

    #[test]
    fn uv_procedural_patterns_respect_masks_and_cancel_without_changing_the_piece() {
        let mut e = uv_editor();
        e.scene.active_mut().mesh.mask[1] = 1.0;
        let original = e.scene.active().mesh.positions.clone();
        for pattern in NoisePattern::ALL {
            e.surface_noise.pattern = pattern;
            e.surface_noise_preview();
            let mesh = &e.scene.active().mesh;
            assert_eq!(mesh.positions[1], original[1]);
            let expected = e.surface_noise.options().sample_pattern(Vec3::new(0.25, -0.25, 0.0));
            assert!((mesh.positions[2].z - expected * 0.25).abs() < 1e-6);
        }
        e.surface_noise_close();
        assert_eq!(e.scene.active().mesh.positions, original);
        assert!(e.scene.active_mut().mesh.swap_uvs(&mut vec![]));
        assert!(e.surface_noise_open());
        assert!(!e.surface_noise.use_uvs);
    }

    #[test]
    fn alpha_noise_uses_independent_source_and_reverses_with_invert() {
        let mut e = editor();
        let original = e.scene.active().mesh.positions.clone();
        let brush_alpha = e.alpha;
        assert!(e.surface_noise_open());
        e.surface_noise.scale = 2.0;
        e.surface_noise_set_alpha(Alpha::from_luma("Half white", 2, 2, &[0, 255, 0, 255]));
        let raised = e.scene.active().mesh.positions.clone();
        assert_ne!(raised, original);
        e.surface_noise.alpha_offset.x = 0.35;
        e.surface_noise_preview();
        assert_ne!(e.scene.active().mesh.positions, raised);
        e.surface_noise.alpha_offset.x = 0.0;
        e.surface_noise.invert = true;
        e.surface_noise_preview();
        let inverted = &e.scene.active().mesh.positions;
        for ((&base, &up), &down) in original.iter().zip(&raised).zip(inverted) {
            assert!((up + down).distance(base * 2.0) < 2e-6);
        }
        assert_eq!(e.alpha, brush_alpha);
        e.surface_noise_apply();
        e.undo();
        assert_eq!(e.scene.active().mesh.positions, original);
    }

    #[test]
    fn open_preview_apply_undo() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        assert!(e.surface_noise_open());
        e.surface_noise.strength = 0.5;
        e.surface_noise.scale = 0.4;
        e.surface_noise_preview();
        assert!(e.scene.active().mesh.positions.iter().zip(&before).any(|(a, b)| a.distance(*b) > 1e-4));
        e.surface_noise_apply();
        let applied = e.scene.active().mesh.positions.clone();
        assert!(applied.iter().zip(&before).any(|(a, b)| a.distance(*b) > 1e-4));
        e.undo();
        for (a, b) in e.scene.active().mesh.positions.iter().zip(&before) {
            assert!(a.distance(*b) < 1e-5);
        }
    }

    #[test]
    fn close_without_apply_restores() {
        let mut e = editor();
        let before = e.scene.active().mesh.positions.clone();
        assert!(e.surface_noise_open());
        e.surface_noise.strength = 0.6;
        e.surface_noise_preview();
        e.surface_noise_close();
        for (a, b) in e.scene.active().mesh.positions.iter().zip(&before) {
            assert!(a.distance(*b) < 1e-5);
        }
        assert!(!e.show_surface_noise);
    }

    #[test]
    fn mask_holds_vertices_back() {
        let mut e = editor();
        let originals = e.scene.active().mesh.positions.clone();
        e.scene.active_mut().mesh.mask[0] = 1.0;
        assert!(e.surface_noise_open());
        e.surface_noise.strength = 0.8;
        e.surface_noise.use_mask = true;
        e.surface_noise_preview();
        e.surface_noise_apply();
        let mesh = &e.scene.active().mesh;
        assert!(mesh.positions[0].distance(originals[0]) < 1e-5);
        assert!(mesh.positions.iter().zip(&originals).skip(1).any(|(a, b)| a.distance(*b) > 1e-4));
    }
}
