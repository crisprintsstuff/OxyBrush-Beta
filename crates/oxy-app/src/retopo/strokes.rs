use super::{
    DrawMode, Editor, Mirror, Vec3, add_path_quad, add_path_vertex,
    strip::{Stroke, sample},
};
use crate::editor::JobResult;
use oxy_mesh::{
    Mesh,
    retopo::{Cage, corners},
};

pub struct StrokeSample {
    point: Vec3,
    normal: Vec3,
}

impl Editor {
    pub(super) fn retopo_draw_stroke(&mut self, stroke: Stroke, background: bool) {
        if stroke.points.len() < 2 {
            return;
        }
        if self.canvas != stroke.canvas || !stroke.matches(self) {
            self.status = "Stroke cancelled because the view or surface changed".into();
            return;
        }
        let Some(r) = self.retopo.as_ref() else { return };
        let Some(mesh) = self.snapping_surface() else { return };
        let (surface, generation, revision) = (r.surface, r.generation, self.history.revision());
        let segments = r.stroke_segments;
        let mirror = stroke.mirror;
        let project = move |mesh: &Mesh| project_stroke(mesh, &stroke, segments);
        if background && mesh.triangle_count() > 100_000 {
            let mesh = mesh.clone();
            self.start_job("Project retopology stroke".into(), Vec::new(), move || {
                Ok(JobResult::RetopoStroke { surface, generation, revision, mirror, samples: project(&mesh) })
            });
        } else {
            self.status = self.retopo_finish_stroke(surface, generation, revision, mirror, project(mesh));
        }
    }

    pub(crate) fn retopo_finish_stroke(
        &mut self,
        surface: u64,
        generation: u64,
        revision: u64,
        mirror: Option<Mirror>,
        samples: Option<Vec<StrokeSample>>,
    ) -> String {
        let mode = DrawMode::Strokes;
        let Some(r) = self.retopo.as_ref() else { return "Retopology was closed".into() };
        if r.mode != mode
            || r.surface != surface
            || r.generation != generation
            || self.history.revision() != revision
            || self.retopo_mirror() != mirror
        {
            return "Stroke cancelled because the retopology changed".into();
        }
        let Some(mut samples) = samples else { return "Part of the stroke missed the visible surface".into() };
        if samples.len() != r.stroke_segments + 1 {
            return "Stroke cancelled because the segment count changed".into();
        }
        let prior =
            r.guide.as_ref().filter(|g| g.mirror == mirror && g.matches(mode, samples.len(), generation, revision));
        if let Some(mirror) = mirror
            && mirror.path_crosses_plane(
                samples.iter().map(|s| s.point).chain(prior.into_iter().flat_map(|g| g.points.iter().copied())),
            )
        {
            return "Draw both boundaries on the same side of the mirror plane, or turn off Mirror across X.".into();
        }
        let Some(prior) = prior else {
            self.retopo_set_guide(mode, samples.into_iter().map(|s| s.point).collect(), false, mirror);
            return "Boundary placed. Draw the next stroke to bridge it.".into();
        };
        let distance = |(p, s): (&Vec3, &StrokeSample)| p.distance_squared(s.point);
        let forward: f32 = prior.points.iter().zip(&samples).map(distance).sum();
        let reverse: f32 = prior.points.iter().zip(samples.iter().rev()).map(distance).sum();
        if reverse < forward {
            samples.reverse();
        }
        let points = prior.points.clone();
        let attached = prior.attached;
        if !self.retopo_edit("Retopo: bridge strokes", |_, cage| bridge(cage, &points, attached, &samples, mirror)) {
            return "Could not bridge these strokes. Draw a line beside the last boundary.".into();
        }
        let quads = (samples.len() - 1) * if mirror.is_some() { 2 } else { 1 };
        self.retopo_set_guide(mode, samples.into_iter().map(|s| s.point).collect(), true, mirror);
        format!("Bridged the strokes with {quads} quads")
    }
}

fn project_stroke(mesh: &Mesh, stroke: &Stroke, segments: usize) -> Option<Vec<StrokeSample>> {
    let points = sample(&stroke.points, segments * 2)?;
    let mut samples = Vec::with_capacity(segments + 1);
    for (i, point) in points.into_iter().enumerate() {
        let hit = stroke.hit(mesh, point)?;
        // Check the points between vertices too, to catch gaps in the surface.
        if i % 2 == 0 {
            samples.push(StrokeSample { point: stroke.snap_to_mirror(hit.point), normal: hit.normal });
        }
    }
    Some(samples)
}

fn bridge(cage: &mut Cage, prior: &[Vec3], attached: bool, stroke: &[StrokeSample], mirror: Option<Mirror>) -> bool {
    let base: Vec<_> = if attached {
        let Some(vertices) = prior
            .iter()
            .map(|p| {
                let v = cage.positions.iter().position(|q| p == q)? as u32;
                let partner = match mirror {
                    Some(m) if p.x != m.cx => m.partner(cage, v)?,
                    _ => v,
                };
                Some([v, partner])
            })
            .collect()
        else {
            return false;
        };
        vertices
    } else {
        prior.iter().map(|&p| add_path_vertex(cage, p, mirror)).collect()
    };
    let top: Vec<_> = stroke.iter().map(|s| add_path_vertex(cage, s.point, mirror)).collect();
    for (i, samples) in stroke.windows(2).enumerate() {
        let a = prior[i];
        let b = prior[i + 1];
        let c = samples[0].point;
        let d = samples[1].point;
        let normal = samples[0].normal + samples[1].normal;
        let front = (b - a).cross(d - a).dot(normal);
        let back = (d - a).cross(c - a).dot(normal);
        if front * back <= 0.0 {
            return false;
        }
        let vertices = [base[i], base[i + 1], top[i + 1], top[i]];
        let Some(face) = add_path_quad(cage, vertices, normal, mirror) else { return false };
        // An extension must agree with both the source normal and the existing edge winding.
        if (corners(&cage.faces[face])[0] == base[i][0]) != (front > 0.0) {
            return false;
        }
    }
    true
}
