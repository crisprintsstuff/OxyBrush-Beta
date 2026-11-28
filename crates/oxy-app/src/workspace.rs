//! Workspace layout preferences, stored independently of the active project.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Workspace {
    #[default]
    Sculpt,
    Retopology,
    Paint,
    Materials,
    Presentation,
}

impl Workspace {
    pub const ALL: [Self; 5] = [Self::Sculpt, Self::Retopology, Self::Paint, Self::Materials, Self::Presentation];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sculpt => "Sculpt",
            Self::Retopology => "Retopology",
            Self::Paint => "Paint",
            Self::Materials => "Materials",
            Self::Presentation => "Presentation",
        }
    }

    pub fn from_label(text: &str) -> Option<Self> {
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

    const DEFAULT_ORDER: [Self; 19] = [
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
        }
    }

    pub fn is_inspector(self) -> bool {
        !matches!(self, Self::Brushes | Self::StrokeControls | Self::Viewport)
    }

    const fn bit(self) -> u32 {
        1 << self as u32
    }

    fn default_dock(self) -> Dock {
        match self {
            Self::Brushes => Dock::Left,
            Self::StrokeControls => Dock::Top,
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

fn default_placements() -> Placements {
    Panel::DEFAULT_ORDER.map(|panel| Placement { panel, dock: panel.default_dock() })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSettings {
    pub selected: Workspace,
    panels: [u32; Workspace::ALL.len()],
    placements: [Placements; Workspace::ALL.len()],
    addon: Option<String>,
    addon_layouts: BTreeMap<String, AddonLayout>,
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
        let shared = Panel::Pieces.bit() | Panel::StrokeControls.bit() | Panel::Viewport.bit();
        Self {
            selected: Workspace::Sculpt,
            panels: [
                shared | Panel::Brush.bit(),
                shared | Panel::Retopology.bit(),
                shared | Panel::Brush.bit() | Panel::Masking.bit(),
                shared | Panel::Materials.bit(),
                shared | Panel::Presentation.bit(),
            ],
            placements: [default_placements(); Workspace::ALL.len()],
            addon: None,
            addon_layouts: BTreeMap::new(),
        }
    }
}

impl WorkspaceSettings {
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
        let bits = self.addon().map_or(self.panels[self.selected as usize], |key| self.addon_layouts[key].panels);
        bits & panel.bit() != 0
    }

    pub fn set_open(&mut self, panel: Panel, open: bool) {
        let bits = if let Some(key) = &self.addon {
            &mut self.addon_layouts.get_mut(key).expect("selected add-on layout").panels
        } else {
            &mut self.panels[self.selected as usize]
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
        for placements in &mut self.placements {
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
        self.addon().map_or(self.placements[self.selected as usize], |key| self.addon_layouts[key].placements)
    }

    pub fn place(&mut self, panel: Panel, dock: Dock, before: Option<Panel>) {
        if let Some(key) = &self.addon {
            let placements = &mut self.addon_layouts.get_mut(key).expect("selected add-on layout").placements;
            Self::move_panel(placements, panel, dock, before);
        } else if panel != Panel::Addon {
            let placements = &mut self.placements[self.selected as usize][..BUILTIN_PANEL_COUNT];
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
        let defaults = Self::default();
        let slot = self.selected as usize;
        self.placements[slot] = defaults.placements[slot];
        self.panels[slot] = defaults.panels[slot];
    }

    pub fn panel_flags(&self) -> String {
        self.panels.map(|bits| bits.to_string()).join(", ")
    }

    pub fn read_panel_flags(&mut self, value: &str) {
        for (slot, value) in self.panels.iter_mut().zip(value.split(',')) {
            if let Ok(bits) = value.trim().parse() {
                *slot = bits;
            }
        }
    }

    pub fn placement_lines(&self) -> String {
        let mut lines = String::new();
        use std::fmt::Write;
        for (workspace, placements) in Workspace::ALL.into_iter().zip(self.placements) {
            let _ = write!(lines, "workspace_docks = {}", workspace.label());
            for entry in placements.into_iter().filter(|entry| entry.panel != Panel::Addon) {
                let _ = write!(lines, "|{}:{}", entry.dock.label(), entry.panel.label());
            }
            lines.push('\n');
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

    pub fn read_placements(&mut self, value: &str) {
        let mut entries = value.split('|');
        let Some(workspace) = entries.next().and_then(Workspace::from_label) else { return };
        Self::read_entries(&mut self.placements[workspace as usize][..BUILTIN_PANEL_COUNT], entries);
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
