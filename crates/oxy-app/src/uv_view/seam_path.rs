//! Shortest paths along visible polygon edges. Each anchor has one search
//! tree, so moving the pointer only walks the proposed seam.

use super::{Editor, LayoutTarget, SEAM_PICK_PT, SeamTool, Vec2, seam_mirror};
use oxy_mesh::Mesh;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

fn edge(a: u32, b: u32) -> [u32; 2] {
    [a.min(b), a.max(b)]
}

fn traversable(mesh: &Mesh, key: [u32; 2], mark: bool) -> bool {
    if mesh.is_inner_edge(key) || mesh.uv_seams().binary_search(&key).is_ok() == mark {
        return false;
    }
    // Inspect the smaller fan so crossing a high-valence pole stays linear.
    let [mut a, mut b] = key;
    if mesh.vertex_triangles(a).iter().len() > mesh.vertex_triangles(b).iter().len() {
        std::mem::swap(&mut a, &mut b);
    }
    let mut sides = mesh.vertex_triangles(a).iter().filter(|&f| mesh.triangles[f as usize].contains(&b));
    matches!((sides.next(), sides.next(), sides.next()), (Some(i), Some(j), None)
        if !mesh.hidden()[i as usize] && !mesh.hidden()[j as usize])
}

struct Routes {
    start: u32,
    previous: Vec<u32>,
}

impl Routes {
    fn build(mesh: &Mesh, start: u32, mark: bool, first: u32, staged: &[[u32; 2]], cancelled: &AtomicBool) -> Self {
        // A new cut may terminate on an existing seam, but cannot pass
        // through it and turn a gap closure into a figure eight.
        let mut terminal = vec![false; mesh.vertex_count()];
        if mark {
            for &v in mesh.uv_seams().iter().flatten() {
                terminal[v as usize] = true;
            }
            if staged.is_empty() {
                terminal[start as usize] = false;
            }
        }
        let mut previous = vec![u32::MAX; mesh.vertex_count()];
        let mut distances = vec![f64::INFINITY; mesh.vertex_count()];
        // Reserve the draft vertices. Only its origin can be reached again,
        // as a destination, never as a shortcut through a previous leg.
        if !staged.is_empty() {
            for &v in staged.iter().flatten() {
                distances[v as usize] = 0.;
            }
            distances[first as usize] = f64::INFINITY;
            terminal[first as usize] = true;
        }
        distances[start as usize] = 0.;
        // Nonnegative distances sort by their bits. Break ties by vertex
        // number so previewing the same two endpoints is deterministic.
        let mut queue = BinaryHeap::from([Reverse((0_u64, start))]);
        while let Some(Reverse((bits, v))) = queue.pop() {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            let distance = f64::from_bits(bits);
            if terminal[v as usize] || distance > distances[v as usize] {
                continue;
            }
            let p = mesh.positions[v as usize].as_dvec3();
            for &w in &mesh.neighbors(v) {
                // When the first leg is a single edge, don't close by
                // walking straight back over it.
                if staged.len() == 1 && v == start && w == first {
                    continue;
                }
                let candidate = distance + p.distance(mesh.positions[w as usize].as_dvec3());
                if candidate < distances[w as usize] && traversable(mesh, edge(v, w), mark) {
                    distances[w as usize] = candidate;
                    previous[w as usize] = v;
                    queue.push(Reverse((candidate.to_bits(), w)));
                }
            }
        }
        Self { start, previous }
    }

    fn path(&self, mut end: u32) -> Option<Vec<[u32; 2]>> {
        let mut path = Vec::new();
        while end != self.start {
            let prev = *self.previous.get(end as usize)?;
            if prev == u32::MAX {
                return None;
            }
            path.push(edge(prev, end));
            end = prev;
        }
        Some(path)
    }
}

enum Search {
    Closed,
    Pending(mpsc::Receiver<Routes>),
    Ready(Routes),
}

