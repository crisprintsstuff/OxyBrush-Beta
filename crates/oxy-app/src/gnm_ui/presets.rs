//! Per-template local libraries and the shared preset picker.
mod poses;
use oxy_io::gnm::Channel;
pub(super) use poses::PosePanel;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    hash::{BuildHasher, RandomState},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

const MAX_ENTRIES: usize = 64;
const MAX_NAME: usize = 40;
const MAX_BYTES: usize = 512 * 1024;

trait Entry: Clone + PartialEq + Serialize + serde::de::DeserializeOwned {
    type Context: ?Sized;
    fn valid(&self, context: &Self::Context) -> bool;
    fn label(&self, name: &str) -> String {
        name.to_owned()
    }
}

impl Entry for Vec<f32> {
    type Context = [Channel];
    fn valid(&self, channels: &[Channel]) -> bool {
        self.len() == channels.len() && self.iter().zip(channels).all(|(v, c)| c.range.contains(v))
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Library<T> {
    version: u8,
    archive: [u8; 32],
    page: String,
    entries: BTreeMap<String, T>,
}

impl<T: Entry> Library<T> {
    fn validate(&self, archive: [u8; 32], page: &str, context: &T::Context) -> Result<(), String> {
        if self.version != 1 || self.archive != archive || self.page != page {
            return Err("Preset library does not match this template and page.".into());
        }
        if self.entries.len() > MAX_ENTRIES {
            return Err(format!("This page can hold up to {MAX_ENTRIES} presets."));
        }
        for (name, values) in &self.entries {
            if name.is_empty()
                || name.trim() != name
                || name.chars().count() > MAX_NAME
                || name.chars().any(char::is_control)
            {
                return Err("Invalid preset name.".into());
            }
            if !values.valid(context) {
                return Err("Invalid preset controls.".into());
            }
        }
        Ok(())
    }
}

struct Store {
    path: PathBuf,
    archive: [u8; 32],
    page: &'static str,
}

impl Store {
    fn new(root: &Path, archive: [u8; 32], page: &'static str) -> Self {
        let digest = format!("{:x}", sha2::digest::Output::<sha2::Sha256>::from(archive));
        let path = root.join("gnm-presets").join(format!("{digest}-{page}.json"));
        Self { path, archive, page }
    }

    fn read<T: Entry>(&self, context: &T::Context) -> Result<Library<T>, String> {
        let file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Library {
                    version: 1,
                    archive: self.archive,
                    page: self.page.into(),
                    entries: BTreeMap::new(),
                });
            }
            Err(e) => return Err(e.to_string()),
        };
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("Preset library is too large.".into());
        }
        let library: Library<T> = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        library.validate(self.archive, self.page, context)?;
        Ok(library)
    }

    fn change<T: Entry>(
        &self,
        context: &T::Context,
        current: &mut Library<T>,
        name: &str,
        save: Option<T>,
    ) -> Result<(), String> {
        // Another document may have saved a preset since this preview opened.
        let mut next = self.read::<T>(context)?;
        if next != *current {
            *current = next;
            return Err("Presets changed. Review the refreshed list and try again.".into());
        }
        if let Some(values) = save {
            if next.entries.contains_key(name) {
                return Err("Choose a new preset name.".into());
            }
            next.entries.insert(name.into(), values);
        } else {
            next.entries.remove(name);
        }
        next.validate(self.archive, self.page, context)?;
        let bytes = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("Preset library is too large.".into());
        }
        std::fs::create_dir_all(self.path.parent().unwrap()).map_err(|e| e.to_string())?;
        oxy_io::write_atomic(&self.path, &bytes).map_err(|e| e.to_string())?;
        *current = next;
        Ok(())
    }
}

struct Blend {
    original: Vec<f32>,
    target: Vec<f32>,
    amount: f32,
}

impl Blend {
    fn mix(&self, values: &mut [f32]) {
        // Always interpolate the same endpoints, even when scrubbing backwards.
        let t = self.amount / 100.;
        for ((value, &from), &to) in values.iter_mut().zip(&self.original).zip(&self.target) {
            *value = if t == 0. || from == to {
                from
            } else if t == 1. {
                to
            } else {
                (from + (to - from) * t).clamp(from.min(to), from.max(to))
            };
        }
    }
}

