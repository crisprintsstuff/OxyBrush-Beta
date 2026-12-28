//! Read-only checks of committed UVs. Compute once per layout and model
//! revision. Both panes use the same triangle labels until a setting changes.
use super::*;

const LOW: Color32 = Color32::from_rgb(74, 161, 255);
const HIGH: Color32 = Color32::from_rgb(255, 128, 44);

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    #[default]
    Stretch,
    Overlap,
    Winding,
    Density,
}

#[derive(Default)]
struct Area {
    uv: f64,
    surface: f64,
    signed_uv: f64,
}

impl Area {
    fn add(&mut self, area: &Self) {
        self.uv += area.uv;
        self.surface += area.surface;
        self.signed_uv += area.signed_uv;
    }

    fn density(&self) -> f64 {
        if self.surface > 0.0 { (self.uv / self.surface).sqrt() } else { 0.0 }
    }
}

struct Report {
    review: UnwrapReview,
    density: Vec<f64>,
    clockwise: Vec<bool>,
    shells: HashMap<u32, Area>,
    total: Area,
}

impl Report {
    fn build(positions: &[glam::Vec3], triangles: &[[u32; 3]], corners: &[[Vec2; 3]], islands: &[u32]) -> Self {
        let mut review = oxy_topo::unwrap::review_layout(positions, triangles, corners);
        review.stretched.retain(|&i| islands[i] != 0);
        review.overlapping.retain(|&i| islands[i] != 0);
        let mut shells = HashMap::<u32, Area>::new();
        let mut total = Area::default();
        let mut clockwise = vec![false; triangles.len()];
        let mut density = vec![0.; triangles.len()];
        for (i, &id) in islands.iter().enumerate() {
            if id == 0 {
                continue;
            }
            let [a, b, c] = triangles[i].map(|v| positions[v as usize].as_dvec3());
            let [u, v, w] = corners[i].map(|p| p.as_dvec2());
            // Twice both areas, as in Average Island Scale. A mirrored
            // UV mapping still has positive texture coverage.
            let signed_uv = (v - u).perp_dot(w - u);
            let area = Area { surface: (b - a).cross(c - a).length(), uv: signed_uv.abs(), signed_uv };
            let value = area.density();
            if value.is_finite() && value > 0. {
                density[i] = value;
                clockwise[i] = signed_uv < 0.;
                total.add(&area);
                shells.entry(id).or_default().add(&area);
            }
        }
        Self { review, density, clockwise, shells, total }
    }
}

type Key = (Target, u64);

#[derive(Default)]
pub(super) struct Checks {
    open: bool,
    mode: Mode,
    reference: Option<u32>,
    job: Option<(Key, JoinHandle<Report>)>,
    ready: Option<(Key, Report)>,
    overlay: Option<Overlay>,
    controls_height: f32,
}

struct Overlay {
    mode: Mode,
    reference: Option<u32>,
    revision: u64,
    labels: Vec<u32>,
    // Draw only the flagged triangles when panning and zooming.
    flags: [Vec<usize>; 2],
    colors: [Color32; 2],
}

fn label(color: Color32) -> u32 {
    UvInspection::check_tint([color.r(), color.g(), color.b()])
}

impl Overlay {
    fn new(layout: &Layout, report: &Report, mode: Mode, reference: Option<u32>, revision: u64) -> Self {
        let mut flags = [Vec::new(), Vec::new()];
        let colors = match mode {
            Mode::Stretch => {
                flags[0].clone_from(&report.review.stretched);
                [STRETCH_COLOR, Color32::TRANSPARENT]
            }
            Mode::Overlap => {
                flags[0].clone_from(&report.review.overlapping);
                [OVERLAP_COLOR, Color32::TRANSPARENT]
            }
            Mode::Winding => {
                // A deliberately mirrored island is useful for texturing.
                // Separate it from a local change of winding within a shell.
                for (i, &shell) in layout.islands.iter().enumerate() {
                    if report.density[i] == 0. {
                        continue;
                    }
                    let reversed = report.clockwise[i];
                    let majority_reversed = report.shells[&shell].signed_uv < 0.;
                    if reversed != majority_reversed {
                        flags[0].push(i);
                    } else if reversed {
                        flags[1].push(i);
                    }
                }
                [HIGH, LOW]
            }
            Mode::Density => {
                let target = reference.and_then(|id| report.shells.get(&id)).unwrap_or(&report.total).density();
                for (i, &density) in report.density.iter().enumerate() {
                    if density > 0. && density < 0.8 * target {
                        flags[0].push(i);
                    } else if density > 1.25 * target {
                        flags[1].push(i);
                    }
                }
                [LOW, HIGH]
            }
        };
        let mut labels: Vec<_> = layout.islands.iter().map(|&id| u32::from(id != 0)).collect();
        for (indices, tint) in flags.iter().zip(colors) {
            for &i in indices {
                labels[i] = label(tint);
            }
        }
        Self { mode, reference, revision, labels, flags, colors }
    }