pub(super) struct Pick {
    target: LayoutTarget,
    tool: SeamTool,
    mesh: Arc<Mesh>,
    // Vertex and cumulative edge count after reaching that vertex.
    points: Vec<(u32, usize)>,
    pub(super) edges: Vec<[u32; 2]>,
    pub(super) plane: Option<seam_mirror::Plane>,
    reflected: Option<Vec<[u32; 2]>>,
    queued: VecDeque<u32>,
    search: Search,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Pick {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Back,
    Close,
    Finish,
    Cancel,
}

impl Pick {
    fn new(target: LayoutTarget, tool: SeamTool, mesh: &Mesh, start: u32, plane: Option<seam_mirror::Plane>) -> Self {
        let mut pick = Self {
            target,
            tool,
            mesh: Arc::new(mesh.clone()),
            points: vec![(start, 0)],
            edges: Vec::new(),
            plane,
            reflected: Some(Vec::new()),
            queued: VecDeque::new(),
            search: Search::Closed,
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        pick.search_from_last();
        pick
    }

    pub(super) fn anchor(&self) -> u32 {
        self.points.last().unwrap().0
    }

    pub(super) fn vertices(&self) -> impl Iterator<Item = u32> + '_ {
        self.points.iter().map(|&(v, _)| v)
    }

    pub(super) fn draft_edges(&self) -> impl Iterator<Item = [u32; 2]> + '_ {
        self.edges.iter().chain(self.reflected.iter().flatten()).copied()
    }

    fn search_from_last(&mut self) {
        // Keep routing on the picked side. Only the overlay, region preview
        // and final history step need the reflected edges.
        if let Some(plane) = self.plane {
            self.reflected = plane.extra(&self.mesh, &self.edges);
        }
        self.cancelled.store(true, Ordering::Relaxed);
        let start = self.anchor();
        let first = self.points[0].0;
        if !self.edges.is_empty() && start == first {
            self.search = Search::Closed;
            self.queued.clear();
            return;
        }
        self.cancelled = Arc::new(AtomicBool::new(false));
        let stop = self.cancelled.clone();
        let mesh = self.mesh.clone();
        let staged = self.edges.clone();
        let mark = self.tool != SeamTool::Clear;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Routes::build(&mesh, start, mark, first, &staged, &stop));
        });
        self.search = Search::Pending(rx);
    }

    fn append(&mut self, v: u32, leg: Vec<[u32; 2]>) {
        self.edges.extend(leg);
        self.points.push((v, self.edges.len()));
        self.search_from_last();
    }

    fn back(&mut self) {
        if self.queued.pop_back().is_none() && self.points.len() > 1 {
            self.points.pop();
            self.edges.truncate(self.points.last().unwrap().1);
            self.search_from_last();
        }
    }

    pub(super) fn controls(&self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let idle = self.queued.is_empty();
            let has_path = !self.edges.is_empty();
            if ui.add_enabled(!idle || has_path, egui::Button::new("Back")).clicked() {
                action = Some(Action::Back);
            }
            if ui
                .add_enabled(
                    idle && has_path && matches!(self.search, Search::Ready(_)),
                    egui::Button::new("Close loop"),
                )
                .clicked()
            {
                action = Some(Action::Close);
            }
            if ui.add_enabled(idle && has_path && self.reflected.is_some(), egui::Button::new("Finish")).clicked() {
                action = Some(Action::Finish);
            }
            if ui.button("Cancel").clicked() {
                action = Some(Action::Cancel);
            }
        });
        let state = match self.search {
            Search::Closed => "Loop closed",
            Search::Pending(_) => "Finding paths…",
            Search::Ready(_) => "Click the next vertex",
        };
        if let Some(extra) = &self.reflected {
            ui.small(format!("{state} · {} edges", self.edges.len() + extra.len()));
        } else {
            ui.colored_label(ui.visuals().error_fg_color, "Mirror unavailable. Use Back or cancel this path.");
        }
        action
    }

    pub(super) fn searching(&self) -> bool {
        matches!(self.search, Search::Pending(_))
    }

    pub(super) fn preview(&self, v: u32) -> Option<Vec<[u32; 2]>> {
        match &self.search {
            Search::Ready(routes) => routes.path(v),
            Search::Closed | Search::Pending(_) => None,
        }
    }
}