fn variation(channels: &[Channel], values: &[f32]) -> Vec<f32> {
    // Moving every basis at once overwhelms the face. Pick up to eight
    // different controls and perturb each by at most 15% of its span.
    let random = RandomState::new();
    let mut indices: Vec<_> = (0..channels.len()).collect();
    let mut target = values.to_vec();
    for i in 0..indices.len().min(8) {
        let bits = random.hash_one(i);
        let j = i + bits as usize % (indices.len() - i);
        indices.swap(i, j);
        let index = indices[i];
        let range = &channels[index].range;
        let (lo, hi) = (*range.start(), *range.end());
        let delta = (hi - lo) * (0.04 + 0.11 * (bits >> 32) as f32 / u32::MAX as f32);
        let v = values[index];
        let increase = v - delta < lo || (v + delta <= hi && bits & (1 << 31) != 0);
        target[index] = if increase { v + delta } else { v - delta }.clamp(lo, hi);
    }
    target
}

struct Picker<T> {
    storage: Result<(Store, Library<T>), String>,
    selected: String,
    name: String,
    deleting: bool,
    error: Option<String>,
}

impl<T: Entry> Picker<T> {
    fn new(root: Option<&Path>, archive: [u8; 32], page: &'static str, context: &T::Context) -> Self {
        // Read alongside the template on the loading worker. A bad preset
        // library must never prevent a model from opening or being edited.
        let storage = root.ok_or_else(|| "Local preset storage is unavailable.".to_owned()).and_then(|root| {
            let store = Store::new(root, archive, page);
            let library = store.read(context)?;
            Ok((store, library))
        });
        Self { storage, selected: String::new(), name: String::new(), deleting: false, error: None }
    }

    fn show(&mut self, ui: &mut egui::Ui, context: &T::Context, capture: impl FnOnce() -> T, hint: &str) -> Option<T> {
        let mut load = None;
        match &mut self.storage {
            Err(e) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("Cannot read presets. {e}"));
            }
            Ok((store, library)) => {
                let mut change = None;
                if !library.entries.is_empty() {
                    if !library.entries.contains_key(&self.selected) {
                        self.selected = library.entries.keys().next().unwrap().clone();
                        self.deleting = false;
                    }
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("preset")
                            .width(144.)
                            .truncate()
                            .selected_text(library.entries[&self.selected].label(&self.selected))
                            .show_ui(ui, |ui| {
                                for (name, entry) in &library.entries {
                                    if ui
                                        .selectable_value(&mut self.selected, name.clone(), entry.label(name))
                                        .changed()
                                    {
                                        self.deleting = false;
                                    }
                                }
                            });
                        if self.deleting {
                            if ui.button("Confirm").on_hover_text("Delete this preset").clicked() {
                                change = Some((self.selected.clone(), None));
                            }
                            if ui.button("Keep").clicked() {
                                self.deleting = false;
                            }
                        } else {
                            if ui.button("Load").clicked() {
                                load = Some(library.entries[&self.selected].clone());
                            }
                            if ui.button("Delete…").clicked() {
                                self.deleting = true;
                            }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.name)
                            .char_limit(MAX_NAME)
                            .desired_width(136.)
                            .hint_text("New preset name"),
                    );
                    let name = self.name.trim();
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let save =
                        ui.add_enabled(!name.is_empty(), egui::Button::new("Save")).on_hover_text(hint).clicked();
                    if (save || enter) && !name.is_empty() {
                        change = Some((name.to_owned(), Some(capture())));
                    }
                });
                if let Some((name, save)) = change {
                    self.deleting = false;
                    let saving = save.is_some();
                    self.error = store.change(context, library, &name, save).err();
                    if self.error.is_none() && saving {
                        self.selected = name;
                        self.name.clear();
                    }
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
        }
        load
    }
}

pub(super) struct Panel {
    picker: Picker<Vec<f32>>,
    blend: Option<Blend>,
}

