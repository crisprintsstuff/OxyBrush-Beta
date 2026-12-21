//! Shortest paths along visible polygon edges. Each anchor has one search
//! tree, so moving the pointer only walks the proposed seam.

use super::{Editor, LayoutTarget, SEAM_PICK_PT, SeamTool, Vec2};
use oxy_mesh::Mesh;
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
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
    fn build(mesh: &Mesh, start: u32, mark: bool, cancelled: &AtomicBool) -> Self {
        // A new cut may terminate on an existing seam, but cannot pass
        // through it and turn a gap closure into a figure eight.
        let mut terminal = vec![false; mesh.vertex_count()];
        if mark {
            for &v in mesh.uv_seams().iter().flatten() {
                terminal[v as usize] = true;
            }
            terminal[start as usize] = false;
        }
        let mut previous = vec![u32::MAX; mesh.vertex_count()];
        let mut distances = vec![f64::INFINITY; mesh.vertex_count()];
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
    Pending(mpsc::Receiver<Routes>),
    Ready(Routes),
}

pub(super) struct Pick {
    target: LayoutTarget,
    tool: SeamTool,
    pub(super) start: u32,
    end: Option<u32>,
    search: Search,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Pick {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Pick {
    pub(super) fn searching(&self) -> bool {
        matches!(self.search, Search::Pending(_))
    }

    pub(super) fn preview(&self, v: u32) -> Option<Vec<[u32; 2]>> {
        match &self.search {
            Search::Ready(routes) => routes.path(v),
            Search::Pending(_) => None,
        }
    }
}

impl Editor {
    pub(super) fn uv_vertex_at(&self, position: Vec2) -> Option<u32> {
        self.uv_triangle_at(position)?
            .into_iter()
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
        (self.uv_view.seam_tool == pick.tool && self.layout_target() == Some(pick.target)).then_some(pick)
    }

    pub(super) fn pick_seam_path(&mut self, position: Vec2) -> bool {
        let Some(v) = self.uv_vertex_at(position) else { return false };
        let Some(target) = self.layout_target() else { return false };
        if self.job_blocks_active() {
            return true;
        }
        if let Some(pick) = self.active_seam_path() {
            if pick.start == v {
                self.uv_view.seam_path = None;
            } else if pick.searching() {
                // A quick second click is valid even before the first preview.
                self.uv_view.seam_path.as_mut().unwrap().end = Some(v);
            } else {
                self.finish_seam_path(v);
            }
        } else {
            let tool = self.uv_view.seam_tool;
            let mesh = self.scene.active().mesh.clone();
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = cancelled.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(Routes::build(&mesh, v, tool == SeamTool::Mark, &stop));
            });
            self.uv_view.seam_path =
                Some(Pick { target, tool, start: v, end: None, search: Search::Pending(rx), cancelled });
        }
        true
    }

    fn finish_seam_path(&mut self, end: u32) {
        let Some(edges) = self.active_seam_path().and_then(|pick| pick.preview(end)) else {
            self.status = "No connected seam path. Shift+click another vertex or press Esc.".into();
            return;
        };
        self.uv_view.seam_path = None;
        self.apply_seam_edges(&edges, "path");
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
        if let Some(end) = pick.end.take() {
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
        Routes::build(mesh, start, mark, &AtomicBool::new(false))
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