impl Editor {
    pub(super) fn uv_vertex_at(&self, position: Vec2) -> Option<u32> {
        self.closest_uv_vertex(position, self.uv_triangle_at(position)?)
    }

    pub(super) fn closest_uv_vertex(&self, position: Vec2, tri: [u32; 3]) -> Option<u32> {
        tri.into_iter()
            .filter_map(|v| {
                let p = self.retopo_project(self.scene.active().mesh.positions[v as usize])?;
                let distance = p.distance(position);
                (distance <= SEAM_PICK_PT * self.pixels_per_point).then_some((distance, v))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, v)| v)
    }

    pub(super) fn active_seam_path(&self) -> Option<&Pick> {
        let pick = self.uv_view.seam_path.as_ref()?;
        (self.uv_view.seam_tool == pick.tool
            && self.layout_target() == Some(pick.target)
            && self.seam_mirror_plane() == pick.plane)
            .then_some(pick)
    }

    pub(super) fn pick_seam_path(&mut self, position: Vec2) -> bool {
        let Some(v) = self.uv_vertex_at(position) else { return false };
        let Some(target) = self.layout_target() else { return false };
        if self.job_blocks_active() {
            return true;
        }
        if let Some(pick) = self.active_seam_path() {
            if pick.tool != SeamTool::Waypoints && pick.anchor() == v {
                self.uv_view.seam_path = None;
            } else if pick.searching() {
                // Keep each waypoint in click order. Two-point tools only
                // need the most recent destination.
                let pick = self.uv_view.seam_path.as_mut().unwrap();
                if pick.tool != SeamTool::Waypoints {
                    pick.queued.clear();
                }
                pick.queued.push_back(v);
            } else {
                self.finish_seam_path(v);
            }
        } else {
            self.uv_view.seam_path =
                Some(Pick::new(target, self.uv_view.seam_tool, &self.scene.active().mesh, v, self.seam_mirror_plane()));
        }
        true
    }

    fn finish_seam_path(&mut self, end: u32) {
        let Some(pick) = self.uv_view.seam_path.as_mut() else { return };
        if matches!(pick.search, Search::Closed) {
            return;
        }
        let Some(edges) = pick.preview(end) else {
            pick.queued.clear();
            self.status = "No connected seam path. Choose another vertex or press Esc.".into();
            return;
        };
        if pick.tool == SeamTool::Waypoints {
            if !edges.is_empty() {
                pick.append(end, edges);
            }
            return;
        }
        self.uv_view.seam_path = None;
        self.apply_seam_edges(&edges, "path");
    }

    pub(super) fn waypoint_action(&mut self, action: Action) {
        let Some(pick) = self.active_seam_path() else { return };
        if pick.tool != SeamTool::Waypoints || self.job_blocks_active() {
            return;
        }
        match action {
            Action::Back => self.uv_view.seam_path.as_mut().unwrap().back(),
            Action::Cancel => self.uv_view.seam_path = None,
            Action::Close => self.finish_seam_path(pick.points[0].0),
            Action::Finish => {
                if !pick.queued.is_empty() || pick.edges.is_empty() || pick.reflected.is_none() {
                    return;
                }
                let mut pick = self.uv_view.seam_path.take().unwrap();
                pick.edges.extend(pick.reflected.take().unwrap());
                self.commit_seam_edges(&pick.edges, "path");
            }
        }
    }

