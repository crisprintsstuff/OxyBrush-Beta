//! Cache screen-space cage fragments for both the overlay and its picking.
use super::{CageView, VisibleEdge, edge_fraction};
use crate::editor::Editor;
use glam::{Mat4, Vec2, Vec3};
use oxy_doc::Piece;
use oxy_mesh::raycast::RaycastIndex;
use oxy_mesh::retopo::{Cage, corners, ear_clip, polygon_normal};
use rayon::prelude::*;

// Use finer samples where there may be independently moving foreground pieces.
const SCULPT_STEP_PX: f32 = 28.0;
const OCCLUDER_STEP_PX: f32 = 10.0;
const MAX_EDGE_STEPS: usize = 96;
const MAX_FACE_DEPTH: u32 = 5;
const CUT_STEPS: u32 = 5;

#[derive(Clone, Copy)]
struct Fit {
    normal: Vec3,
    // A straight cage chord dips below a curved live surface. Allow a bounded
    // normal separation for similarly oriented source triangles only.
    span: f32,
}

#[derive(Clone, Copy)]
struct Sample {
    world: Vec3,
    pixel: Vec2,
    visible: bool,
}

struct Occluder<'a> {
    piece: &'a Piece,
    index: &'a RaycastIndex,
    source: bool,
    bounds: Option<[Vec2; 2]>,
}

struct View<'a> {
    projection: Mat4,
    inverse: Mat4,
    origin: Vec2,
    size: Vec2,
    tolerance: f32,
    occluders: Vec<Occluder<'a>>,
}

