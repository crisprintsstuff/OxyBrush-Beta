//! Local text input and its background geometry preview.
use crate::editor::Editor;
use egui::DragValue;
use oxy_io::{
    svg::StrokeAlignment,
    text::{self, Alignment, Baseline, Layout, Outline},
};
use oxy_mesh::Mesh;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

const REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileKind {
    Text,
    Font,
}

#[derive(Debug)]
pub(crate) enum InputFile {
    Text(String),
    Font(String, Arc<[u8]>),
}

impl FileKind {
    pub(crate) fn read(self, path: &Path) -> Result<InputFile, String> {
        let result = match self {
            Self::Text => text::read_text(path).map(InputFile::Text),
            Self::Font => text::read_font(path).map(|font| {
                let name = path.file_name().map_or_else(|| "Local font".into(), |name| name.to_string_lossy().into());
                InputFile::Font(name, font.into())
            }),
        };
        result.map_err(|err| err.to_string())
    }
}

#[derive(Clone, Debug, Default)]
enum Typeface {
    #[default]
    Regular,
    SemiBold,
    Local(String, Arc<[u8]>),
}

impl Typeface {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Regular => REGULAR,
            Self::SemiBold => SEMIBOLD,
            Self::Local(_, font) => font,
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Regular => "Inter Regular",
            Self::SemiBold => "Inter SemiBold",
            Self::Local(name, _) => name,
        }
    }
}

#[derive(Clone, Debug)]
struct Settings {
    text: String,
    font: Typeface,
    layout: Layout,
}

#[derive(Debug)]
pub(crate) struct Preview {
    settings: Settings,
    revision: u64,
    shown: Option<(u64, Settings)>,
    job: Option<(u64, mpsc::Receiver<Result<Mesh, String>>)>,
    error: Option<String>,
}

impl Preview {
    pub(crate) fn new() -> Self {
        Self {
            settings: Settings { text: "Text".into(), font: Typeface::Regular, layout: Layout::default() },
            revision: 0,
            shown: None,
            job: None,
            error: None,
        }
    }

    pub(crate) fn is_current(&self) -> bool {
        self.shown.as_ref().is_some_and(|(revision, _)| *revision == self.revision)
    }

