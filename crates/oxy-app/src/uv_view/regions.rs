//! Transient connectivity before unwrapping. Keep one worker in flight and
//! coalesce rapid edits. A result belongs only to the exact marks it sampled.
use super::{Editor, GroupCuts, LayoutAction, LayoutRequest, LayoutTarget, SeamTool, seam_path};
use oxy_mesh::Mesh;
use oxy_topo::uv_edit::{SeamRegionGraph, SeamRegions, UvEditError};
use std::thread::JoinHandle;

mod suggestions;

#[derive(PartialEq, Eq, Clone, Copy)]
struct Surface {
    document: u64,
    piece: u64,
    topology: u64,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Key {
    surface: Surface,
    marks: u64,
    check_geometry: Option<u64>,
    groups: Option<u64>,
    waypoints: Vec<u32>,
    mirror: Option<super::seam_mirror::Plane>,
}

impl Key {
    fn new(target: LayoutTarget, regions: &Regions, path: Option<&seam_path::Pick>) -> Self {
        let t = target.layout;
        Self {
            surface: Surface { document: t.document, piece: t.piece, topology: t.topology },
            marks: target.seams,
            groups: regions.groups.then_some(target.faces),
            check_geometry: (regions.groups && regions.tint == Tint::NeedsSeams).then_some(target.geometry),
            mirror: path.and_then(|p| p.plane),
            waypoints: path.into_iter().flat_map(|p| p.vertices()).collect(),
        }
    }
}

#[derive(Default, PartialEq)]
enum Tint {
    Regions,
    #[default]
    NeedsSeams,
}

struct Check {
    labels: Vec<u32>,
    groups: Vec<u32>,
    failed: Vec<u32>,
    affected: usize,
}

impl Check {
    fn new(data: &SeamRegions, groups: &[u32], failed: Vec<u32>) -> Self {
        let mut group_for = vec![0; data.count as usize + 1];
        let mut needs = vec![false; group_for.len()];
        for &id in &failed {
            needs[id as usize] = true;
        }
        let labels = data
            .ids
            .iter()
            .zip(groups)
            .map(|(&id, &group)| {
                group_for[id as usize] = group;
                oxy_render::SeamRegionPreview::checked_label(id, needs[id as usize])
            })
            .collect();
        let affected = failed.iter().map(|&id| group_for[id as usize]).collect::<std::collections::HashSet<_>>().len();
        Self { labels, groups: group_for, failed, affected }
    }

    fn controls(&self, ui: &mut egui::Ui, focus: &mut Option<u32>, inspect: bool) {
        ui.horizontal_wrapped(|ui| {
            if self.affected == 0 {
                ui.small("All regions flatten with these seams");
                return;
            }
            let label = if self.affected == 1 { "1 group needs seams".to_owned() } else { format!("{} groups need seams", self.affected) };
            ui.colored_label(egui::Color32::from_rgb(255, 114, 134), label)
                .on_hover_text("Pink regions failed to flatten with the current cuts. Try opening them with a seam. Pins and packing are checked during unwrap.");
            if inspect && ui.button("Next problem").clicked() {
                let next = self.failed.iter().find(|&&id| id > focus.unwrap_or(0)).unwrap_or(&self.failed[0]);
                *focus = Some(*next);
            }
        });
    }
}

struct Preview {
    data: SeamRegions,
    check: Option<Check>,
}

struct Worker {
    key: Key,
    job: JoinHandle<Result<(SeamRegionGraph, Preview), UvEditError>>,
}

#[derive(Default)]
pub(super) struct Regions {
    pub(super) enabled: bool,
    pub(super) groups: bool,
    pub(super) allow_extra_cuts: bool,
    graph: Option<(Surface, SeamRegionGraph)>,
    worker: Option<Worker>,
    ready: Option<(Key, Result<Preview, String>)>,
    tint: Tint,
    suggestions: suggestions::Suggestions,
    pub(super) revision: u64,
    pub(super) focus: Option<u32>,
}

impl Regions {
    pub(super) fn clear(&mut self) {
        self.suggestions.discard();
        self.graph = None;
        self.ready = None;
        self.focus = None;
        self.worker = None;
    }

