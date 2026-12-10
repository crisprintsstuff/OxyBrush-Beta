//! Editing preview state for fur effects. The scene keeps the original coat
//! until Apply, including when a project is saved while a preview is open.

use super::{Coat, Editor, GroomTarget, Piece, Step, versions};
use oxy_mesh::fur::{BRAID_SPACING, LockStyle, TWIST_TURNS};
use std::sync::Arc;

#[derive(Clone, Copy)]
enum Controls {
    Twist { turns: f32, reverse: bool },
    Braid { lead: u32, partners: [Option<u32>; 2], spacing: f32, tightness: f32 },
}

impl Controls {
    fn from_style(style: LockStyle) -> Self {
        match style {
            LockStyle::Twist { turns, .. } => Self::Twist { turns: turns.abs(), reverse: turns < 0.0 },
            LockStyle::Braid { anchors: [lead, a, b], spacing, tightness } => {
                Self::Braid { lead, partners: [Some(a), Some(b)], spacing, tightness }
            }
        }
    }

    fn effect(self, anchor: u32) -> Option<LockStyle> {
        Some(match self {
            Self::Twist { turns, reverse } => LockStyle::Twist { anchor, turns: if reverse { -turns } else { turns } },
            Self::Braid { lead, partners: [a, b], spacing, tightness } => {
                LockStyle::Braid { anchors: [lead, a?, b?], spacing, tightness }
            }
        })
    }

    fn label(self) -> &'static str {
        match self {
            Self::Twist { .. } => "Twist fur lock",
            Self::Braid { .. } => "Braid fur locks",
        }
    }
}

pub(super) struct Draft {
    anchor: u32,
    original: Arc<Coat>,
    controls: Controls,
    preview: Option<Arc<Coat>>,
    mesh_version: [u64; 3],
    message: Option<&'static str>,
}

impl Draft {
    fn matches(&self, piece: &Piece) -> bool {
        piece.fur.as_ref().is_some_and(|coat| Arc::ptr_eq(coat, &self.original))
    }

    fn prepare(&mut self, piece: &Piece) {
        self.preview = None;
        self.mesh_version = versions(&piece.mesh);
        self.message = match self.effect_preview(piece) {
            Ok(preview) => {
                self.preview = Some(preview);
                None
            }
            Err(message) => Some(message),
        };
    }

    fn effect_preview(&self, piece: &Piece) -> Result<Arc<Coat>, &'static str> {
        if !self.matches(piece) {
            return Err("The coat changed. Reopen the effect to edit it.");
        }
        let Some(style) = self.controls.effect(self.anchor) else { return Err("Choose two other locks to braid.") };
        if let LockStyle::Braid { anchors, .. } = style
            && !self.original.can_braid(&piece.mesh, anchors)
        {
            return Err("Choose three visible locks closer together, or lengthen the coat.");
        }
        if self.original.style_at(self.anchor) == Some(style) {
            return Ok(Arc::clone(&self.original));
        }
        let mut coat = (*self.original).clone();
        if !coat.set_lock_style(self.anchor, style) {
            return Err("Choose locks that are available for this effect.");
        }
        let profiles = coat.style_profiles(&piece.mesh);
        let visible = style.anchors().iter().all(|anchor| {
            coat.locks
                .iter()
                .position(|lock| lock.anchor == *anchor)
                .and_then(|index| profiles[index].as_ref())
                .is_some()
        });
        if !visible {
            return Err("Show the lock roots before editing their effect.");
        }
        Ok(Arc::new(coat))
    }
}

impl Editor {
    pub(crate) fn open_fur_style(&mut self, braid: bool) {
        self.pointer_up();
        if !self.fur_comb_active() || self.job_blocks_active() {
            return;
        }
        let doc = &mut self.documents[self.active_document];
        let Some(mode) = &mut doc.fur_comb else { return };
        let GroomTarget::Lock(index) = mode.target else { return };
        let piece = doc.scene.active();
        let Some(original) = piece.fur.clone() else { return };
        let Some(lock) = original.locks.get(index) else { return };
        let anchor = lock.anchor;
        let controls = if let Some(style) = original.style_at(anchor) {
            Controls::from_style(style)
        } else if braid {
            Controls::Braid { lead: anchor, partners: [None, None], spacing: 0.22, tightness: 0.5 }
        } else {
            Controls::Twist { turns: 1.0, reverse: false }
        };
        let mut draft =
            Draft { anchor, original, controls, preview: None, mesh_version: versions(&piece.mesh), message: None };
        draft.prepare(piece);
        mode.lock_point = None;
        mode.style = Some(draft);
        self.status = "Preview the fur effect, then Apply or Cancel".into();
    }

    pub(crate) fn fur_style_preview(&self) -> Option<(u64, Arc<Coat>)> {
        let draft = self.fur_comb.as_ref()?.style.as_ref()?;
        if !self.fur_comb_active() {
            return None;
        }
        let piece = self.scene.try_active()?;
        if !draft.matches(piece) || draft.mesh_version != versions(&piece.mesh) {
            return None;
        }
        Some((piece.id, Arc::clone(draft.preview.as_ref()?)))
    }

