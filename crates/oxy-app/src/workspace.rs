//! Workspace layout preferences, stored independently of the active project.

use crate::custom_menus::Entry;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;

pub const LAYOUT_EXTENSION: &str = "oxlayout";
const LAYOUT_HEADER: &str = "# OxyBrush workspace layout 1";
const LAYOUT_WITH_MENUS: &str = "# OxyBrush workspace layout 2";
const LAYOUT_WITH_TOOLBAR: &str = "# OxyBrush workspace layout 3";
const LAYOUT_WITH_BRUSH_CONTROLS: &str = "# OxyBrush workspace layout 4";
const MAX_LAYOUT_BYTES: u64 = 20 * 1024;
pub(crate) const MAX_PINNED_COMMANDS: usize = 16;
pub(crate) const BASE_LAYOUT_NAME: &str = "Workspace layout";

fn parse_toolbar(text: &str) -> Result<Vec<String>, &'static str> {
    if text.len() > 2 * 1024 {
        return Err("Custom toolbar is too large");
    }
    let commands: Vec<String> = serde_json::from_str(text).map_err(|_| "Invalid custom toolbar")?;
    if commands.len() > MAX_PINNED_COMMANDS
        || commands
            .iter()
            .enumerate()
            .any(|(i, id)| !crate::custom_menus::valid_command_id(id) || commands[..i].contains(id))
    {
        return Err("Invalid or duplicate toolbar command");
    }
    Ok(commands)
}