impl View<'_> {
    fn project(&self, point: Vec3) -> Option<(Vec2, Vec2)> {
        let clip = self.projection * point.extend(1.0);
        if clip.w <= 0.0 {
            return None;
        }
        let ndc = clip.truncate().truncate() / clip.w;
        let pixel = self.origin + (ndc * Vec2::new(0.5, -0.5) + Vec2::splat(0.5)) * self.size;
        pixel.is_finite().then_some((ndc, pixel))
    }

    fn sample(&self, world: Vec3, fit: Option<Fit>) -> Option<Sample> {
        let (ndc, pixel) = self.project(world)?;
        let on_screen = (pixel - self.origin).cmpge(Vec2::splat(-50.0)).all()
            && (pixel - self.origin).cmple(self.size + Vec2::splat(50.0)).all();
        let visible = on_screen && self.unblocked(world, ndc, pixel, fit);
        Some(Sample { world, pixel, visible })
    }

    fn unblocked(&self, world: Vec3, ndc: Vec2, pixel: Vec2, fit: Option<Fit>) -> bool {
        let eye = self.inverse.project_point3(ndc.extend(0.0));
        let end = self.inverse.project_point3(ndc.extend(1.0));
        let direction = (end - eye).normalize();
        let depth = (world - eye).dot(direction);
        self.occluders.iter().all(|occluder| {
            if occluder.bounds.is_some_and(|[min, max]| !pixel.cmpge(min).all() || !pixel.cmple(max).all()) {
                return true;
            }
            let tolerance = if occluder.source { self.tolerance } else { 1e-5 };
            let mesh = &occluder.piece.mesh;
            let Some(hit) = occluder.index.first_view_hit(mesh, eye, direction, depth - tolerance) else {
                return true;
            };
            occluder.source
                && fit.is_some_and(|fit| {
                    let distance = depth - hit.t;
                    distance <= fit.span * 0.65
                        && distance * direction.dot(fit.normal).abs() <= fit.span * 0.22
                        && hit.normal.dot(fit.normal) >= 0.6
                })
        })
    }

    fn step(&self, pixels: &[Vec2]) -> f32 {
        if self.occluders.iter().all(|o| o.source) {
            return SCULPT_STEP_PX;
        }
        let min = pixels.iter().copied().fold(Vec2::splat(f32::INFINITY), Vec2::min);
        let max = pixels.iter().copied().fold(Vec2::splat(f32::NEG_INFINITY), Vec2::max);
        if self
            .occluders
            .iter()
            .any(|o| !o.source && o.bounds.is_none_or(|[lo, hi]| min.cmple(hi).all() && max.cmpge(lo).all()))
        {
            OCCLUDER_STEP_PX
        } else {
            SCULPT_STEP_PX
        }
    }

    fn bounds(&self, piece: &Piece) -> Option<[Vec2; 2]> {
        let bounds = piece.mesh.bounds();
        let mut lo = Vec2::splat(f32::INFINITY);
        let mut hi = Vec2::splat(f32::NEG_INFINITY);
        for x in [bounds.min.x, bounds.max.x] {
            for y in [bounds.min.y, bounds.max.y] {
                for z in [bounds.min.z, bounds.max.z] {
                    let (_, pixel) = self.project(Vec3::new(x, y, z))?;
                    lo = lo.min(pixel);
                    hi = hi.max(pixel);
                }
            }
        }
        Some([lo - Vec2::ONE, hi + Vec2::ONE])
    }

    // Return the last visible point at a known change in visibility.
    fn cut(&self, mut clear: Sample, mut covered: Sample, fit: Fit) -> Sample {
        for _ in 0..CUT_STEPS {
            let Some(sample) = self.sample(clear.world.midpoint(covered.world), Some(fit)) else { break };
            if sample.visible {
                clear = sample;
            } else {
                covered = sample;
            }
        }
        clear
    }

    fn edge(&self, vertices: [u32; 2], ends: [Sample; 2], fit: Fit) -> Vec<VisibleEdge> {
        let pixels = ends.map(|s| s.pixel);
        let distance = pixels[0].distance(pixels[1]);
        if distance < 1e-4 {
            return Vec::new();
        }
        let step = self.step(&pixels);
        let minimum = if step == OCCLUDER_STEP_PX { 2 } else { 1 };
        let steps = ((distance / step).ceil() as usize).clamp(minimum, MAX_EDGE_STEPS);
        let mut fragments = Vec::new();
        let mut previous = ends[0];
        let mut start = previous.visible.then_some(previous);
        for i in 1..=steps {
            let Some(current) = (if i == steps {
                Some(ends[1])
            } else {
                self.sample(ends[0].world.lerp(ends[1].world, i as f32 / steps as f32), Some(fit))
            }) else {
                continue;
            };
            if current.visible && !previous.visible {
                start = Some(self.cut(current, previous, fit));
            } else if !current.visible
                && previous.visible
                && let Some(from) = start.take()
            {
                let to = self.cut(previous, current, fit);
                push_edge(&mut fragments, vertices, pixels, from.pixel, to.pixel);
            }
            previous = current;
        }
        if let Some(from) = start {
            push_edge(&mut fragments, vertices, pixels, from.pixel, ends[1].pixel);
        }
        fragments
    }

    fn face(&self, triangle: [Sample; 3], fit: Fit, step: f32, depth: u32, out: &mut Vec<[Vec2; 3]>) {
        let pixels = triangle.map(|s| s.pixel);
        let span = pixels[0].distance(pixels[1]).max(pixels[1].distance(pixels[2])).max(pixels[2].distance(pixels[0]));
        if depth < MAX_FACE_DEPTH && span > step {
            let [a, b, c] = triangle;
            let Some(ab) = self.sample(a.world.midpoint(b.world), Some(fit)) else { return };
            let Some(bc) = self.sample(b.world.midpoint(c.world), Some(fit)) else { return };
            let Some(ca) = self.sample(c.world.midpoint(a.world), Some(fit)) else { return };
            let start = out.len();
            for child in [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]] {
                self.face(child, fit, step, depth + 1, out);
            }
            if out.get(start..).is_some_and(|fragments| {
                fragments
                    == [
                        [a.pixel, ab.pixel, ca.pixel],
                        [ab.pixel, b.pixel, bc.pixel],
                        [ca.pixel, bc.pixel, c.pixel],
                        [ab.pixel, bc.pixel, ca.pixel],
                    ]
            }) {
                out.truncate(start);
                out.push(pixels);
            }
            return;
        }
        let mut clipped = [Vec2::ZERO; 4];
        let mut len = 0;
        for i in 0..3 {
            let a = triangle[i];
            let b = triangle[(i + 1) % 3];
            if a.visible {
                clipped[len] = a.pixel;
                len += 1;
            }
            if a.visible != b.visible {
                clipped[len] = if a.visible { self.cut(a, b, fit) } else { self.cut(b, a, fit) }.pixel;
                len += 1;
            }
        }
        for i in 2..len {
            out.push([clipped[0], clipped[i - 1], clipped[i]]);
        }
    }
}

