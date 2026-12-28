//! Settings per brush (#305): each brush keeps its own falloff, focal
//! shift, spacing, stroke mode, stabilizer, spray, auto smooth, pressure
//! switches, alpha and the rest, as a [`BrushPreset`] (strength and
//! gravity were per brush already). Switching brush puts away the old
//! brush's settings and brings back the new one's. A brush without saved
//! settings starts with its defaults. Size stays shared unless **Size per
//! brush** is on, since most sculptors keep one size across brushes. The
//! pen's calibration (Pen & tablet) is the same for every brush.
//!
//! Brushes can change in many places (shelf, keys, palette, quick menu),
//! so the swap happens in [`Editor::sync_brush_look`], every frame and
//! before a stroke, rather than at each of them.

use crate::editor::Editor;
use oxy_sculpt::{BrushKind, BrushPreset, KelvinGrabMode, PaintJitter, SmoothMode};

impl Editor {
    /// Put away the previous brush's settings and bring back the current
    /// brush's, if the brush changed since the last call.
    pub fn sync_brush_look(&mut self) {
        let now = self.brush_kind;
        if now != BrushKind::Draw {
            self.living.layer_brush = None;
        }
        if self.look_kind == Some(now) {
            return;
        }
        if !self.settings_per_brush {
            self.look_kind = Some(now);
            return;
        }
        let previous = self.look_kind;
        if let Some(old) = previous {
            self.put_away_look(old);
        }
        let look = self.brush_looks.get(&now).cloned().or_else(|| {
            // The initial brush already has live settings from the document.
            previous.map(|_| self.default_brush_look(now))
        });
        if let Some(look) = look {
            self.apply_look(&look);
        }
        self.look_kind = Some(now);
    }

    fn default_brush_look(&self, kind: BrushKind) -> BrushPreset {
        let mut look = BrushPreset::new(kind.label(), kind);
        look.strength = self.strength(kind);
        look.gravity = self.gravity(kind);
        look
    }

    pub(crate) fn reset_current_brush(&mut self) {
        let kind = self.brush_kind;
        let mut defaults = BrushPreset::new(kind.label(), kind);
        let reset_size = self.settings_per_brush && self.size_per_brush;
        if !reset_size {
            defaults.radius_pt = self.brush_radius_pt;
        }
        defaults.pressure_gamma = self.pressure_gamma;
        self.apply_preset(&defaults);
        if reset_size {
            self.brush_radius_world = 0.0;
            self.sync_model_radius();
        }
        self.status = format!("{} brush settings reset", kind.label());
    }

    pub(crate) fn reset_all_brushes(&mut self) {
        self.brush_looks.clear();
        self.look_kind = Some(self.brush_kind);
        let strengths = BrushKind::ALL.map(BrushKind::default_strength);
        for doc in &mut self.documents {
            let defaults = BrushPreset::new(doc.brush_kind.label(), doc.brush_kind);
            doc.apply_brush_controls(&defaults);
            doc.brush_radius_pt = defaults.radius_pt;
            doc.brush_radius_world = 0.0;
            doc.strengths = strengths;
            doc.gravities.fill(0.0);
            doc.alpha = None;
        }
        self.sync_model_radius();
        self.status = "All brush settings reset".into();
    }

    /// Keep the settings in effect as brush `kind`'s.
    pub(crate) fn put_away_look(&mut self, kind: oxy_sculpt::BrushKind) {
        if self.settings_per_brush {
            let mut look = self.capture_preset(kind.label());
            look.kind = kind;
            look.strength = self.strength(kind);
            look.gravity = self.gravity(kind);
            look.accumulate = self.brush_accumulates(kind);
            look.kelvin_grab_mode = self.kelvin_grab_mode(kind);
            look.smooth_mode = self.smooth_mode(kind);
            look.also_paint = self.brush_also_paints(kind);
            look.rgb_strength = self.brush_rgb_override(kind);
            look.paint_jitter = self.paint_jitter(kind);
            look.pressure_curves = self.brush_pressure_overrides(kind);
            self.brush_looks.insert(kind, look);
        }
    }

    pub(crate) fn brush_accumulates(&self, kind: BrushKind) -> bool {
        self.brush_looks.get(&kind).map_or(kind.default_accumulate(), |look| look.accumulate)
    }

    pub(crate) fn set_brush_accumulate(&mut self, accumulate: bool) {
        let kind = self.brush_kind;
        let current = self.capture_preset(kind.label());
        self.brush_looks.entry(kind).or_insert(current).accumulate = accumulate;
    }