pub fn read_layout_file(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    std::fs::File::open(path)?.take(MAX_LAYOUT_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_LAYOUT_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Workspace layout file is too large"));
    }
    Ok(text)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Workspace {
    #[default]
    Sculpt,
    Retopology,
    Paint,
    Materials,
    Presentation,
    Gnm,
}

impl Workspace {
    pub const ALL: [Self; 6] =
        [Self::Sculpt, Self::Retopology, Self::Paint, Self::Materials, Self::Presentation, Self::Gnm];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sculpt => "Sculpt",
            Self::Retopology => "Retopology",
            Self::Paint => "Paint",
            Self::Materials => "Materials",
            Self::Presentation => "Presentation",
            Self::Gnm => "OxyForm",
        }
    }

    // Profiles and settings predate the OxyForm display name.
    pub(crate) fn settings_key(self) -> &'static str {
        if self == Self::Gnm { "GNM" } else { self.label() }
    }

    pub fn from_label(text: &str) -> Option<Self> {
        if text.eq_ignore_ascii_case("GNM") {
            return Some(Self::Gnm);
        }
        Self::ALL.into_iter().find(|workspace| workspace.label().eq_ignore_ascii_case(text))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dock {
    Left,
    Right,
    Top,
    Bottom,
}

impl Dock {
    pub const ALL: [Self; 4] = [Self::Top, Self::Bottom, Self::Left, Self::Right];

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
        }
    }

    pub fn horizontal(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Panel {
    // Preserve discriminants used by the workspace panel flags.
    Brush,
    Retopology,
    Materials,
    Presentation,
    Masking,
    FaceGroups,
    Visibility,
    Topology,
    History,
    Pieces,
    Layers,
    Instances,
    Stroke,
    Alpha,
    Symmetry,
    Brushes,
    StrokeControls,
    Viewport,
    Addon,
    BrushSize,
    BrushStrength,
    FocalShift,
}

impl Panel {
    const LEGACY_RIGHT_ORDER: [Self; 16] = [
        Self::Viewport,
        Self::Pieces,
        Self::Brush,
        Self::Materials,
        Self::Retopology,
        Self::Masking,
        Self::FaceGroups,
        Self::Visibility,
        Self::Layers,
        Self::Instances,
        Self::Stroke,
        Self::Alpha,
        Self::Symmetry,
        Self::Topology,
        Self::Presentation,
        Self::History,
    ];

    pub const BRUSH_CONTROLS: [Self; 3] = [Self::BrushSize, Self::BrushStrength, Self::FocalShift];

    const DEFAULT_ORDER: [Self; 22] = [
        Self::Brushes,
        Self::StrokeControls,
        Self::Viewport,
        Self::Pieces,
        Self::Layers,
        Self::Instances,
        Self::Brush,
        Self::Stroke,
        Self::Alpha,
        Self::Symmetry,
        Self::Masking,
        Self::FaceGroups,
        Self::Visibility,
        Self::Materials,
        Self::Retopology,
        Self::Topology,
        Self::Presentation,
        Self::History,
        Self::BrushSize,
        Self::BrushStrength,
        Self::FocalShift,
        Self::Addon,
    ];

    /// Adjacent tabs in a side dock share a row when they belong to the same group.
    pub fn shares_tab_group(self, other: Self) -> bool {
        match self {
            Self::Pieces | Self::Layers | Self::Instances => {
                matches!(other, Self::Pieces | Self::Layers | Self::Instances)
            }
            Self::Brush | Self::Stroke | Self::Alpha | Self::Symmetry => {
                matches!(other, Self::Brush | Self::Stroke | Self::Alpha | Self::Symmetry)
            }
            _ => false,
        }
    }

    pub fn tab_label(self) -> &'static str {
        if self == Self::Brush { "Brush" } else { self.label() }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Brush => "Brush settings",
            Self::Retopology => "Retopology",
            Self::Materials => "Materials",
            Self::Presentation => "Presentation",
            Self::Masking => "Masking",
            Self::FaceGroups => "Face Groups",
            Self::Visibility => "Visibility",
            Self::Topology => "Topology",
            Self::History => "History",
            Self::Pieces => "Pieces",
            Self::Layers => "Layers",
            Self::Instances => "Instances",
            Self::Stroke => "Stroke",
            Self::Alpha => "Alpha",
            Self::Symmetry => "Symmetry",
            Self::Brushes => "Brush shelf",
            Self::StrokeControls => "Stroke controls",
            Self::Viewport => "Viewport tools",
            Self::Addon => "Add-on tools",
            Self::BrushSize => "Brush size",
            Self::BrushStrength => "Brush strength",
            Self::FocalShift => "Focal shift",
        }
    }

    pub fn is_inspector(self) -> bool {
        !self.is_brush_control() && !matches!(self, Self::Brushes | Self::StrokeControls | Self::Viewport)
    }

    pub fn is_brush_control(self) -> bool {
        Self::BRUSH_CONTROLS.contains(&self)
    }

    const fn bit(self) -> u32 {
        1 << self as u32
    }

    fn default_dock(self) -> Dock {
        match self {
            Self::Brushes => Dock::Left,
            Self::StrokeControls | Self::BrushSize | Self::BrushStrength | Self::FocalShift => Dock::Top,
            _ => Dock::Right,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Placement {
    pub panel: Panel,
    pub dock: Dock,
}

pub type Placements = [Placement; Panel::DEFAULT_ORDER.len()];
const BUILTIN_PANEL_COUNT: usize = Panel::DEFAULT_ORDER.len() - 1;
const LEGACY_PANEL_COUNT: usize = BUILTIN_PANEL_COUNT - Panel::BRUSH_CONTROLS.len();

fn default_placements() -> Placements {
    Panel::DEFAULT_ORDER.map(|panel| Placement { panel, dock: panel.default_dock() })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSettings {
    pub selected: Workspace,
    layouts: [WorkspaceLayouts; Workspace::ALL.len()],
    addon: Option<String>,
    addon_layouts: BTreeMap<String, AddonLayout>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkspaceLayout {
    panels: u32,
    placements: Placements,
    custom_menus: Vec<Entry>,
    toolbar: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WorkspaceLayouts {
    base: WorkspaceLayout,
    // The editor takes a settings snapshot each frame. Share saved profiles
    // with that snapshot until a layout actually changes.
    profiles: Arc<BTreeMap<String, WorkspaceLayout>>,
    active: Option<String>,
}

impl WorkspaceLayouts {
    fn current(&self) -> &WorkspaceLayout {
        self.active.as_ref().map_or(&self.base, |name| &self.profiles[name])
    }

    fn current_mut(&mut self) -> &mut WorkspaceLayout {
        if let Some(name) = &self.active {
            Arc::make_mut(&mut self.profiles).get_mut(name).expect("active workspace profile exists")
        } else {
            &mut self.base
        }
    }

    fn available_name(&self, name: &str, except: Option<&str>) -> Result<(), &'static str> {
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err("Enter a profile name of 1–64 characters.");
        }
        if name.eq_ignore_ascii_case(BASE_LAYOUT_NAME)
            || self
                .profiles
                .keys()
                .any(|existing| Some(existing.as_str()) != except && existing.eq_ignore_ascii_case(name))
        {
            return Err("That profile name is already in use.");
        }
        Ok(())
    }
}

impl WorkspaceLayout {
    fn new(workspace: Workspace) -> Self {
        let shared = Panel::Pieces.bit() | Panel::StrokeControls.bit() | Panel::Viewport.bit();
        let panels = shared
            | match workspace {
                Workspace::Sculpt => Panel::Brush.bit(),
                Workspace::Retopology => Panel::Retopology.bit(),
                Workspace::Paint => Panel::Brush.bit() | Panel::Masking.bit(),
                Workspace::Materials => Panel::Materials.bit(),
                Workspace::Presentation => Panel::Presentation.bit(),
                Workspace::Gnm => 0,
            };
        Self { panels, placements: default_placements(), custom_menus: Vec::new(), toolbar: Vec::new() }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct AddonLayout {
    panels: u32,
    placements: Placements,
}

impl Default for AddonLayout {
    fn default() -> Self {
        let mut placements = default_placements();
        WorkspaceSettings::move_panel(&mut placements, Panel::Addon, Dock::Right, Some(Panel::Pieces));
        Self { panels: Panel::Addon.bit() | Panel::Pieces.bit() | Panel::Viewport.bit(), placements }
    }
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            selected: Workspace::Sculpt,
            layouts: Workspace::ALL.map(|workspace| WorkspaceLayouts {
                base: WorkspaceLayout::new(workspace),
                profiles: Arc::default(),
                active: None,
            }),
            addon: None,
            addon_layouts: BTreeMap::new(),
        }
    }
}

impl WorkspaceSettings {
    fn current(&self) -> &WorkspaceLayout {
        self.layouts[self.selected as usize].current()
    }

    fn current_mut(&mut self) -> &mut WorkspaceLayout {
        self.layouts[self.selected as usize].current_mut()
    }

    pub fn profile_name(&self, workspace: Workspace) -> Option<&str> {
        self.layouts[workspace as usize].active.as_deref()
    }

    pub fn profile_names(&self) -> impl Iterator<Item = &str> {
        self.layouts[self.selected as usize].profiles.keys().map(String::as_str)
    }

    pub fn select_profile(&mut self, name: Option<&str>) {
        let layouts = &mut self.layouts[self.selected as usize];
        if name.is_none_or(|name| layouts.profiles.contains_key(name)) {
            layouts.active = name.map(str::to_owned);
        }
    }

    pub fn create_profile(&mut self, name: &str) -> Result<(), &'static str> {
        let name = name.trim();
        let layouts = &mut self.layouts[self.selected as usize];
        layouts.available_name(name, None)?;
        let layout = layouts.current().clone();
        Arc::make_mut(&mut layouts.profiles).insert(name.into(), layout);
        layouts.active = Some(name.into());
        Ok(())
    }

    pub fn rename_profile(&mut self, name: &str) -> Result<(), &'static str> {
        let name = name.trim();
        let layouts = &mut self.layouts[self.selected as usize];
        let active = layouts.active.as_deref().ok_or("Select a named profile first.")?;
        layouts.available_name(name, Some(active))?;
        if name != active {
            let profiles = Arc::make_mut(&mut layouts.profiles);
            let layout = profiles.remove(active).expect("active workspace profile exists");
            profiles.insert(name.into(), layout);
            layouts.active = Some(name.into());
        }
        Ok(())
    }

    pub fn delete_profile(&mut self) {
        let layouts = &mut self.layouts[self.selected as usize];
        if let Some(name) = layouts.active.take() {
            Arc::make_mut(&mut layouts.profiles).remove(&name);
        }
    }

    pub fn addon(&self) -> Option<&str> {
        self.addon.as_deref()
    }

    pub fn select_addon(&mut self, key: Option<&str>) {
        self.addon = key.map(str::to_owned);
        if let Some(key) = key {
            self.addon_layouts.entry(key.to_owned()).or_default();
        }
    }

    pub fn is_open(&self, panel: Panel) -> bool {
        let bits = self.addon().map_or_else(|| self.current().panels, |key| self.addon_layouts[key].panels);
        bits & panel.bit() != 0
    }

    pub fn set_open(&mut self, panel: Panel, open: bool) {
        if self.is_open(panel) == open {
            return;
        }
        let bits = if let Some(key) = &self.addon {
            &mut self.addon_layouts.get_mut(key).expect("selected add-on layout").panels
        } else {
            &mut self.current_mut().panels
        };
        if open {
            *bits |= panel.bit();
        } else {
            *bits &= !panel.bit();
        }
    }

    pub fn active_tab(&self, tabs: &[Panel]) -> Option<Panel> {
        tabs.iter().copied().find(|&panel| self.is_open(panel))
    }

    pub fn select_tab(&mut self, tabs: &[Panel], selected: Option<Panel>) {
        for &panel in tabs {
            self.set_open(panel, Some(panel) == selected);
        }
    }

    /// Group untouched side docks from earlier Beta builds. Custom placement
    /// survives, including a brush shelf moved to another edge.
    pub fn upgrade_inspector_docks(&mut self) {
        for layout in &mut self.layouts {
            let placements = &mut layout.base.placements;
            let right = placements
                .iter()
                .filter(|entry| entry.dock == Dock::Right && entry.panel != Panel::Addon)
                .map(|entry| entry.panel);
            if right.eq(Panel::LEGACY_RIGHT_ORDER) {
                let panels = Panel::DEFAULT_ORDER
                    .into_iter()
                    .filter(|panel| *panel != Panel::Addon && panel.default_dock() == Dock::Right);
                for (entry, panel) in placements
                    .iter_mut()
                    .filter(|entry| entry.dock == Dock::Right && entry.panel != Panel::Addon)
                    .zip(panels)
                {
                    entry.panel = panel;
                }
            }
        }
    }

    pub fn placements(&self) -> Placements {
        self.addon().map_or_else(|| self.current().placements, |key| self.addon_layouts[key].placements)
    }

    pub fn place(&mut self, panel: Panel, dock: Dock, before: Option<Panel>) {
        // Each slider lives in Stroke controls until it is opened in a dock.
        if panel.is_brush_control() {
            self.set_open(panel, true);
        }
        if let Some(key) = &self.addon {
            let placements = &mut self.addon_layouts.get_mut(key).expect("selected add-on layout").placements;
            Self::move_panel(placements, panel, dock, before);
        } else if panel != Panel::Addon {
            let placements = &mut self.current_mut().placements[..BUILTIN_PANEL_COUNT];
            Self::move_panel(placements, panel, dock, before);
        }
    }

    fn move_panel(placements: &mut [Placement], panel: Panel, dock: Dock, before: Option<Panel>) {
        if before == Some(panel) {
            return;
        }
        let from = placements.iter().position(|entry| entry.panel == panel).expect("every panel is present");
        let insert = before
            .and_then(|anchor| placements.iter().position(|entry| entry.panel == anchor && entry.dock == dock))
            .unwrap_or_else(|| {
                placements.iter().rposition(|entry| entry.dock == dock).map_or(placements.len(), |i| i + 1)
            });
        let to = if from < insert { insert - 1 } else { insert };
        if from < to {
            placements[from..=to].rotate_left(1);
        } else {
            placements[to..=from].rotate_right(1);
        }
        placements[to].dock = dock;
    }

    pub fn reset(&mut self) {
        if let Some(key) = &self.addon {
            self.addon_layouts.insert(key.clone(), AddonLayout::default());
            return;
        }
        *self.current_mut() = WorkspaceLayout::new(self.selected);
    }

    pub(crate) fn custom_menus(&self) -> &[Entry] {
        &self.current().custom_menus
    }

    pub(crate) fn custom_menus_mut(&mut self) -> &mut Vec<Entry> {
        &mut self.current_mut().custom_menus
    }

    pub(crate) fn toolbar(&self) -> &[String] {
        &self.current().toolbar
    }

    pub(crate) fn place_toolbar_command(&mut self, command: &str, index: usize) {
        let pins = &mut self.current_mut().toolbar;
        if let Some(previous) = pins.iter().position(|id| id == command) {
            pins.remove(previous);
        } else if pins.len() >= MAX_PINNED_COMMANDS || !crate::custom_menus::valid_command_id(command) {
            return;
        }
        pins.insert(index.min(pins.len()), command.into());
    }

    pub(crate) fn remove_toolbar_command(&mut self, command: &str) {
        self.current_mut().toolbar.retain(|id| id != command);
    }

    pub fn export_layout(&self, workspace: Workspace) -> String {
        self.layouts[workspace as usize].current().export(false)
    }

    pub fn import_layout(&mut self, workspace: Workspace, text: &str) -> Result<(), &'static str> {
        self.layouts[workspace as usize].current_mut().import(text)
    }
}

