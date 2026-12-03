use super::{CLICK_PT, DrawMode, Editor, Mirror, Vec2, Vec3};
use crate::editor::JobResult;
use oxy_mesh::contour::{self, Section};
use oxy_mesh::retopo::Cage;

impl Editor {
    pub(super) fn retopo_cut_contour(&mut self, start: Vec2, end: Vec2, background: bool) {
        if start.distance(end) < CLICK_PT * self.pixels_per_point.max(0.5) {
            self.status = "Drag a line across the source to cut a contour".into();
            return;
        }
        let size = self.canvas_size();
        let midpoint = (start + end) * 0.5;
        let Some((anchor, _)) = self.retopo_surface_at(midpoint) else {
            self.status = "The middle of the contour stroke missed the surface".into();
            return;
        };
        let ray = |p| self.camera.ray(self.canvas_local(p), size);
        let (a, da) = ray(start);
        let (b, db) = ray(end);
        let (_, through) = ray(midpoint);
        // Intersect both end rays with the screen-parallel plane at the hit.
        // Works for perspective and orthographic views.
        let point = |origin: Vec3, dir: Vec3| origin + dir * ((anchor - origin).dot(through) / dir.dot(through));
        let normal = (point(b, db) - point(a, da)).cross(through);
        let Some(retopo) = self.retopo.as_ref() else { return };
        let Some(mesh) = self.snapping_surface() else { return };
        let (surface, generation, revision, count) =
            (retopo.surface, retopo.generation, self.history.revision(), retopo.contour_points);
        let mirror = self.retopo_mirror();
        let cut = move |mesh: &oxy_mesh::Mesh| match mirror {
            Some(m) => contour::mirrored_ring(mesh, anchor, normal, count, m.cx, m.tol),
            None => contour::ring(mesh, anchor, normal, count).map(Section::Closed),
        };
        if background && mesh.triangle_count() > 250_000 {
            let mesh = mesh.clone();
            self.start_job("Cut retopology contour".into(), Vec::new(), move || {
                let section = cut(&mesh);
                Ok(JobResult::RetopoContour { surface, generation, revision, mirror, section })
            });
        } else {
            let section = cut(mesh);
            self.status = self.retopo_finish_contour(surface, generation, revision, mirror, section);
        }
    }

    pub(crate) fn retopo_finish_contour(
        &mut self,
        surface: u64,
        generation: u64,
        revision: u64,
        mirror: Option<Mirror>,
        section: Option<Section>,
    ) -> String {
        let Some(retopo) = self.retopo.as_ref() else { return "Retopology was closed".into() };
        if retopo.mode != DrawMode::Contour
            || retopo.surface != surface
            || retopo.generation != generation
            || revision != self.history.revision()
            || mirror != self.retopo_mirror()
        {
            return "Contour cancelled because the retopology changed".into();
        }
        let (ring, seam) = match section {
            Some(Section::Closed(ring)) => (ring, None),
            Some(Section::Mirrored(ring)) => (ring, mirror),
            None if mirror.is_some() => {
                return "Cut a closed contour that crosses the mirror plane at two seam points.".into();
            }
            None => return "The stroke did not cut a closed contour on the visible mesh".into(),
        };
        let count = retopo.contour_points;
        let expected = if seam.is_some() { count.next_multiple_of(2) } else { count };
        if ring.len() != expected {
            return "Contour cancelled because the point count changed".into();
        }
        let joined = if let Some(anchor) = retopo.guide.as_ref().filter(|anchor| {
            anchor.mirror == seam && anchor.matches(DrawMode::Contour, ring.len(), generation, revision)
        }) {
            let prior = anchor.points.clone();
            let attached = anchor.attached;
            self.status = "Could not bridge these contours. Cut a new strip on a single limb.".into();
            if !self
                .retopo_edit("Retopo: bridge contours", |_, cage| bridge(cage, &prior, &ring, attached, seam.is_some()))
            {
                return self.status.clone();
            }
            true
        } else {
            false
        };
        self.retopo_set_guide(DrawMode::Contour, ring, joined, seam);
        let label = if seam.is_some() { "Mirrored contour" } else { "Contour" };
        if joined {
            format!("{label} bridged with quads. Draw another cut to continue the strip.")
        } else {
            format!("{label} placed. Draw the next cut on the same limb to bridge it.")
        }
    }
}

fn bridge(cage: &mut Cage, prior: &[Vec3], ring: &[Vec3], attached: bool, mirrored: bool) -> bool {
    let n = ring.len();
    let Some(base) = (if attached {
        prior.iter().map(|p| cage.positions.iter().position(|q| p == q).map(|i| i as u32)).collect()
    } else {
        Some(append(cage, prior.iter().copied()))
    }) else {
        return false;
    };
    let ordered = align(prior, ring, mirrored);
    if prior.iter().zip(&ordered).all(|(a, b)| a.abs_diff_eq(*b, 1e-5)) {
        return false;
    }
    let next = append(cage, ordered.iter().copied());
    let center = (prior.iter().sum::<Vec3>() + ordered.iter().sum::<Vec3>()) / (2 * n) as f32;
    for i in 0..n {
        let j = (i + 1) % n;
        let outward = (prior[i] + prior[j] + ordered[j] + ordered[i]) * 0.25 - center;
        if cage.add_face(&[base[i], base[j], next[j], next[i]], outward).is_none() {
            return false;
        }
    }
    true
}

fn append(cage: &mut Cage, points: impl Iterator<Item = Vec3>) -> Vec<u32> {
    let start = cage.positions.len() as u32;
    for point in points {
        cage.add_vertex(point);
    }
    (start..cage.positions.len() as u32).collect()
}

fn align(prior: &[Vec3], ring: &[Vec3], mirrored: bool) -> Vec<Vec3> {
    let n = ring.len();
    let index = |i, start, reverse| if reverse { (start + n - i) % n } else { (start + i) % n };
    let cost = |start, reverse| {
        prior.iter().enumerate().map(|(i, &p)| p.distance_squared(ring[index(i, start, reverse)])).sum::<f32>()
    };
    // Keep both seam vertices aligned across successive rings, even if
    // the next cut is drawn from the opposite side or at another angle.
    let step = if mirrored { n / 2 } else { 1 };
    let (start, reverse) = [false, true]
        .into_iter()
        .flat_map(|reverse| (0..n).step_by(step).map(move |start| (start, reverse)))
        .filter(|&(start, reverse)| {
            !mirrored || (prior[1].x > prior[0].x) == (ring[index(1, start, reverse)].x > ring[start].x)
        })
        .min_by(|&(a, ar), &(b, br)| cost(a, ar).total_cmp(&cost(b, br)))
        .unwrap_or((0, false));
    (0..n).map(|i| ring[index(i, start, reverse)]).collect()
}