    pub(super) fn sync_seam_path(&mut self, ui: &egui::Ui) {
        if self.uv_view.seam_path.is_none() {
            return;
        }
        if self.active_seam_path().is_none()
            || self.job_blocks_active()
            || ui.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.uv_view.seam_path = None;
            return;
        }
        let pick = self.uv_view.seam_path.as_mut().unwrap();
        let Search::Pending(rx) = &pick.search else { return };
        match rx.try_recv() {
            Ok(routes) => pick.search = Search::Ready(routes),
            Err(mpsc::TryRecvError::Empty) => {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.uv_view.seam_path = None;
                self.status = "Could not calculate the seam path".into();
                return;
            }
        }
        while let Some(pick) = self.uv_view.seam_path.as_mut() {
            if pick.searching() {
                ui.ctx().request_repaint();
                break;
            }
            let Some(end) = pick.queued.pop_front() else { break };
            self.finish_seam_path(end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    fn tube() -> (Mesh, [u32; 6]) {
        let mesh = primitives::lathe(&[(1., -1.), (1., 0.), (1., 1.)], 6, false, false);
        let equator =
            std::array::from_fn(|i| mesh.source_vertices().iter().position(|&v| v == 6 + i as u32).unwrap() as u32);
        (mesh, equator)
    }

    fn routes(mesh: &Mesh, start: u32, mark: bool) -> Routes {
        Routes::build(mesh, start, mark, start, &[], &AtomicBool::new(false))
    }

    #[test]
    fn closing_a_draft_cannot_retrace_a_single_edge_or_cross_a_previous_leg() {
        let (mesh, [a, b, c, d, e, f]) = tube();
        let build = |v, staged: &[[u32; 2]]| Routes::build(&mesh, v, true, a, staged, &AtomicBool::new(false));
        let one = build(b, &[edge(a, b)]);
        assert_eq!(one.path(a).unwrap().len(), 5);
        let two = build(c, &[edge(a, b), edge(b, c)]);
        assert!(two.path(b).is_none());
        assert_eq!(two.path(a).unwrap(), [edge(a, f), edge(f, e), edge(e, d), edge(d, c)]);
    }

    #[test]
    fn minimizes_surface_length_instead_of_edge_count_and_excludes_hidden_shortcuts() {
        let (mut mesh, [a, b, c, d, e, f]) = tube();
        mesh.positions[b as usize] *= 10.;
        let long_way = [edge(c, d), edge(d, e), edge(e, f), edge(f, a)];
        assert_eq!(routes(&mesh, a, true).path(c).unwrap(), long_way);
        // Hide one side of an edge along the shorter route.
        let face = mesh.vertex_triangles(e).iter().find(|&i| mesh.triangles[i as usize].contains(&f)).unwrap();
        let mut hidden = vec![false; mesh.triangle_count()];
        hidden[face as usize] = true;
        mesh.set_hidden(hidden);
        assert_eq!(routes(&mesh, a, true).path(c).unwrap(), [edge(c, b), edge(b, a)]);
        assert!(routes(&mesh, a, false).path(c).is_none());
    }

    #[test]
    fn finish_a_loop_without_retracing_or_crossing_an_existing_seam() {
        let (mut mesh, [a, b, c, d, e, f]) = tube();
        let rim = mesh
            .neighbors(b)
            .iter()
            .copied()
            .find(|&v| mesh.positions[v as usize].y > 0. && !mesh.is_inner_edge(edge(b, v)))
            .unwrap();
        assert!(mesh.set_uv_seam(edge(b, rim), true));
        let search = routes(&mesh, a, true);
        assert_eq!(search.path(b).unwrap(), [edge(a, b)], "can end on a mark");
        assert_eq!(search.path(c).unwrap(), [edge(c, d), edge(d, e), edge(e, f), edge(f, a)]);
        assert!(mesh.set_uv_seam(edge(a, b), true));
        assert!(mesh.set_uv_seam(edge(b, c), true));
        assert_eq!(routes(&mesh, a, false).path(c).unwrap(), [edge(b, c), edge(a, b)]);
        assert_eq!(routes(&mesh, a, true).path(c).unwrap().len(), 4);
        assert!(mesh.set_uv_seam(edge(d, e), true));
        assert!(routes(&mesh, a, true).path(c).is_none(), "no valid bridge");
    }
}