impl WorkspaceLayout {
    fn export(&self, include_grouped_controls: bool) -> String {
        let split =
            include_grouped_controls || Panel::BRUSH_CONTROLS.iter().any(|panel| self.panels & panel.bit() != 0);
        let header = if split { LAYOUT_WITH_BRUSH_CONTROLS } else { LAYOUT_WITH_TOOLBAR };
        let mut text = format!("{header}\n");
        for Placement { panel, dock } in
            self.placements[..BUILTIN_PANEL_COUNT].iter().filter(|entry| split || !entry.panel.is_brush_control())
        {
            let state = if self.panels & panel.bit() != 0 { "open" } else { "closed" };
            let _ = writeln!(text, "{}|{}|{state}", panel.label(), dock.label());
        }
        let _ = writeln!(text, "{}", serde_json::to_string(&self.custom_menus).expect("serializable custom menus"));
        let _ = writeln!(text, "{}", serde_json::to_string(&self.toolbar).expect("serializable custom toolbar"));
        text
    }

    fn import(&mut self, text: &str) -> Result<(), &'static str> {
        let mut lines = text.lines();
        let (panel_count, with_menus, with_toolbar) = match lines.next() {
            Some(LAYOUT_HEADER) => (LEGACY_PANEL_COUNT, false, false),
            Some(LAYOUT_WITH_MENUS) => (LEGACY_PANEL_COUNT, true, false),
            Some(LAYOUT_WITH_TOOLBAR) => (LEGACY_PANEL_COUNT, true, true),
            Some(LAYOUT_WITH_BRUSH_CONTROLS) => (BUILTIN_PANEL_COUNT, true, true),
            _ => return Err("Expected an OxyBrush workspace layout file"),
        };
        let mut placements = default_placements();
        let mut entries = placements[..panel_count].iter_mut();
        let mut seen = 0;
        let mut open = 0;
        for line in lines.by_ref().take(panel_count) {
            let mut fields = line.splitn(3, '|');
            let (Some(panel_label), Some(dock_label), Some(state)) = (fields.next(), fields.next(), fields.next())
            else {
                return Err("Invalid panel entry in workspace layout");
            };
            let panel = Panel::DEFAULT_ORDER[..panel_count]
                .iter()
                .copied()
                .find(|panel| panel.label() == panel_label)
                .ok_or("Unknown panel in workspace layout")?;
            let dock = Dock::ALL
                .into_iter()
                .find(|dock| dock.label() == dock_label)
                .ok_or("Unknown dock in workspace layout")?;
            if seen & panel.bit() != 0 {
                return Err("Duplicate panel in workspace layout");
            }
            seen |= panel.bit();
            match state {
                "open" => open |= panel.bit(),
                "closed" => {}
                _ => return Err("Invalid panel state in workspace layout"),
            }
            *entries.next().ok_or("Too many panels in workspace layout")? = Placement { panel, dock };
        }
        if entries.len() != 0 {
            return Err("Missing panels in workspace layout");
        }
        let menus = if with_menus {
            Some(Entry::parse(lines.next().ok_or("Missing custom menus in workspace layout")?)?)
        } else {
            None
        };
        let toolbar = if with_toolbar {
            Some(parse_toolbar(lines.next().ok_or("Missing custom toolbar in workspace layout")?)?)
        } else {
            None
        };
        if lines.next().is_some() {
            return Err("Extra entries in workspace layout");
        }
        self.placements = placements;
        self.panels = open;
        // Older profiles describe panel arrangements only.
        if let Some(menus) = menus {
            self.custom_menus = menus;
        }
        if let Some(toolbar) = toolbar {
            self.toolbar = toolbar;
        }
        Ok(())
    }
}