    fn schedule(&mut self) {
        if self.job.is_some() || self.is_current() || self.error.is_some() {
            return;
        }
        let settings = self.settings.clone();
        let (send, recv) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send
                .send(text::extrude(&settings.text, settings.font.bytes(), settings.layout).map_err(|e| e.to_string()));
        });
        self.job = Some((self.revision, recv));
    }

    pub(crate) fn poll(&mut self) -> Option<Mesh> {
        self.schedule();
        let (revision, job) = self.job.as_ref()?;
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("Text preview interrupted".into()),
        };
        let revision = *revision;
        self.job = None;
        if revision != self.revision {
            self.schedule();
            return None;
        }
        match result {
            Ok(mesh) => {
                self.shown = Some((revision, self.settings.clone()));
                Some(mesh)
            }
            Err(error) => {
                self.error = Some(error);
                None
            }
        }
    }

    fn changed(&mut self) {
        self.revision += 1;
        self.error = None;
        self.schedule();
    }

    pub(crate) fn accept_file(&mut self, result: Result<InputFile, String>) -> Result<(), String> {
        match result? {
            InputFile::Text(text) => self.settings.text = text,
            InputFile::Font(name, font) => self.settings.font = Typeface::Local(name, font),
        }
        self.changed();
        Ok(())
    }

    pub(crate) fn controls(&mut self, ui: &mut egui::Ui) -> Option<FileKind> {
        let mut file = None;
        let mut changed = ui
            .add(
                egui::TextEdit::multiline(&mut self.settings.text)
                    .id_salt("geometry_source")
                    .desired_width(260.0)
                    .desired_rows(3)
                    .char_limit(text::MAX_TEXT_BYTES),
            )
            .changed();
        ui.horizontal(|ui| {
            if ui.button("Load text…").clicked() {
                file = Some(FileKind::Text);
            }
            egui::ComboBox::from_id_salt("geometry_font").selected_text(self.settings.font.name()).show_ui(ui, |ui| {
                for font in [Typeface::Regular, Typeface::SemiBold] {
                    if ui.selectable_label(self.settings.font.name() == font.name(), font.name()).clicked() {
                        self.settings.font = font;
                        changed = true;
                    }
                }
                if ui.button("Open font…").clicked() {
                    ui.close();
                    file = Some(FileKind::Font);
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label("Alignment");
            for (alignment, label) in
                [(Alignment::Left, "Left"), (Alignment::Center, "Center"), (Alignment::Right, "Right")]
            {
                changed |= ui.selectable_value(&mut self.settings.layout.alignment, alignment, label).changed();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Letter spacing");
            changed |= ui
                .add(DragValue::new(&mut self.settings.layout.spacing).range(-0.25..=2.0).speed(0.01).suffix(" em"))
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label("Shape");
            let outlined = self.settings.layout.outline.is_some();
            if ui.selectable_label(!outlined, "Fill").clicked() && outlined {
                self.settings.layout.outline = None;
                changed = true;
            }
            if ui.selectable_label(outlined, "Outline").clicked() && !outlined {
                self.settings.layout.outline = Some(Outline::default());
                changed = true;
            }
        });
        if let Some(outline) = &mut self.settings.layout.outline {
            ui.horizontal(|ui| {
                ui.label("Stroke width");
                changed |= ui
                    .add(DragValue::new(&mut outline.width_em).range(0.001..=1.0).speed(0.002).suffix(" em"))
                    .changed();
            });
            ui.horizontal(|ui| {
                for alignment in [StrokeAlignment::Inside, StrokeAlignment::Centered, StrokeAlignment::Outside] {
                    changed |= ui
                        .selectable_value(&mut outline.alignment, alignment, crate::svg_ui::alignment_label(alignment))
                        .changed();
                }
            });
        }
        changed |= baseline_controls(ui, &mut self.settings.layout.baseline);
        if changed {
            self.changed();
        }
        if let Some(error) = &self.error {
            ui.label(error);
            if let Some((revision, settings)) = &self.shown
                && ui.button("Keep last preview").clicked()
            {
                self.revision = *revision;
                self.settings = settings.clone();
                self.error = None;
            }
        } else if self.job.is_some() {
            ui.label("Updating text preview…");
        }
        if self.job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        file
    }
}

pub(crate) fn baseline_controls(ui: &mut egui::Ui, baseline: &mut Baseline) -> bool {
    let previous = *baseline;
    ui.horizontal(|ui| {
        ui.label("Path");
        for (choice, label) in [
            (Baseline::Straight, "Straight"),
            (Baseline::Circle { sweep_degrees: 60.0 }, "Circle"),
            (Baseline::Curve { left_height: 0.2, right_height: -0.2 }, "Curve"),
        ] {
            if ui.selectable_label(std::mem::discriminant(baseline) == std::mem::discriminant(&choice), label).clicked()
                && std::mem::discriminant(baseline) != std::mem::discriminant(&choice)
            {
                *baseline = choice;
            }
        }
    });
    match baseline {
        Baseline::Straight => {}
        Baseline::Circle { sweep_degrees } => {
            ui.horizontal(|ui| {
                ui.label("Arc sweep");
                ui.add(DragValue::new(sweep_degrees).range(15.0..=330.0).speed(1.0).suffix("°"));
            });
        }
        Baseline::Curve { left_height, right_height } => {
            ui.horizontal(|ui| {
                ui.label("Curve handles");
                ui.add(DragValue::new(left_height).range(-1.0..=1.0).speed(0.01).prefix("Left "));
                ui.add(DragValue::new(right_height).range(-1.0..=1.0).speed(0.01).prefix("Right "));
            });
        }
    }
    previous != *baseline
}

pub(crate) fn imported(ed: &mut Editor, doc_id: u64, draft_id: u64, result: Result<InputFile, String>) {
    let active = ed.id == doc_id;
    let Some(doc) = ed.documents.iter_mut().find(|doc| doc.id == doc_id) else { return };
    let Some(text) = doc.svg_draft.as_mut().filter(|draft| draft.id == draft_id).and_then(|draft| draft.text.as_mut())
    else {
        return;
    };
    if let Err(error) = text.accept_file(result)
        && active
    {
        ed.status = error;
    }
}