    pub(crate) fn kelvin_grab_mode(&self, kind: BrushKind) -> KelvinGrabMode {
        if kind == BrushKind::KelvinGrab {
            self.brush_looks.get(&kind).map_or(KelvinGrabMode::Adaptive, |look| look.kelvin_grab_mode)
        } else {
            KelvinGrabMode::Adaptive
        }
    }

    pub(crate) fn set_kelvin_grab_mode(&mut self, mode: KelvinGrabMode) {
        let kind = BrushKind::KelvinGrab;
        let current = self.capture_preset(kind.label());
        self.brush_looks.entry(kind).or_insert(current).kelvin_grab_mode = mode;
    }

    pub(crate) fn smooth_mode(&self, kind: BrushKind) -> SmoothMode {
        if kind == BrushKind::Smooth {
            self.brush_looks.get(&kind).map_or(SmoothMode::Standard, |look| look.smooth_mode)
        } else {
            SmoothMode::Standard
        }
    }

    pub(crate) fn set_smooth_mode(&mut self, mode: SmoothMode) {
        let kind = BrushKind::Smooth;
        let current = self.capture_preset(kind.label());
        self.brush_looks.entry(kind).or_insert(current).smooth_mode = mode;
    }

    pub(crate) fn brush_also_paints(&self, kind: BrushKind) -> bool {
        kind.supports_also_paint() && self.brush_looks.get(&kind).is_some_and(|look| look.also_paint)
    }

    pub(crate) fn set_brush_also_paint(&mut self, also_paint: bool) {
        let kind = self.brush_kind;
        if !kind.supports_also_paint() {
            return;
        }
        let current = self.capture_preset(kind.label());
        let initial = self.strength(kind);
        let look = self.brush_looks.entry(kind).or_insert(current);
        look.also_paint = also_paint;
        if also_paint {
            look.rgb_strength.get_or_insert(initial);
        }
    }

    pub(crate) fn brush_rgb_override(&self, kind: BrushKind) -> Option<f32> {
        self.brush_looks
            .get(&kind)
            .and_then(|look| look.rgb_strength.or_else(|| look.also_paint.then_some(look.strength)))
    }

    pub(crate) fn brush_rgb_strength(&self, kind: BrushKind) -> f32 {
        self.brush_rgb_override(kind).unwrap_or_else(|| kind.default_strength())
    }

    pub(crate) fn set_brush_rgb_strength(&mut self, strength: f32) {
        let kind = self.brush_kind;
        let current = self.capture_preset(kind.label());
        self.brush_looks.entry(kind).or_insert(current).rgb_strength = Some(strength.clamp(0.0, 1.0));
    }

    pub(crate) fn paint_jitter(&self, kind: BrushKind) -> PaintJitter {
        // Color Jitter lives on the Paint brush look; Also paint reuses it.
        if kind == BrushKind::Paint || self.brush_also_paints(kind) {
            self.brush_looks.get(&BrushKind::Paint).map_or_else(PaintJitter::default, |look| look.paint_jitter)
        } else {
            PaintJitter::default()
        }
    }

    pub(crate) fn set_paint_jitter(&mut self, jitter: PaintJitter) {
        let kind = BrushKind::Paint;
        let look =
            if self.brush_kind == kind { self.capture_preset(kind.label()) } else { self.default_brush_look(kind) };
        self.brush_looks.entry(kind).or_insert(look).paint_jitter = jitter;
    }

    pub(crate) fn brush_pressure_overrides(&self, kind: BrushKind) -> [Option<[f32; 4]>; 2] {
        self.brush_looks.get(&kind).map_or([None; 2], |look| look.pressure_curves)
    }

    pub(crate) fn set_brush_pressure_curve(&mut self, index: usize, shape: Option<[f32; 4]>) {
        let kind = self.brush_kind;
        if !self.brush_looks.contains_key(&kind) {
            self.brush_looks.insert(kind, self.capture_preset(kind.label()));
        }
        self.brush_looks.get_mut(&kind).expect("brush look exists").pressure_curves[index] = shape;
    }