impl WorkspaceSettings {
    pub fn panel_flags(&self) -> String {
        self.layouts.each_ref().map(|layouts| layouts.base.panels.to_string()).join(", ")
    }

    pub fn read_panel_flags(&mut self, value: &str) {
        for (layouts, value) in self.layouts.iter_mut().zip(value.split(',')) {
            if let Ok(bits) = value.trim().parse() {
                layouts.base.panels = bits;
            }
        }
    }

    pub fn placement_lines(&self) -> String {
        let mut lines = String::new();
        for (workspace, layouts) in Workspace::ALL.into_iter().zip(&self.layouts) {
            let _ = write!(lines, "workspace_docks = {}", workspace.settings_key());
            for entry in layouts.base.placements.iter().filter(|entry| entry.panel != Panel::Addon) {
                let _ = write!(lines, "|{}:{}", entry.dock.label(), entry.panel.label());
            }
            lines.push('\n');
            if !layouts.base.custom_menus.is_empty() {
                let json = serde_json::to_string(&layouts.base.custom_menus).expect("serializable custom menus");
                let _ = writeln!(lines, "workspace_custom_menus = {}|{json}", workspace.settings_key());
            }
            let toolbar = &layouts.base.toolbar;
            if !toolbar.is_empty() {
                let json = serde_json::to_string(toolbar).expect("serializable custom toolbar");
                let _ = writeln!(lines, "workspace_custom_toolbar = {}|{json}", workspace.settings_key());
            }
            for (name, profile) in layouts.profiles.iter() {
                let active = layouts.active.as_ref() == Some(name);
                let json = serde_json::json!([workspace.settings_key(), name, profile.export(true), active]);
                let _ = writeln!(lines, "workspace_profile = {json}");
            }
        }
        for (key, layout) in &self.addon_layouts {
            let docks = layout
                .placements
                .iter()
                .map(|entry| format!("{}:{}", entry.dock.label(), entry.panel.label()))
                .collect::<Vec<_>>()
                .join("|");
            let json = serde_json::json!([key, layout.panels, docks]);
            let _ = writeln!(lines, "workspace_addon_layout = {json}");
        }
        lines
    }