    pub(super) fn cut_option(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.allow_extra_cuts, "Allow extra cuts").on_hover_text(
            "Let OxyBrush split regions beyond group borders and marked seams. Auto Unwrap always allows extra cuts.",
        );
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut egui::Ui,
        target: LayoutTarget,
        mesh: &Mesh,
        path: Option<&seam_path::Pick>,
        tool: SeamTool,
    ) -> Option<LayoutAction> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.enabled, "Preview seam regions")
                .on_hover_text("Color connected faces before unwrapping.");
            if self.enabled {
                ui.checkbox(&mut self.groups, "Face group borders")
                    .on_hover_text("Use face group borders as cuts alongside marked seams.");
                self.cut_option(ui);
            }
        });
        if !self.enabled {
            self.clear();
            return None;
        }
        if tool != SeamTool::Inspect {
            self.focus = None;
            self.suggestions.discard();
        }
        if self.groups {
            ui.horizontal_wrapped(|ui| {
                ui.label("Highlight");
                ui.selectable_value(&mut self.tint, Tint::NeedsSeams, "Needs seams")
                    .on_hover_text("Check where group borders and current marks leave regions that cannot flatten.");
                ui.selectable_value(&mut self.tint, Tint::Regions, "All regions")
                    .on_hover_text("Color each region separately without checking the unwrap.");
            });
        }
        let key = Key::new(target, self, path);
        self.sync(ui.ctx(), key, mesh, path);
        match &self.ready {
            Some((_, Ok(Preview { data, check }))) => {
                ui.horizontal_wrapped(|ui| {
                    let count = data.count;
                    ui.strong(if count == 1 { "1 region".to_owned() } else { format!("{count} regions") });
                    let ends = data.loose_ends.len();
                    if ends > 0 {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            if ends == 1 { "1 loose end".to_owned() } else { format!("{ends} loose ends") },
                        )
                        .on_hover_text(
                            "Red crosses show interior endpoints. Close the gap or extend the seam to a border.",
                        );
                    } else {
                        ui.small("No loose ends");
                    }
                    if path.is_some_and(|p| !p.edges.is_empty()) {
                        ui.small("Draft included");
                    }
                });
                if let Some(check) = check {
                    check.controls(ui, &mut self.focus, tool == SeamTool::Inspect);
                }
                if tool == SeamTool::Inspect {
                    if let Some(id) = self.focus {
                        ui.horizontal_wrapped(|ui| {
                            if let Some(check) = check {
                                ui.label(format!("Group {} · Region {id}", check.groups[id as usize]));
                            } else {
                                ui.label(format!("Region {id}"));
                            }
                            if ui.button("Show all").clicked() {
                                self.focus = None;
                            }
                        });
                    } else {
                        ui.small("Click the model to focus a region.");
                    }
                    if let Some(check) = check
                        && !check.failed.is_empty()
                        && self.focus.is_none_or(|id| check.failed.contains(&id))
                    {
                        action = self.suggestions.controls(ui, mesh, self.revision, self.focus);
                    } else {
                        self.suggestions.discard();
                    }
                    if !mesh.has_uvs() {
                        if ui
                            .button("Unwrap all regions…")
                            .on_hover_text("Create the first UV layout for the whole piece using the previewed cuts.")
                            .clicked()
                        {
                            let mode = if self.groups { GroupCuts::BordersAndMarks } else { GroupCuts::Marks };
                            action = Some(LayoutAction::Preview(LayoutRequest::UnwrapGroups(mode)));
                        }
                    } else if self.focus.is_some() {
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .button("Unwrap selected region…")
                                .on_hover_text("Rebuild the focused faces only. Keep pins and all other UVs in place.")
                                .clicked()
                            {
                                action = Some(LayoutAction::Preview(LayoutRequest::UnwrapRegion));
                            }
                            if ui
                                .button("Relax selected region…")
                                .on_hover_text(
                                    "Reduce stretch inside this region. Keep borders, marked seams and pins fixed.",
                                )
                                .clicked()
                            {
                                action = Some(LayoutAction::Preview(LayoutRequest::RelaxRegion));
                            }
                        });
                    }
                }
            }
            Some((_, Err(error))) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            None => {
                if self.groups && self.tint == Tint::NeedsSeams {
                    ui.small("Checking face groups…");
                } else {
                    ui.small("Finding seam regions…");
                }
            }
        }
        action
    }

    fn sync(&mut self, ctx: &egui::Context, key: Key, mesh: &Mesh, path: Option<&seam_path::Pick>) {
        if self.ready.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        self.ready = None;
        self.suggestions.discard();
        self.focus = None;
        if let Some(worker) = self.worker.take() {
            if !worker.job.is_finished() {
                self.worker = Some(worker);
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
                return;
            }
            let result = worker
                .job
                .join()
                .map_err(|_| "Could not calculate seam regions.".to_owned())
                .and_then(|r| r.map_err(|e| e.to_string()))
                .map(|(graph, data)| {
                    self.graph = Some((worker.key.surface, graph));
                    data
                });
            if worker.key == key {
                self.revision = self.revision.wrapping_add(1);
                self.ready = Some((key, result));
                return;
            }
        }
        let graph = self.graph.take().filter(|(surface, _)| *surface == key.surface);
        let positions = key.check_geometry.map(|_| mesh.positions.clone());
        let triangles = (graph.is_none() || positions.is_some()).then(|| mesh.triangles.clone());
        let groups = self.groups.then(|| mesh.groups().to_vec());
        let mut marks = mesh.uv_seams().to_vec();
        if let Some(path) = path {
            marks.extend(path.draft_edges());
        }
        self.worker = Some(Worker {
            key,
            job: std::thread::spawn(move || {
                let graph = match graph {
                    Some((_, graph)) => graph,
                    None => SeamRegionGraph::new(triangles.as_deref().unwrap())?,
                };
                let data = graph.preview(&marks, groups.as_deref())?;
                let check = if let (Some(positions), Some(triangles), Some(groups)) = (positions, triangles, groups) {
                    let failed = data.needs_seams(&positions, &triangles, &marks)?;
                    Some(Check::new(&data, &groups, failed))
                } else {
                    None
                };
                Ok((graph, Preview { data, check }))
            }),
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

impl Editor {
    pub(super) fn previewing_regions(&self) -> bool {
        self.uv_view.regions.enabled
            && self.uv_view.draft.is_none()
            && (self.uv_view.layout_job.is_none() || self.uv_view.pending_transform().is_some())
            && self.uv_view.seam_tool != SeamTool::Pin
            && self.layout_target().is_some()
            && !self.job_blocks_active()
    }

    pub(crate) fn seam_region_key(&self) -> Option<Key> {
        if !self.previewing_regions() {
            return None;
        }
        let path = self.active_seam_path().filter(|_| self.uv_view.seam_tool == SeamTool::Waypoints);
        Some(Key::new(self.layout_target()?, &self.uv_view.regions, path))
    }

    pub(super) fn suggested_seams(&self) -> Option<&[[u32; 2]]> {
        let regions = &self.uv_view.regions;
        if self.uv_view.seam_tool != SeamTool::Inspect {
            return None;
        }
        regions.data(self.seam_region_key()?)?;
        regions.suggestions.edges(regions.revision, regions.focus)
    }

    pub(super) fn region_data(&self) -> Option<&SeamRegions> {
        Some(&self.uv_view.regions.data(self.seam_region_key()?)?.data)
    }
}

impl Regions {
    fn data(&self, key: Key) -> Option<&Preview> {
        let (ready, result) = self.ready.as_ref()?;
        if *ready != key {
            return None;
        }
        result.as_ref().ok()
    }
}

impl super::UvView {
    pub(crate) fn seam_region_preview(&self, key: Option<Key>) -> Option<oxy_render::SeamRegionPreview<'_>> {
        let regions = &self.regions;
        let Preview { data, check } = regions.data(key?)?;
        let ids = check.as_ref().map_or(data.ids.as_slice(), |check| check.labels.as_slice());
        Some(oxy_render::SeamRegionPreview { ids, selected: regions.focus, revision: regions.revision })
    }
}
