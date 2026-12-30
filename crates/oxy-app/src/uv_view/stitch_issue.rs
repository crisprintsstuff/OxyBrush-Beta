//! Explain a rejected fit using source indices. Never install the failed UVs.
use super::*;
use uv_edit::{StitchFailure, UvEditError};

pub(super) struct StitchIssue {
    pub target: LayoutTarget,
    pub selection: u64,
    pub failure: StitchFailure,
    pub searched: bool,
}

impl StitchIssue {
    pub fn message(&self) -> String {
        match self.failure.error {
            UvEditError::StitchSelection if !self.failure.faces.is_empty() => {
                "Check the highlighted border. Select one continuous run on one side or both matching sides.".into()
            }
            UvEditError::StitchPins if self.failure.pin.is_some() => {
                "A pinned point would have to move. Try holding its side instead.".into()
            }
            UvEditError::StitchPins if !self.failure.faces.is_empty() => {
                "The pinned fit folds a face. Try a shorter run or hold the other side.".into()
            }
            UvEditError::StitchOverlap if !self.failure.faces.is_empty() => {
                "Other UVs block the moving face. Try the opposite border or make room around the blocker.".into()
            }
            UvEditError::StitchOverlap => {
                "Couldn’t verify a clear fit. Try a shorter run or the opposite border.".into()
            }
            UvEditError::StitchSelfOverlap if !self.failure.faces.is_empty() => {
                "Two faces in the join would overlap. Try a shorter run or the opposite border.".into()
            }
            UvEditError::StitchFold if self.failure.faces.len() == 2 => {
                "The fit would change another seam. Check the highlighted edges and adjust the run.".into()
            }
            UvEditError::StitchFold => "The fit would fold a face. Try a shorter run or the opposite border.".into(),
            _ => self.failure.error.to_string(),
        }
    }

    pub fn controls(&self, ui: &mut Ui, layout: &Layout, editor: &mut EdgeEditor, refit: bool) -> bool {
        if !refit {
            ui.colored_label(OVERLAP_COLOR, self.message());
        }
        ui.horizontal_wrapped(|ui| {
            let mut focus = |label, face: usize, corner: Option<usize>| {
                let Some(&points) = layout.corners.get(face) else { return };
                let visible = layout.visible(face);
                if ui
                    .add_enabled(visible, egui::Button::new(label))
                    .on_disabled_hover_text("Show hidden islands to inspect this location")
                    .clicked()
                {
                    let [a, b, c] = points;
                    editor.frame(corner.map_or([a.min(b).min(c), a.max(b).max(c)], |i| [points[i]; 2]));
                }
            };
            if let Some(pin) = self.failure.pin {
                focus("Show pin", pin as usize / 3, Some(pin as usize % 3));
            }
            let labels = match self.failure.error {
                UvEditError::StitchOverlap => ["Moving face", "Show blocker"],
                _ if self.failure.faces.len() == 1 => ["Show face", ""],
                _ => ["Show face A", "Show face B"],
            };
            for (&face, label) in self.failure.faces.iter().zip(labels) {
                focus(label, face, None);
            }
            ui.button("Dismiss").clicked()
        })
        .inner
    }

    pub fn paint(&self, painter: &egui::Painter, layout: &Layout, view: &edges::UvCanvas) {
        let mark = |p| {
            painter.circle_stroke(p, 8., Stroke::new(4., Color32::BLACK));
            painter.circle_stroke(p, 8., Stroke::new(2., OVERLAP_COLOR));
        };
        if let Some(pin) = self.failure.pin {
            let i = pin as usize;
            if let Some(points) = layout.corners.get(i / 3)
                && layout.visible(i / 3)
            {
                mark(view.screen(points[i % 3]));
            }
        }
        for &face in &self.failure.faces {
            if let Some(points) = layout.corners.get(face)
                && layout.visible(face)
            {
                let [a, b, c] = points.map(|p| view.screen(p));
                painter.add(egui::Shape::convex_polygon(
                    vec![a, b, c],
                    OVERLAP_COLOR.gamma_multiply(0.35),
                    Stroke::new(2., OVERLAP_COLOR),
                ));
                if a.distance(b).max(a.distance(c)) < 14. {
                    mark(a + ((b - a) + (c - a)) / 3.);
                }
            }
        }
    }
}