    pub fn read_profile(&mut self, value: &str) {
        let Ok((workspace, name, text, active)) = serde_json::from_str::<(String, String, String, bool)>(value) else {
            return;
        };
        let Some(workspace) = Workspace::from_label(&workspace) else { return };
        let name = name.trim();
        let layouts = &mut self.layouts[workspace as usize];
        let mut profile = WorkspaceLayout::new(workspace);
        if layouts.available_name(name, None).is_ok() && profile.import(&text).is_ok() {
            Arc::make_mut(&mut layouts.profiles).insert(name.into(), profile);
            if active {
                layouts.active = Some(name.into());
            }
        }
    }

    pub fn read_placements(&mut self, value: &str) {
        let mut entries = value.split('|');
        let Some(workspace) = entries.next().and_then(Workspace::from_label) else { return };
        Self::read_entries(&mut self.layouts[workspace as usize].base.placements[..BUILTIN_PANEL_COUNT], entries);
    }

    pub(crate) fn read_custom_menus(&mut self, value: &str) {
        if let Some((name, menus)) = value.split_once('|')
            && let Some(workspace) = Workspace::from_label(name)
            && let Ok(menus) = Entry::parse(menus)
        {
            self.layouts[workspace as usize].base.custom_menus = menus;
        }
    }

    pub(crate) fn read_custom_toolbar(&mut self, value: &str) {
        if let Some((name, toolbar)) = value.split_once('|')
            && let Some(workspace) = Workspace::from_label(name)
            && let Ok(toolbar) = parse_toolbar(toolbar)
        {
            self.layouts[workspace as usize].base.toolbar = toolbar;
        }
    }

    pub fn read_addon_layout(&mut self, value: &str) {
        if let Ok((key, panels, docks)) = serde_json::from_str::<(String, u32, String)>(value) {
            let mut layout = AddonLayout { panels, ..Default::default() };
            Self::read_entries(&mut layout.placements, docks.split('|'));
            self.addon_layouts.insert(key, layout);
        }
    }