impl Panel {
    fn preview(&mut self, values: &mut [f32], target: Vec<f32>) {
        let blend = Blend { original: values.to_vec(), target, amount: 100. };
        blend.mix(values);
        self.blend = Some(blend);
    }

    pub(super) fn end_blend(&mut self) {
        self.blend = None;
    }

    pub(super) fn new(root: Option<&Path>, archive: [u8; 32], page: &'static str, channels: &[Channel]) -> Self {
        Self { picker: Picker::new(root, archive, page, channels), blend: None }
    }

    #[cfg(test)]
    pub(super) fn test_name(&mut self, name: &str) {
        self.picker.name = name.into();
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, channels: &[Channel], values: &mut [f32]) {
        let load =
            self.picker.show(ui, channels, || values.to_vec(), "Save all controls on this page, including hidden ones");
        if let Some(target) = load {
            self.preview(values, target);
        }
        ui.horizontal(|ui| {
            if ui.button("Randomize").on_hover_text("Vary up to eight controls on this page").clicked() {
                self.preview(values, variation(channels, values));
            }
            if let Some(blend) = &mut self.blend {
                ui.spacing_mut().slider_width = 90.;
                if ui.add(egui::Slider::new(&mut blend.amount, 0.0..=100.).text("Blend").suffix("%")).changed() {
                    blend.mix(values);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnm_blend_scrubs_without_drift_and_restores_exact_endpoints() {
        let mut values = [1., -2., 0.1];
        let mut blend = Blend { original: values.to_vec(), target: vec![-1., 2., 0.3], amount: 25. };
        for _ in 0..20 {
            blend.mix(&mut values);
            assert_eq!(values[0..2], [0.5, -1.]);
            blend.amount = 100.;
            blend.mix(&mut values);
            assert_eq!(values.as_slice(), blend.target);
            blend.amount = 0.;
            blend.mix(&mut values);
            assert_eq!(values.as_slice(), blend.original);
            blend.amount = 25.;
        }
    }

    #[test]
    fn gnm_library_protects_existing_presets_and_rejects_incompatible_data() {
        let shape =
            oxy_io::gnm::Shape::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxy-io/tests/data/gnm_card.npz"))
                .unwrap();
        let channels = &shape.channels()[..shape.identity_count()];
        let dir = std::env::temp_dir().join(format!("oxy-gnm-library-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::new(&dir, [1; 32], "identity");
        let mut a = store.read::<Vec<f32>>(channels).unwrap();
        let mut b = store.read::<Vec<f32>>(channels).unwrap();
        let values = [0.12345679, -3.];
        store.change(channels, &mut a, "One", Some(values.to_vec())).unwrap();
        assert!(store.change(channels, &mut b, "Two", Some(values.to_vec())).is_err());
        assert_eq!(b.entries["One"], values);
        store.change(channels, &mut b, "Two", Some(values.to_vec())).unwrap();
        assert!(store.change(channels, &mut b, "One", Some(vec![1., 1.])).is_err());
        for invalid in [&[0.][..], &[0., 3.1], &[f32::NAN, 0.]] {
            assert!(store.change(channels, &mut b, "Bad", Some(invalid.to_vec())).is_err());
        }
        assert_eq!(store.read::<Vec<f32>>(channels).unwrap().entries.len(), 2);
        store.change(channels, &mut b, "Two", None).unwrap();
        assert_eq!(store.read::<Vec<f32>>(channels).unwrap().entries, a.entries);
        for other in [Store::new(&dir, [2; 32], "identity"), Store::new(&dir, [1; 32], "expression")] {
            assert!(other.read::<Vec<f32>>(channels).unwrap().entries.is_empty());
            std::fs::copy(&store.path, &other.path).unwrap();
            assert!(other.read::<Vec<f32>>(channels).is_err());
        }
        std::fs::write(&store.path, b"broken").unwrap();
        assert!(store.change(channels, &mut a, "One", None).is_err());
        assert_eq!(std::fs::read(&store.path).unwrap(), b"broken");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