    pub(crate) fn apply_fur_style(&mut self) {
        let Some((id, preview)) = self.fur_style_preview() else { return };
        let Some(mode) = &mut self.fur_comb else { return };
        let Some(draft) = mode.style.take() else { return };
        if Arc::ptr_eq(&draft.original, &preview) {
            return;
        }
        let label = draft.controls.label();
        self.scene.active_mut().fur = Some(preview);
        self.history.record(label, Step::Fur { piece: id, previous: Some(draft.original) });
        self.status = label.into();
    }

    pub(crate) fn cancel_fur_style(&mut self) {
        if let Some(mode) = &mut self.fur_comb
            && mode.style.take().is_some()
        {
            self.status = "Fur effect preview discarded".into();
        }
    }

    fn remove_fur_style(&mut self, index: usize) {
        self.pointer_up();
        let piece = self.scene.active_mut();
        let Some(previous) = piece.fur.as_ref().cloned() else { return };
        let Some(lock) = previous.locks.get(index) else { return };
        let mut coat = (*previous).clone();
        if !coat.remove_lock_style(lock.anchor) {
            return;
        }
        piece.fur = Some(Arc::new(coat));
        let id = piece.id;
        self.history.record("Remove fur effect", Step::Fur { piece: id, previous: Some(previous) });
        self.status = "Removed fur effect".into();
    }
}

pub(super) fn controls(ui: &mut egui::Ui, ed: &mut Editor, index: usize, coat: &Coat) {
    let Some(lock) = coat.locks.get(index) else { return };
    let style = coat.style_at(lock.anchor);
    let editing = ed.fur_comb.as_ref().is_some_and(|mode| mode.style.is_some());
    if !editing {
        ui.horizontal_wrapped(|ui| {
            if let Some(style) = style {
                let label = match style {
                    LockStyle::Twist { .. } => "Edit Twist",
                    LockStyle::Braid { .. } => "Edit Braid",
                };
                if ui.button(label).clicked() {
                    ed.open_fur_style(false);
                }
                if ui.button("Remove effect").clicked() {
                    ed.remove_fur_style(index);
                }
            } else {
                if ui.button("Twist").clicked() {
                    ed.open_fur_style(false);
                }
                let free = coat.locks.iter().filter(|lock| coat.style_at(lock.anchor).is_none()).count();
                if ui
                    .add_enabled(free >= 3, egui::Button::new("Braid"))
                    .on_disabled_hover_text("Create three locks without effects to braid them.")
                    .clicked()
                {
                    ed.open_fur_style(true);
                }
            }
        });
        return;
    }
    let doc = &mut ed.documents[ed.active_document];
    let piece = doc.scene.active();
    let Some(draft) = doc.fur_comb.as_mut().and_then(|mode| mode.style.as_mut()) else { return };
    let mut changed = match &mut draft.controls {
        Controls::Twist { turns, reverse } => {
            ui.strong("Twist");
            ui.add(egui::Slider::new(turns, TWIST_TURNS).text("Turns")).changed()
                | ui.checkbox(reverse, "Reverse direction").changed()
        }
        Controls::Braid { lead, partners, spacing, tightness } => {
            ui.strong("Braid");
            let mut changed = false;
            if style.is_none() {
                for slot in 0..partners.len() {
                    let old = partners[slot];
                    let other = partners[1 - slot];
                    egui::ComboBox::from_id_salt(("fur_braid_partner", slot))
                        .selected_text(
                            old.map_or_else(|| format!("Choose lock {}", slot + 2), |anchor| lock_label(coat, anchor)),
                        )
                        .show_ui(ui, |ui| {
                            for lock in &*coat.locks {
                                if lock.anchor != *lead
                                    && other != Some(lock.anchor)
                                    && coat.style_at(lock.anchor).is_none()
                                {
                                    ui.selectable_value(
                                        &mut partners[slot],
                                        Some(lock.anchor),
                                        lock_label(coat, lock.anchor),
                                    );
                                }
                            }
                        });
                    changed |= old != partners[slot];
                }
            } else if let [Some(a), Some(b)] = *partners {
                ui.small(format!("{} · {} · {}", lock_label(coat, *lead), lock_label(coat, a), lock_label(coat, b)));
            }
            changed |= ui
                .add(egui::Slider::new(spacing, BRAID_SPACING).text("Crossing spacing"))
                .on_hover_text("Fraction of the coat length between crossings.")
                .changed();
            changed |= ui.add(egui::Slider::new(tightness, 0.0..=1.0).text("Tightness")).changed();
            changed
        }
    };
    changed |= draft.mesh_version != versions(&piece.mesh);
    if changed || !draft.matches(piece) {
        draft.prepare(piece);
    }
    if let Some(message) = draft.message {
        ui.small(message);
    }
    let can_apply = draft.preview.as_ref().is_some_and(|coat| !Arc::ptr_eq(coat, &draft.original));
    ui.horizontal(|ui| {
        if ui.add_enabled(can_apply, egui::Button::new("Apply")).clicked() {
            ed.apply_fur_style();
        }
        if ui.button("Cancel").clicked() {
            ed.cancel_fur_style();
        }
    });
}

fn lock_label(coat: &Coat, anchor: u32) -> String {
    coat.locks
        .iter()
        .position(|lock| lock.anchor == anchor)
        .map_or_else(|| "Missing lock".into(), |index| format!("Lock {}", index + 1))
}