    /// A brush's own settings, without changing the brush, the status line
    /// or the pen calibration; the size only with Size per brush.
    pub(crate) fn apply_look(&mut self, p: &BrushPreset) {
        let k = self.brush_kind;
        if self.size_per_brush {
            self.brush_radius_pt = p.radius_pt;
        }
        // The per-brush strengths array already holds the live value.
        *self.gravity_mut(k) = p.gravity;
        self.apply_brush_controls(p);
        if k.supports_also_paint() {
            if let Some(look) = self.brush_looks.get_mut(&k) {
                look.also_paint = p.also_paint;
                look.rgb_strength = p.rgb_strength;
            } else {
                let mut look = p.clone();
                look.kind = k;
                self.brush_looks.insert(k, look);
            }
        }
        // An alpha this project hasn't loaded leaves the brush without one.
        self.alpha =
            p.alpha.as_ref().and_then(|name| self.alphas.iter().position(|a| a.name.eq_ignore_ascii_case(name)));
    }

    /// The other brushes' settings, for saving (the current brush's are
    /// saved as the last brush), in brush order so the file doesn't churn.
    pub(crate) fn brush_looks_to_save(&self) -> Vec<BrushPreset> {
        let mut looks: Vec<BrushPreset> =
            self.brush_looks.values().filter(|l| l.kind != self.brush_kind).cloned().collect();
        let order = |k| oxy_sculpt::BrushKind::ALL.iter().position(|&x| x == k).unwrap_or(usize::MAX);
        looks.sort_by_key(|l| order(l.kind));
        looks
    }
}

#[cfg(test)]
mod tests {
    use crate::editor::{Editor, StrokeMode};
    use oxy_sculpt::{BrushKind, Falloff};

    #[test]
    fn brush_switches_do_not_restore_stale_strengths() {
        let mut ed = Editor::default();
        ed.remember_brushes = true;
        ed.settings_per_brush = true;
        // Store both initial looks, then edit their independently stored strengths.
        for kind in [BrushKind::Draw, BrushKind::Clay] {
            ed.brush_kind = kind;
            ed.sync_brush_look();
            ed.put_away_look(kind);
            *ed.strength_mut(kind) = 1.0;
        }

        let settings = crate::settings::Settings::from_text(&ed.settings().to_text());
        let mut reopened = Editor::default();
        reopened.apply_settings(&settings);
        for editor in [&mut ed, &mut reopened] {
            for kind in [BrushKind::Draw, BrushKind::Clay].into_iter().cycle().take(12) {
                editor.brush_kind = kind;
                editor.sync_brush_look();
                assert_eq!(editor.strength(kind), 1.0);
            }
        }
    }

    #[test]
    fn accumulate_defaults_match_the_brush_and_buildup_preset() {
        let mut editor = Editor::default();
        for kind in [BrushKind::Draw, BrushKind::Clay, BrushKind::Inflate, BrushKind::ClayStrips] {
            assert!(editor.brush_accumulates(kind), "{} should accumulate by default", kind.label());
        }
        editor.brush_kind = BrushKind::ClayStrips;
        editor.set_brush_accumulate(false);
        assert!(!editor.brush_accumulates(BrushKind::ClayStrips));
        let buildup =
            oxy_sculpt::preset::starter_presets().into_iter().find(|p| p.name == "Soft clay buildup").unwrap();
        editor.apply_preset(&buildup);
        assert!(editor.brush_accumulates(BrushKind::Clay));
        // Soft clay buildup only changes Clay; Draw keeps its own look (still on by default).
        assert!(editor.brush_accumulates(BrushKind::Draw));
    }

    #[test]
    fn accumulate_is_per_brush_and_round_trips_when_settings_are_shared() {
        let mut editor = Editor::default();
        editor.remember_brushes = true;
        editor.settings_per_brush = false;
        editor.brush_kind = BrushKind::Draw;
        editor.set_brush_accumulate(false);
        editor.brush_kind = BrushKind::ClayStrips;
        editor.set_brush_accumulate(false);
        editor.brush_kind = BrushKind::Clay;
        editor.sync_brush_look();
        let settings = crate::settings::Settings::from_text(&editor.settings().to_text());
        let mut loaded = Editor::default();
        loaded.apply_settings(&settings);
        assert!(!loaded.brush_accumulates(BrushKind::Draw));
        assert!(!loaded.brush_accumulates(BrushKind::ClayStrips));
        // Clay never had an override written; default Accumulate on.
        assert!(loaded.brush_accumulates(BrushKind::Clay));
        loaded.apply_preset(&oxy_sculpt::BrushPreset::from_text("brush = clay").unwrap());
        assert!(loaded.brush_accumulates(BrushKind::Clay));
    }