fn push_edge(out: &mut Vec<VisibleEdge>, vertices: [u32; 2], pixels: [Vec2; 2], start: Vec2, end: Vec2) {
    let range = [start, end].map(|p| edge_fraction(pixels[0], pixels[1], p));
    if range[1] > range[0] {
        out.push(VisibleEdge { vertices, points: [start, end], range });
    }
}

pub(super) fn compute(
    editor: &Editor,
    cage: &Cage,
    pieces: &[&Piece],
    indices: &[RaycastIndex],
    source: Option<u64>,
) -> CageView {
    let camera = editor.camera;
    let size = editor.canvas_size();
    let projection = camera.view_projection(size.x / size.y);
    let mut view = View {
        projection,
        inverse: projection.inverse(),
        origin: Vec2::new(editor.canvas[0], editor.canvas[1]),
        size,
        tolerance: 1e-6,
        occluders: Vec::new(),
    };
    for (&piece, index) in pieces.iter().zip(indices) {
        let is_source = Some(piece.id) == source;
        if is_source {
            view.tolerance = (piece.mesh.bounds().extent().length() * 2e-3).max(1e-6);
        }
        view.occluders.push(Occluder { piece, index, source: is_source, bounds: view.bounds(piece) });
    }
    let mut facing = vec![true; cage.positions.len()];
    for face in &cage.faces {
        for &vertex in corners(face) {
            facing[vertex as usize] = false;
        }
    }
    let eye = camera.eye();
    let forward = camera.forward();
    let fits: Vec<_> = cage
        .faces
        .iter()
        .map(|face| {
            let vertices = corners(face);
            let points: Vec<_> = vertices.iter().map(|&v| cage.positions[v as usize]).collect();
            let normal = polygon_normal(&points).normalize_or_zero();
            let toward = if camera.orthographic { -forward } else { eye - points[0] };
            if normal.dot(toward) <= 0.0 {
                return None;
            }
            for &v in vertices {
                facing[v as usize] = true;
            }
            let span =
                points.iter().zip(points.iter().cycle().skip(1)).map(|(&a, &b)| a.distance(b)).fold(0.0, f32::max);
            Some(Fit { normal, span })
        })
        .collect();
    let samples: Vec<_> = cage
        .positions
        .par_iter()
        .zip(facing)
        .map(|(&world, facing)| facing.then(|| view.sample(world, None)).flatten())
        .collect();
    let screen = samples.iter().map(|sample| sample.filter(|s| s.visible).map(|s| s.pixel)).collect();
    let mut edges: Vec<_> = cage
        .edge_faces()
        .into_par_iter()
        .flat_map_iter(|(vertices @ [a, b], faces)| {
            let Some(fit) = faces.iter().filter_map(|&f| fits[f]).next() else { return Vec::new() };
            let [Some(a), Some(b)] = [samples[a as usize], samples[b as usize]] else { return Vec::new() };
            view.edge(vertices, [a, b], fit)
        })
        .collect();
    edges.sort_unstable_by(|a, b| a.vertices.cmp(&b.vertices).then_with(|| a.range[0].total_cmp(&b.range[0])));
    let faces = cage
        .faces
        .par_iter()
        .zip(fits)
        .map(|(face, fit)| {
            let mut out = Vec::new();
            let Some(fit) = fit else { return out };
            let triangles = match face.corners[..] {
                [a, b, c] => vec![[a, b, c]],
                [a, b, c, d] => vec![[a, b, c], [a, c, d]],
                _ => ear_clip(&cage.positions, &face.corners),
            };
            for vertices in triangles {
                if let [Some(a), Some(b), Some(c)] = vertices.map(|v| samples[v as usize]) {
                    let step = view.step(&[a.pixel, b.pixel, c.pixel]);
                    view.face([a, b, c], fit, step, 0, &mut out);
                }
            }
            out
        })
        .collect();
    CageView { screen, faces, edges }
}