    fn faces(&self, layout: &Layout, index: usize) -> Hits {
        let faces = self.flags[index].iter().map(|&i| layout.polygons[i]).collect();
        Hits { faces, ..Default::default() }
    }
}

impl Layout {
    pub(super) fn highlights(
        &self,
        view: &edges::UvCanvas,
        [lo, hi]: [Vec2; 2],
        flags: [(&[usize], Color32); 2],
    ) -> egui::Mesh {
        let mut fill = egui::Mesh::default();
        for (indices, color) in flags {
            let tint = color.gamma_multiply(0.55);
            for &i in indices {
                if !self.hidden.is_empty() && !self.visible(i) {
                    continue;
                }
                let points @ [a, b, c] = self.corners[i];
                if a.min(b).min(c).cmple(hi).all() && a.max(b).max(c).cmpge(lo).all() {
                    let start = fill.vertices.len() as u32;
                    for point in points {
                        fill.colored_vertex(view.screen(point), tint);
                    }
                    fill.add_triangle(start, start + 1, start + 2);
                }
            }
        }
        fill
    }
}

impl Checks {
    pub(super) fn clear_overlay(&mut self) {
        self.overlay = None;
    }

    fn update(&mut self, ctx: &egui::Context, key: Key, layout: &Layout, mesh: &Mesh) {
        if let Some((old, _)) = self.ready.take_if(|(old, _)| *old != key) {
            if old.0 != key.0 {
                self.reference = None;
            }
            self.overlay = None;
        }
        if self.job.as_ref().is_some_and(|(_, job)| job.is_finished()) {
            let (source, job) = self.job.take().unwrap();
            if let Ok(report) = job.join() {
                if source == key {
                    self.ready = Some((key, report));
                }
            } else {
                self.open = false;
                return;
            }
        }
        if self.ready.is_none() && self.job.is_none() {
            let positions = mesh.positions.clone();
            let triangles = mesh.triangles.clone();
            let corners = layout.corners.clone();
            let islands = layout.islands.clone();
            let ctx = ctx.clone();
            self.job = Some((
                key,
                std::thread::spawn(move || {
                    let report = Report::build(&positions, &triangles, &corners, &islands);
                    ctx.request_repaint();
                    report
                }),
            ));
        }
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn controls(
        &mut self,
        ui: &mut Ui,
        layout: &Layout,
        selected: Option<u32>,
        revision: &mut u64,
    ) -> Option<(Hits, Modify)> {
        let Some((_, report)) = &self.ready else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.small("Checking UVs…");
            });
            return None;
        };
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.mode, Mode::Stretch, "Stretch")
                .on_hover_text("Directional stretch above 2:1");
            ui.selectable_value(&mut self.mode, Mode::Overlap, "Overlap")
                .on_hover_text("Both sides of overlapping UVs, excluding touching borders");
            ui.selectable_value(&mut self.mode, Mode::Winding, "Winding")
                .on_hover_text("Orange runs opposite the dominant UV area of a shell. Blue follows a clockwise shell, which may be intentionally mirrored.");
            ui.selectable_value(&mut self.mode, Mode::Density, "Density")
                .on_hover_text("Compare texel density on each triangle to the reference");
        });
        if self.mode == Mode::Density {
            if report.total.density() == 0. {
                self.overlay = None;
                ui.small("No measurable surface area.");
                return None;
            }
            self.reference = self.reference.filter(|id| report.shells.contains_key(id));
            let shell = selected.filter(|id| report.shells.contains_key(id));
            ui.horizontal_wrapped(|ui| {
                ui.label("Reference");
                if ui.selectable_label(self.reference.is_none(), "All").clicked() {
                    self.reference = None;
                }
                if ui
                    .add_enabled(shell.is_some(), egui::Button::new("Use shell").selected(self.reference.is_some()))
                    .on_disabled_hover_text("Select one UV shell to set the reference")
                    .on_hover_text("Use the selected shell's average density until the layout changes")
                    .clicked()
                {
                    self.reference = shell;
                }
                let area = self.reference.and_then(|id| report.shells.get(&id)).unwrap_or(&report.total);
                ui.small(format!("{:.4} tiles/unit", area.density()));
            });
        }
        if self.overlay.as_ref().is_none_or(|o| o.mode != self.mode || o.reference != self.reference) {
            *revision += 1;
            self.overlay = Some(Overlay::new(layout, report, self.mode, self.reference, *revision));
        }
        let overlay = self.overlay.as_ref().unwrap();
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            ui.small("Triangles");
            let mut button = |text: &str, index: usize| {
                let count = overlay.flags[index].len();
                let color = overlay.colors[index];
                let title = egui::RichText::new(format!("{text} ({count})")).color(color);
                if ui
                    .add_enabled(count > 0, egui::Button::new(title))
                    .on_hover_text("Triangle count. Select matching UV faces. Shift adds, Ctrl/Cmd removes.")
                    .clicked()
                {
                    let keys = ui.input(|i| i.modifiers);
                    pick =
                        Some((overlay.faces(layout, index), Modify::from_keys(keys.shift, keys.ctrl || keys.command)));
                }
            };
            match self.mode {
                Mode::Stretch => button("Select >2:1", 0),
                Mode::Overlap => button("Select overlaps", 0),
                Mode::Winding => {
                    button("Select opposite", 0);
                    button("Select mirrored", 1);
                }
                Mode::Density => {
                    button("Select <0.8×", 0);
                    button("Select >1.25×", 1);
                }
            }
        });
        if self.mode == Mode::Overlap && !report.review.overlap_complete {
            ui.small("Partial result. Overlap search reached its limit.");
        }
        pick
    }

    pub(super) fn inspection<'a>(&'a self, layout: &'a Layout, checker: bool) -> Option<UvInspection<'a>> {
        let overlay = self.overlay.as_ref()?;
        Some(UvInspection {
            islands: &overlay.labels,
            checker,
            selected: Some(UvInspection::CHECKS),
            draft: Some(UvDraft { corners: &layout.corners, revision: overlay.revision }),
        })
    }

    pub(super) fn paint(&self, painter: &egui::Painter, layout: &Layout, view: &edges::UvCanvas, [lo, hi]: [Vec2; 2]) {
        let Some(overlay) = &self.overlay else { return };
        let flags = std::array::from_fn(|i| (overlay.flags[i].as_slice(), overlay.colors[i]));
        let fill = layout.highlights(view, [lo, hi], flags);
        if !fill.indices.is_empty() {
            painter.add(egui::Shape::mesh(fill));
        }
    }
}