    #[test]
    fn rgb_strength_is_independent_per_brush_and_round_trips() {
        let mut e = Editor::default();
        e.remember_brushes = true;
        for (kind, rgb) in [(BrushKind::Draw, 0.2), (BrushKind::Clay, 0.8)] {
            e.brush_kind = kind;
            e.sync_brush_look();
            e.set_brush_also_paint(true);
            e.set_brush_rgb_strength(rgb);
            *e.strength_mut(kind) = 0.4;
        }
        let settings = crate::settings::Settings::from_text(&e.settings().to_text());
        let mut loaded = Editor::default();
        loaded.apply_settings(&settings);
        for (kind, rgb) in [(BrushKind::Draw, 0.2), (BrushKind::Clay, 0.8)] {
            loaded.brush_kind = kind;
            loaded.sync_brush_look();
            assert_eq!(loaded.brush_rgb_strength(kind), rgb);
            assert_eq!(loaded.strength(kind), 0.4);
            let preset = loaded.capture_preset("Colored sculpt");
            assert_eq!(oxy_sculpt::BrushPreset::from_code(&preset.to_code()).unwrap().rgb_strength, Some(rgb));
        }

        let legacy = oxy_sculpt::BrushPreset::from_text(
            "brush = clay
strength = 0.65
also_paint = true",
        )
        .unwrap();
        loaded.apply_preset(&legacy);
        *loaded.strength_mut(BrushKind::Clay) = 0.1;
        assert_eq!(loaded.brush_rgb_strength(BrushKind::Clay), 0.65);
    }

    #[test]
    fn each_brush_keeps_its_own_settings_and_alpha() {
        let mut e = Editor::default();
        e.brush_kind = BrushKind::Clay;
        e.sync_brush_look();
        e.falloff = Falloff::Sharp;
        e.spacing = 0.05;
        e.stroke_mode = StrokeMode::Line;
        e.alpha = Some(1.min(e.alphas.len().saturating_sub(1)));
        let clay_alpha = e.alpha;
        e.brush_radius_pt = 30.0;

        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        assert_eq!(e.falloff, Falloff::Smooth);
        assert_eq!(e.alpha, None);
        e.falloff = Falloff::Linear;
        e.spacing = 0.3;
        e.stroke_mode = StrokeMode::Freehand;
        e.alpha = None;
        e.brush_radius_pt = 80.0;

        e.brush_kind = BrushKind::Clay;
        e.sync_brush_look();
        assert_eq!((e.falloff, e.spacing, e.stroke_mode), (Falloff::Sharp, 0.05, StrokeMode::Line));
        assert_eq!(e.alpha, clay_alpha, "the alpha is the brush's too");
        assert_eq!(e.brush_radius_pt, 80.0, "size is shared unless Size per brush is on");

        e.size_per_brush = true;
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        assert_eq!((e.falloff, e.spacing, e.alpha), (Falloff::Linear, 0.3, None));
        e.brush_radius_pt = 20.0;
        e.brush_kind = BrushKind::Clay;
        e.sync_brush_look();
        assert_eq!(e.brush_radius_pt, 80.0, "Clay's own size, put away when leaving it");

        // With Settings per brush off, nothing changes on a switch.
        e.settings_per_brush = false;
        e.falloff = Falloff::Smooth;
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        assert_eq!(e.falloff, Falloff::Smooth);
    }

    #[test]
    fn a_preset_becomes_its_brush_settings_and_the_old_brush_keeps_its_own() {
        let mut e = Editor::default();
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        e.falloff = Falloff::Sharp;
        let mut p = oxy_sculpt::BrushPreset::new("Soft clay", BrushKind::Clay);
        p.falloff = Falloff::Linear;
        e.apply_preset(&p);
        e.sync_brush_look();
        assert_eq!((e.brush_kind, e.falloff), (BrushKind::Clay, Falloff::Linear));
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        assert_eq!(e.falloff, Falloff::Sharp, "Draw kept its own");
    }

    #[test]
    fn brush_settings_are_saved_and_read_back() {
        use crate::settings::Settings;
        let mut e = Editor::default();
        e.remember_brushes = true;
        e.brush_kind = BrushKind::Clay;
        e.sync_brush_look();
        e.falloff = Falloff::Sharp;
        e.brush_kind = BrushKind::Draw;
        e.sync_brush_look();
        e.falloff = Falloff::Linear;
        let text = e.settings().to_text();
        let mut back = Editor::default();
        back.apply_settings(&Settings::from_text(&text));
        assert_eq!((back.brush_kind, back.falloff), (BrushKind::Draw, Falloff::Linear));
        back.brush_kind = BrushKind::Clay;
        back.sync_brush_look();
        assert_eq!(back.falloff, Falloff::Sharp);
    }
}
