//! A proposal belongs to one completed region preview and focus. It never
//! edits the mesh until the user explicitly accepts the displayed edges.
use super::{LayoutAction, Mesh, UvEditError};
use oxy_topo::unwrap::{SeamSuggestions, suggest_group_seams};
use std::thread::JoinHandle;

#[derive(Default)]
pub(super) struct Suggestions {
    scope: Option<(u64, Option<u32>)>,
    worker: Option<JoinHandle<Result<SeamSuggestions, UvEditError>>>,
    ready: Option<Result<SeamSuggestions, String>>,
}

impl Suggestions {
    pub(super) fn discard(&mut self) {
        self.scope = None;
        self.ready = None;
    }

    pub(super) fn edges(&self, revision: u64, focus: Option<u32>) -> Option<&[[u32; 2]]> {
        if self.scope != Some((revision, focus)) {
            return None;
        }
        Some(&self.ready.as_ref()?.as_ref().ok()?.edges)
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut egui::Ui,
        mesh: &Mesh,
        revision: u64,
        focus: Option<u32>,
    ) -> Option<LayoutAction> {
        let scope = Some((revision, focus));
        if self.scope != scope {
            self.discard();
        }
        if let Some(worker) = self.worker.take() {
            if !worker.is_finished() {
                self.worker = Some(worker);
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    if self.scope.is_some() {
                        ui.label("Finding seams…");
                        if ui.button("Cancel").clicked() {
                            self.discard();
                        }
                    } else {
                        ui.small("Finishing previous check…");
                    }
                });
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(32));
                return None;
            }
            if self.scope == scope {
                self.ready = Some(
                    worker
                        .join()
                        .map_err(|_| "Could not suggest seams.".to_owned())
                        .and_then(|r| r.map_err(|e| e.to_string())),
                );
            }
        }

        let mut action = None;
        let mut discard = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(result) = &self.ready {
                match result {
                    Ok(plan) => {
                        if !plan.edges.is_empty() {
                            let n = plan.edges.len();
                            ui.colored_label(
                                egui::Color32::from_rgb(117, 240, 104),
                                if n == 1 { "1 suggested edge".into() } else { format!("{n} suggested edges") },
                            );
                            if ui
                                .button("Mark suggested")
                                .on_hover_text(
                                    "Mark the green edges in one Undo step. Leaves UV coordinates unchanged.",
                                )
                                .clicked()
                            {
                                action = Some(LayoutAction::MarkSuggested);
                            }
                        }
                        if plan.unresolved > 0 {
                            ui.small(if plan.unresolved == 1 {
                                "1 region needs manual cuts".into()
                            } else {
                                format!("{} regions need manual cuts", plan.unresolved)
                            });
                        }
                    }
                    Err(message) => {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                }
                discard = ui.button("Dismiss").clicked();
            } else {
                let label = if focus.is_some() { "Suggest for region" } else { "Suggest seams" };
                if ui
                    .button(label)
                    .on_hover_text("Preview short openings in pink regions. Review the green edges before marking.")
                    .clicked()
                {
                    let positions = mesh.positions.clone();
                    let triangles = mesh.triangles.clone();
                    let groups = mesh.groups().to_vec();
                    let marks = mesh.uv_seams().to_vec();
                    self.scope = scope;
                    self.worker = Some(std::thread::spawn(move || {
                        suggest_group_seams(&positions, &triangles, &groups, &marks, focus)
                    }));
                    ui.ctx().request_repaint();
                }
            }
        });
        if discard {
            self.discard();
        }
        action
    }
}