impl UvView {
    /// Return whether the user asked to frame the current selection.
    pub(super) fn inspection_controls(&mut self, ui: &mut Ui, mesh: Option<&Mesh>) -> bool {
        let selected = self.selection_count() > 0;
        let checks = &mut self.checks;
        let (Some(layout), Some(mesh), Some(target)) = (&self.layout, mesh, self.target) else {
            checks.overlay = None;
            return false;
        };
        if layout.count == 0 {
            checks.overlay = None;
            return false;
        }
        let frame = ui
            .horizontal_wrapped(|ui| {
                ui.small(format!("{} UV islands", layout.count));
                if ui
                    .add(egui::Button::new("UV checks").small().selected(checks.open))
                    .on_hover_text("Check UV stretch, overlap, winding and texel density")
                    .clicked()
                {
                    checks.open = !checks.open;
                }
                ui.add_enabled(selected, egui::Button::new("Frame selected").small())
                    .on_hover_text("Frame the selection in UV view and on the model")
                    .on_disabled_hover_text("Select UV points, edges, faces or shells")
                    .clicked()
            })
            .inner;
        if !checks.open {
            checks.ready = None;
            checks.overlay = None;
            checks.reference = None;
            checks.controls_height = 0.;
            return frame;
        }
        checks.update(ui.ctx(), (target, mesh.edit_version()), layout, mesh);
        let shell = match (self.component, self.selected.as_slice()) {
            (Component::Shell, [id]) => Some(*id),
            _ => None,
        };
        let pick = checks.controls(ui, layout, shell, &mut self.next_draft);
        if checks.ready.is_some() {
            checks.controls_height = ui.min_rect().height();
        } else {
            // Keep the canvas steady while recomputing after a UV edit.
            ui.set_min_height(checks.controls_height);
        }
        if let Some((hits, change)) = pick {
            self.set_component(Component::Face);
            self.select_hits(hits, change);
        }
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn uv_checks_density_uses_absolute_area_and_excludes_unmapped_and_flat_model_faces() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X * 2.0];
        let triangles = [[0, 1, 2], [0, 1, 2], [0, 1, 2], [0, 3, 2], [0, 1, 2], [0, 1, 3]];
        let layout = Layout::build(
            triangles.to_vec(),
            vec![
                [Vec2::ZERO, Vec2::X, Vec2::Y],
                [Vec2::ZERO, Vec2::Y, Vec2::X],
                [Vec2::ZERO, Vec2::X * 0.5, Vec2::Y * 0.5],
                [Vec2::ZERO, Vec2::X * 4., Vec2::Y * 2.],
                [Vec2::ZERO; 3],
                [Vec2::ZERO, Vec2::X, Vec2::Y],
            ],
        );
        let report = Report::build(&positions, &triangles, &layout.corners, &layout.islands);
        assert_eq!(report.density, [1., 1., 0.5, 2., 0., 0.]);
        assert_eq!(report.total.density(), (10.25_f64 / 5.).sqrt());
        let reference = Some(layout.islands[0]);
        let overlay = Overlay::new(&layout, &report, Mode::Density, reference, 1);
        assert_eq!(overlay.labels, [1, 1, label(LOW), label(HIGH), 0, 1]);
        assert_eq!(overlay.flags.each_ref().map(Vec::len), [1, 1]);
        assert_eq!(overlay.faces(&layout, 0).faces, HashSet::from([2]));
        assert_eq!(overlay.faces(&layout, 1).faces, HashSet::from([3]));
    }

    #[test]
    #[ignore = "set OXY_UV_MODEL to a local character OBJ"]
    fn uv_checks_winding_on_remeshed_character() {
        let path = std::path::PathBuf::from(std::env::var_os("OXY_UV_MODEL").unwrap());
        let (_, m) = oxy_io::import_pieces(&path).unwrap().into_iter().max_by_key(|(_, m)| m.triangle_count()).unwrap();
        let source = oxy_mesh::topo::repair_import(&m, oxy_mesh::topo::ImportRepairAction::Faces, 500000)
            .unwrap()
            .mesh
            .unwrap_or(m);
        for target_faces in [25_000, 100_000] {
            let opts = oxy_topo::AutoRetopoOptions { target_faces, ..Default::default() };
            let mesh = oxy_topo::auto_retopo(&source, opts).unwrap();
            let uv = oxy_topo::unwrap::unwrap_and_pack(&mesh.positions, &mesh.triangles, &[]).unwrap();
            let layout = Layout::build_polygons(mesh.triangles.clone(), uv.corners.clone(), mesh.quad_diagonals_ref());
            let report = Report::build(&mesh.positions, &mesh.triangles, &layout.corners, &layout.islands);
            let overlay = Overlay::new(&layout, &report, Mode::Winding, None, 1);
            println!(
                "{} target, {} triangles, {} opposite, {} mirrored, {} stretched, {} overlapping",
                target_faces,
                mesh.triangle_count(),
                overlay.flags[0].len(),
                overlay.flags[1].len(),
                report.review.stretched.len(),
                report.review.overlapping.len()
            );
            assert_eq!(layout.corners, uv.corners);
            assert!(report.review.overlap_complete);
            assert!(report.review.overlapping.is_empty());
            // Reverse a whole shell. A mirror changes the absolute winding
            // and preserves the distinction between the two sides of a fold.
            let (&shell, _) = report.shells.iter().max_by(|a, b| a.1.surface.total_cmp(&b.1.surface)).unwrap();
            let mut mirrored = layout.corners.clone();
            for (tri, &id) in mirrored.iter_mut().zip(&layout.islands) {
                if id == shell {
                    for p in tri {
                        p.x = -p.x;
                    }
                }
            }
            let check = Report::build(&mesh.positions, &mesh.triangles, &mirrored, &layout.islands);
            let other = Overlay::new(&layout, &check, Mode::Winding, None, 2);
            assert_eq!(overlay.flags[0], other.flags[0]);
            assert_ne!(overlay.flags[1], other.flags[1]);
        }
    }

    #[test]
    fn uv_checks_distinguish_local_reversals_from_mirrored_shells() {
        let p = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::ONE, Vec3::Z, Vec3::X * 2., Vec3::Y * 2.];
        let triangles = [[0, 1, 2], [1, 3, 2], [4, 5, 6], [0, 2, 4]];
        for mirror in [1., -1.] {
            let mut uv = vec![
                [Vec2::ZERO, Vec2::X, Vec2::Y],
                [Vec2::X, Vec2::splat(0.4), Vec2::Y],
                [Vec2::ZERO, Vec2::Y, Vec2::X].map(|v| v + Vec2::splat(2.)),
                [Vec2::ZERO; 3],
            ];
            for tri in &mut uv[..2] {
                for v in tri {
                    v.x *= mirror;
                }
            }
            let layout = Layout::build_polygons(triangles.to_vec(), uv.clone(), &[[1, 2]].into_iter().collect());
            let report = Report::build(&p, &triangles, &layout.corners, &layout.islands);
            let overlay = Overlay::new(&layout, &report, Mode::Winding, None, 1);
            assert_eq!(overlay.flags[0], [1]);
            assert_eq!(overlay.flags[1], if mirror > 0. { vec![2] } else { vec![0, 2] });
            assert_eq!(overlay.labels[1], label(HIGH));
            assert_eq!(overlay.labels[2], label(LOW));
            assert_eq!(overlay.labels[3], 0);
            let hits = overlay.faces(&layout, 0);
            assert_eq!(layout.face_triangles(&hits.faces).collect::<Vec<_>>(), [0, 1]);
            assert_eq!(layout.corners, uv);
        }
    }

    #[test]
    fn uv_checks_distinguish_stretch_from_overlap_and_only_select_whole_polygons() {
        let p = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y];
        let triangles = [[0, 1, 2], [1, 3, 2]];
        let uv = vec![[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::X, Vec2::splat(0.51), Vec2::Y]];
        let layout = Layout::build_polygons(triangles.to_vec(), uv, &[[1, 2]].into_iter().collect());
        let report = Report::build(&p, &triangles, &layout.corners, &layout.islands);
        let stretch = Overlay::new(&layout, &report, Mode::Stretch, None, 1);
        let overlap = Overlay::new(&layout, &report, Mode::Overlap, None, 2);
        assert_eq!(stretch.labels, [1, label(STRETCH_COLOR)]);
        assert_eq!(overlap.labels, [1, 1]);
        assert!(report.review.overlap_complete);
        let hits = stretch.faces(&layout, 0);
        assert_eq!(layout.face_triangles(&hits.faces).collect::<Vec<_>>(), [0, 1]);
    }

    #[test]
    fn uv_checks_reject_stale_geometry_and_recompute_after_a_move() {
        let ctx = egui::Context::default();
        let mut mesh = Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]]);
        let layout = Layout::build(mesh.triangles.clone(), vec![[Vec2::ZERO, Vec2::X, Vec2::Y]]);
        let target = Target { document: 1, piece: 1, topology: mesh.topology_version(), uv: mesh.uv_version() };
        let mut checks = Checks::default();
        checks.update(&ctx, (target, mesh.edit_version()), &layout, &mesh);
        mesh.replace_positions(vec![Vec3::ZERO, Vec3::X * 4., Vec3::Y]);
        let current = (target, mesh.edit_version());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while checks.ready.is_none() {
            assert!(std::time::Instant::now() < deadline);
            checks.update(&ctx, current, &layout, &mesh);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let (key, report) = checks.ready.as_ref().unwrap();
        assert!(*key == current);
        assert_eq!(report.review.stretched, [0]);
        assert_eq!(report.total.density(), 0.5);
        checks.update(&ctx, current, &layout, &mesh);
        assert!(checks.job.is_none());
    }
}