    fn read_entries<'a>(placements: &mut [Placement], entries: impl Iterator<Item = &'a str>) {
        let mut read = Vec::with_capacity(placements.len());
        for (panel, dock) in entries.filter_map(|entry| {
            let (dock, panel) = entry.split_once(':')?;
            let dock = Dock::ALL.into_iter().find(|candidate| candidate.label() == dock)?;
            let panel = placements.iter().map(|entry| entry.panel).find(|candidate| candidate.label() == panel)?;
            Some((panel, dock))
        }) {
            if !read.iter().any(|entry: &Placement| entry.panel == panel) {
                read.push(Placement { panel, dock });
            }
        }
        for &entry in placements.iter() {
            if !read.iter().any(|parsed| parsed.panel == entry.panel) {
                read.push(entry);
            }
        }
        placements.copy_from_slice(&read);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn gnm_has_independent_layout_and_profiles() {
        assert_eq!(Workspace::Gnm.label(), "OxyForm");
        assert_eq!(Workspace::Gnm.settings_key(), "GNM");
        assert_eq!(Workspace::from_label("GNM"), Some(Workspace::Gnm));
        assert_eq!(Workspace::from_label("OxyForm"), Some(Workspace::Gnm));
        let mut settings = Settings::default();
        let workspace = &mut settings.workspace;
        let sculpt = workspace.export_layout(Workspace::Sculpt);
        workspace.selected = Workspace::Gnm;
        assert!(workspace.is_open(Panel::Pieces));
        assert!(!workspace.is_open(Panel::Brush));
        workspace.create_profile("Portrait").unwrap();
        workspace.place(Panel::Pieces, Dock::Bottom, None);
        let restored = Settings::from_text(&settings.to_text()).workspace;
        assert_eq!(restored, settings.workspace);
        assert_eq!(restored.profile_name(Workspace::Gnm), Some("Portrait"));
        assert_eq!(restored.export_layout(Workspace::Sculpt), sculpt);
    }

    #[test]
    fn named_profiles_preserve_docks_menus_shortcuts_and_pins_across_switches_and_reload() {
        let mut settings = Settings::default();
        let workspace = &mut settings.workspace;
        let base = workspace.export_layout(Workspace::Sculpt);
        workspace.create_profile("Ébauche | 1").unwrap();
        workspace.place(Panel::BrushSize, Dock::Left, None);
        workspace.place(Panel::BrushStrength, Dock::Right, None);
        workspace.place(Panel::FocalShift, Dock::Bottom, None);
        let menus = vec![Entry::Menu {
            name: "Modeling".into(),
            items: vec![Entry::Menu {
                name: "Volumes".into(),
                items: vec![Entry::Command("SdfModeling".into())],
                shortcut: Some("ctrl+shift+k".into()),
            }],
            shortcut: None,
        }];
        *workspace.custom_menus_mut() = menus.clone();
        workspace.place_toolbar_command("SdfModeling", 0);
        workspace.place_toolbar_command("Undo", 1);
        let exported = workspace.export_layout(Workspace::Sculpt);
        assert!(exported.starts_with(LAYOUT_WITH_BRUSH_CONTROLS));

        workspace.create_profile("Secondary").unwrap();
        assert_eq!(workspace.export_layout(Workspace::Sculpt), exported);
        workspace.reset();
        workspace.place(Panel::BrushSize, Dock::Top, None);
        workspace.place_toolbar_command("Redo", 0);
        workspace.rename_profile("Review").unwrap();
        let review = workspace.export_layout(Workspace::Sculpt);
        workspace.select_profile(Some("Ébauche | 1"));
        assert_eq!(workspace.export_layout(Workspace::Sculpt), exported);
        workspace.select_profile(None);
        assert_eq!(workspace.export_layout(Workspace::Sculpt), base);
        workspace.select_profile(Some("Ébauche | 1"));

        workspace.selected = Workspace::Paint;
        workspace.create_profile("Ébauche | 1").unwrap();
        assert!(workspace.toolbar().is_empty());
        workspace.import_layout(Workspace::Paint, &exported).unwrap();
        workspace.selected = Workspace::Sculpt;
        let mut restored = Settings::from_text(&settings.to_text()).workspace;
        assert_eq!(restored, settings.workspace);
        assert_eq!(restored.profile_name(Workspace::Sculpt), Some("Ébauche | 1"));
        assert_eq!(restored.custom_menus(), menus);
        assert_eq!(restored.toolbar(), ["SdfModeling", "Undo"]);
        for (panel, dock) in
            [(Panel::BrushSize, Dock::Left), (Panel::BrushStrength, Dock::Right), (Panel::FocalShift, Dock::Bottom)]
        {
            assert!(restored.is_open(panel));
            assert!(restored.placements().contains(&Placement { panel, dock }));
        }
        restored.select_profile(Some("Review"));
        assert_eq!(restored.export_layout(Workspace::Sculpt), review);
        restored.delete_profile();
        assert_eq!(restored.export_layout(Workspace::Sculpt), base);
        assert_eq!(restored.profile_names().collect::<Vec<_>>(), ["Ébauche | 1"]);
        restored.selected = Workspace::Paint;
        assert_eq!(restored.profile_name(Workspace::Paint), Some("Ébauche | 1"));
        assert_eq!(restored.export_layout(Workspace::Paint), exported);
    }

    #[test]
    fn invalid_names_and_imports_leave_the_selected_profile_intact() {
        let mut workspace = WorkspaceSettings::default();
        workspace.create_profile("Details").unwrap();
        workspace.create_profile("Review").unwrap();
        let before = workspace.clone();
        for name in ["", "   ", "DeTaIlS", " Workspace layout ", "abc\ndef"] {
            assert!(workspace.rename_profile(name).is_err());
            assert!(workspace.create_profile(name).is_err());
        }
        assert!(workspace.import_layout(Workspace::Sculpt, "damaged layout").is_err());
        workspace.read_profile(r#"["Sculpt","Broken","damaged layout",true]"#);
        assert_eq!(workspace, before);
    }

    #[test]
    fn custom_menus_round_trip_through_settings_and_layout_without_overwriting_other_workspaces() {
        let mut settings = Settings::default();
        settings.workspace.custom_menus_mut().push(Entry::Menu {
            name: "Ébauche | 1".into(),
            items: vec![Entry::Command("SdfModeling".into())],
            shortcut: Some("ctrl+shift+k".into()),
        });
        let layout = settings.workspace.export_layout(Workspace::Sculpt);
        let mut loaded = Settings::from_text(&settings.to_text()).workspace;
        assert_eq!(loaded.custom_menus(), settings.workspace.custom_menus());
        loaded.selected = Workspace::Paint;
        assert!(loaded.custom_menus().is_empty());
        loaded.import_layout(Workspace::Paint, &layout).unwrap();
        assert_eq!(loaded.custom_menus(), settings.workspace.custom_menus());

        let legacy = layout
            .lines()
            .take(LEGACY_PANEL_COUNT + 1)
            .collect::<Vec<_>>()
            .join("\n")
            .replace(LAYOUT_WITH_TOOLBAR, LAYOUT_HEADER);
        let before = loaded.clone();
        loaded.import_layout(Workspace::Paint, &legacy).unwrap();
        assert_eq!(loaded, before);
        let bad_menu = serde_json::to_string(&[Entry::Command("Undo".into())]).unwrap();
        let bad_menus = format!("{legacy}\n{bad_menu}\n").replace(LAYOUT_HEADER, LAYOUT_WITH_MENUS);
        assert!(loaded.import_layout(Workspace::Paint, &bad_menus).is_err());
        assert_eq!(loaded, before);

        loaded.reset();
        assert!(loaded.custom_menus().is_empty());
        loaded.selected = Workspace::Sculpt;
        assert_eq!(loaded.custom_menus(), settings.workspace.custom_menus());
    }

    #[test]
    fn toolbar_round_trips_and_older_layouts_leave_pins_intact() {
        let mut source = Settings::default();
        source.workspace.place_toolbar_command("Undo", 0);
        source.workspace.place_toolbar_command("SdfModeling", 1);
        source.workspace.place_toolbar_command("SdfModeling", 0);
        assert_eq!(source.workspace.toolbar(), ["SdfModeling", "Undo"]);
        let mut dest = Settings::from_text(&source.to_text()).workspace;
        assert_eq!(dest.toolbar(), source.workspace.toolbar());
        dest.selected = Workspace::Paint;
        assert!(dest.toolbar().is_empty());
        let layout = source.workspace.export_layout(Workspace::Sculpt);
        dest.import_layout(Workspace::Paint, &layout).unwrap();
        assert_eq!(dest.toolbar(), ["SdfModeling", "Undo"]);
        let v2 = layout
            .lines()
            .take(LEGACY_PANEL_COUNT + 2)
            .collect::<Vec<_>>()
            .join("\n")
            .replace(LAYOUT_WITH_TOOLBAR, LAYOUT_WITH_MENUS);
        dest.import_layout(Workspace::Paint, &v2).unwrap();
        assert_eq!(dest.toolbar(), ["SdfModeling", "Undo"]);
        let duplicate = format!("{v2}\n[\"Undo\",\"Undo\"]\n").replace(LAYOUT_WITH_MENUS, LAYOUT_WITH_TOOLBAR);
        assert!(dest.import_layout(Workspace::Paint, &duplicate).is_err());
        assert_eq!(dest.toolbar(), ["SdfModeling", "Undo"]);
        dest.reset();
        assert!(dest.toolbar().is_empty());
        dest.selected = Workspace::Sculpt;
        assert_eq!(dest.toolbar(), ["SdfModeling", "Undo"]);
    }

    #[test]
    fn exported_layout_applies_only_to_the_requested_workspace() {
        let mut source = WorkspaceSettings::default();
        source.place(Panel::Brushes, Dock::Bottom, None);
        source.place(Panel::Alpha, Dock::Left, Some(Panel::Brushes));
        source.select_tab(&[Panel::Brush, Panel::Stroke, Panel::Alpha, Panel::Symmetry], Some(Panel::Alpha));
        let text = source.export_layout(Workspace::Sculpt).replace('\n', "\r\n");

        let mut target = Settings::default();
        target.workspace.select_addon(Some("test.addon"));
        target.workspace.place(Panel::Pieces, Dock::Bottom, None);
        let addon_before = target.workspace.placements();
        let sculpt_before = target.workspace.export_layout(Workspace::Sculpt);
        target.workspace.import_layout(Workspace::Paint, &text).unwrap();
        assert_eq!(target.workspace.placements(), addon_before);
        assert_eq!(target.workspace.export_layout(Workspace::Sculpt), sculpt_before);
        let mut restored = Settings::from_text(&target.to_text()).workspace;
        restored.select_addon(None);
        restored.selected = Workspace::Paint;
        // Version 3 round-trips the active arrangement. The inline brush
        // sliders do not have separate placement records in this file.
        assert_eq!(restored.export_layout(Workspace::Paint), source.export_layout(Workspace::Sculpt));
        assert!(restored.is_open(Panel::Alpha));
        assert!(!restored.is_open(Panel::Brush));
    }

    #[test]
    fn brush_control_placements_round_trip_and_legacy_layouts_group_them() {
        let mut source = WorkspaceSettings::default();
        let legacy = source.export_layout(Workspace::Sculpt);
        assert!(legacy.starts_with(LAYOUT_WITH_TOOLBAR));
        source.place(Panel::BrushSize, Dock::Left, None);
        source.place(Panel::BrushStrength, Dock::Left, Some(Panel::BrushSize));
        source.place(Panel::FocalShift, Dock::Bottom, None);
        let text = source.export_layout(Workspace::Sculpt);
        assert!(text.starts_with(LAYOUT_WITH_BRUSH_CONTROLS));

        let mut prefs = Settings::default();
        prefs.workspace.selected = Workspace::Paint;
        prefs.workspace.import_layout(Workspace::Paint, &text).unwrap();
        let mut imported = Settings::from_text(&prefs.to_text()).workspace;
        assert_eq!(imported.placements(), source.placements());
        assert!(Panel::BRUSH_CONTROLS.into_iter().all(|panel| imported.is_open(panel)));
        assert_eq!(imported.export_layout(Workspace::Paint), text);
        assert_eq!(imported.export_layout(Workspace::Sculpt), legacy);

        let broken = text.replace("Brush strength|Left|open", "Brush size|Left|open");
        assert!(imported.import_layout(Workspace::Paint, &broken).is_err());
        assert_eq!(imported.export_layout(Workspace::Paint), text);

        imported.import_layout(Workspace::Paint, &legacy).unwrap();
        assert!(Panel::BRUSH_CONTROLS.into_iter().all(|panel| !imported.is_open(panel)));
        assert_eq!(imported.export_layout(Workspace::Paint), legacy);
    }

    #[test]
    fn invalid_layouts_leave_the_current_arrangement_intact() {
        let mut settings = WorkspaceSettings::default();
        let original = settings.clone();
        let text = settings.export_layout(Workspace::Sculpt);
        let (_, entries) = text.split_once('\n').unwrap();
        let first = entries.lines().next().unwrap();
        for invalid in [
            text.replace(LAYOUT_WITH_TOOLBAR, "# OxyBrush workspace layout 4"),
            format!("{text}{first}\n"),
            text.replace("Brush shelf", "Add-on tools"),
            text.replace("|Left|", "|Middle|"),
            text.replace("|open", "|opened"),
            format!("{LAYOUT_HEADER}\n{first}\n"),
        ] {
            assert!(settings.import_layout(Workspace::Sculpt, &invalid).is_err());
            assert_eq!(settings, original);
        }
    }

    #[test]
    fn moves_and_order_survive_settings_reload_independently_per_workspace() {
        let mut saved = Settings::default();
        let layout = &mut saved.workspace;
        layout.place(Panel::Brushes, Dock::Bottom, None);
        layout.place(Panel::Masking, Dock::Right, Some(Panel::Pieces));
        layout.place(Panel::Materials, Dock::Top, Some(Panel::StrokeControls));
        layout.set_open(Panel::Masking, true);
        let sculpt = layout.placements();
        layout.selected = Workspace::Paint;
        layout.place(Panel::Visibility, Dock::Bottom, None);
        layout.place(Panel::StrokeControls, Dock::Bottom, Some(Panel::Visibility));
        let paint = layout.placements();

        let mut restored = Settings::from_text(&saved.to_text()).workspace;
        assert_eq!(restored.selected, Workspace::Paint);
        assert_eq!(restored.placements(), paint);
        restored.reset();
        restored.selected = Workspace::Sculpt;
        assert_eq!(restored.placements(), sculpt);
        assert!(restored.is_open(Panel::Masking));
    }

    #[test]
    fn addon_docks_and_visibility_are_remembered_without_reopening_the_addon() {
        let mut settings = Settings::default();
        let layout = &mut settings.workspace;
        layout.selected = Workspace::Paint;
        let paint = layout.placements();
        layout.select_addon(Some("character"));
        assert!(layout.is_open(Panel::Addon));
        assert!(!layout.is_open(Panel::Brush));
        layout.place(Panel::Addon, Dock::Bottom, None);
        layout.set_open(Panel::Pieces, false);
        let character = layout.placements();
        layout.select_addon(Some("other"));
        assert_ne!(layout.placements(), character);
        assert!(layout.is_open(Panel::Pieces));

        let mut restored = Settings::from_text(&settings.to_text()).workspace;
        assert_eq!(restored.addon(), None);
        assert_eq!(restored.selected, Workspace::Paint);
        assert_eq!(restored.placements(), paint);
        restored.select_addon(Some("character"));
        assert_eq!(restored.placements(), character);
        assert!(!restored.is_open(Panel::Pieces));
        restored.reset();
        assert_ne!(restored.placements(), character);
        assert!(restored.is_open(Panel::Pieces));
    }

    #[test]
    fn old_default_inspector_groups_without_moving_the_brush_shelf_or_custom_docks() {
        let settings_text = |panels: &[Panel]| {
            let right = panels.iter().map(|panel| format!("Right:{}", panel.label())).collect::<Vec<_>>().join("|");
            format!("workspace_docks = Sculpt|Bottom:Brush shelf|Top:Stroke controls|{right}\n")
        };
        let saved = Settings::from_text(&settings_text(&Panel::LEGACY_RIGHT_ORDER));
        let right = |settings: &Settings| {
            settings
                .workspace
                .placements()
                .into_iter()
                .filter(|entry| entry.dock == Dock::Right)
                .map(|e| e.panel)
                .collect::<Vec<_>>()
        };
        assert_eq!(right(&saved), right(&Settings::default()));
        assert_eq!(saved.workspace.placements()[0], Placement { panel: Panel::Brushes, dock: Dock::Bottom });

        let mut custom = Panel::LEGACY_RIGHT_ORDER;
        custom.swap(2, 3);
        let custom = Settings::from_text(&settings_text(&custom));
        assert_eq!(right(&custom)[2], Panel::Materials);
        assert_eq!(right(&custom)[3], Panel::Brush);
        assert_eq!(Settings::from_text(&custom.to_text()).workspace, custom.workspace);
    }

    #[test]
    fn malformed_and_partial_preferences_keep_one_copy_of_each_panel() {
        let mut settings = WorkspaceSettings::default();
        settings.read_placements("Sculpt|Bottom:Brush shelf|Left:Brush shelf|Invalid:Materials|Top:Unknown");
        let order = settings.placements();
        for panel in Panel::DEFAULT_ORDER {
            assert_eq!(order.iter().filter(|entry| entry.panel == panel).count(), 1);
        }
        settings.place(Panel::Pieces, Dock::Right, Some(Panel::Pieces));
        assert_eq!(settings.placements(), order);
    }
}
