//! The Paint Groups brush: paint face groups with a stroke, as you would
//! paint a mask. Each stroke makes a new group; Alt grows the group where
//! the stroke starts; Shift smooths the borders between groups. Symmetry and "Front faces only" apply. The whole
//! stroke is one undo step (a face edit, architecture invariant 4; a Shift
//! stroke also moves points, recorded with it as one step).

/// How far a Shift dab moves border points toward a smooth line, per dab.
const SMOOTH_STRENGTH: f32 = 0.5;

use crate::editor::{CurveSelectionTarget, Drag, Editor, SelectAction, SelectShape};
use glam::{Vec2, Vec3};
use oxy_mesh::RayHit;
use rayon::prelude::*;

/// Dabs along the path, as a share of the brush radius, so a fast stroke
/// leaves no gaps between pointer events.
const SPACING: f32 = 0.3;

pub(crate) fn new_group(groups: &[u32]) -> u32 {
    groups.iter().copied().max().map_or(1, |group| group.saturating_add(1))
}

impl Editor {
    pub(crate) fn start_group_selection(&mut self, point: Vec2, shape: SelectShape, group: Option<u32>) {
        if let Some(original) = self.active_link_source() {
            self.status = format!("This is a linked copy of {original}: sculpt {original}, or Unlink this copy first");
            self.drag = Drag::Orbit;
            return;
        }
        let action = SelectAction::PaintGroup { piece: self.scene.active().id, group };
        if shape == SelectShape::Curve {
            self.start_select_curve(CurveSelectionTarget::Selection(action), point);
        } else {
            self.drag = Drag::Select { action, points: vec![point], shape, click_group: None, pan_from: None };
        }
    }

    /// Fill one group from the projected centres of visible faces.
    pub(crate) fn paint_group_region(&mut self, id: u64, group: Option<u32>, inside: impl Fn(Vec2) -> bool + Sync) {
        let Some(piece) = self.scene.try_active().filter(|piece| piece.id == id && piece.visible) else { return };
        if self.job_blocks_active() || self.active_link_source().is_some() {
            self.status = "The active piece cannot be group painted right now".into();
            return;
        }
        let mesh = &piece.mesh;
        let mut groups = mesh.groups().to_vec();
        let group = group.unwrap_or_else(|| new_group(&groups));
        let camera = self.camera;
        let size = self.canvas_size();
        let project = camera.view_projection(size.x / size.y);
        let eye = camera.eye();
        let forward = camera.forward();
        let front = self.front_faces_only;
        let center = self.symmetry_center();
        let transforms = self.symmetry().transforms();
        let count: usize = groups
            .par_iter_mut()
            .enumerate()
            .map(|(i, current)| {
                if mesh.hidden()[i] || *current == group {
                    return 0;
                }
                let [a, b, c] = mesh.triangles[i].map(|v| mesh.positions[v as usize]);
                let midpoint = (a + b + c) / 3.0;
                let normal = if front { (b - a).cross(c - a) } else { Vec3::ZERO };
                let selected = transforms.iter().any(|t| {
                    let p = center + *t * (midpoint - center);
                    let direction = if camera.orthographic { forward } else { p - eye };
                    if front && (*t * normal).dot(direction) >= 0.0 {
                        return false;
                    }
                    let clip = project * p.extend(1.0);
                    if clip.w <= 0.0 {
                        return false;
                    }
                    let ndc = clip.truncate() / clip.w;
                    inside((Vec2::new(ndc.x, -ndc.y) + Vec2::ONE) * size * 0.5)
                });
                if selected {
                    *current = group;
                }
                usize::from(selected)
            })
            .sum();
        if count != 0 {
            self.edit_faces("Paint groups", |mesh| mesh.set_groups(groups));
            self.view.show_groups = true;
        }
    }

    /// Start a Paint Groups stroke at `hit` (ray direction `d`). `grow`
    /// (Alt) paints the group of the face under the pointer instead of a
    /// new one.
    pub(crate) fn start_group_paint(&mut self, hit: RayHit, d: Vec3, grow: bool) {
        let mesh = &self.scene.active().mesh;
        let before = mesh.groups().to_vec();
        let group = if grow { before.get(hit.triangle as usize).copied().unwrap_or(0) } else { new_group(&before) };
        let piece = self.scene.active().id;
        if !self.view.show_groups {
            self.view.show_groups = true;
            self.status = "Showing face groups while you paint them (View > Face groups hides them)".into();
        }
        self.drag = Drag::GroupPaint { piece, group, before, last: hit.point, changed: false, relax: false };
        self.group_dab(hit.point, d);
    }

    /// Start a Shift stroke with Paint Groups: smooth the borders between
    /// groups under the brush. Faces sticking out of a group or notched
    /// into it change group (#303), and the points along each border slide
    /// into a smooth line, as Deform's "Polish, keep group edges" does
    /// (#440: changing whole faces alone left the stair-stepped edges of
    /// the triangles).
    pub(crate) fn start_group_relax(&mut self, hit: RayHit, d: Vec3) {
        let doc = &mut self.documents[self.active_document];
        let mesh = &doc.scene.active().mesh;
        let before = mesh.groups().to_vec();
        let piece = doc.scene.active().id;
        doc.history.begin("Smooth groups", piece, mesh);
        self.view.show_groups = true;
        self.drag = Drag::GroupPaint { piece, group: 0, before, last: hit.point, changed: false, relax: true };
        self.group_dab(hit.point, d);
    }

    /// Continue the stroke to `point`, filling the path from the last dab.
    pub(crate) fn group_paint_to(&mut self, point: Vec3, d: Vec3) {
        let Drag::GroupPaint { last, .. } = &self.drag else { return };
        let from = *last;
        let radius = self.world_radius(point, self.brush_radius_pt).max(1e-6);
        let steps = ((from.distance(point) / (radius * SPACING)).ceil() as usize).clamp(1, 256);
        for k in 1..=steps {
            self.group_dab(from.lerp(point, k as f32 / steps as f32), d);
        }
    }

    /// Paint one dab at `p`, mirrored by the symmetry settings.
    fn group_dab(&mut self, p: Vec3, d: Vec3) {
        let radius = self.world_radius(p, self.brush_radius_pt);
        let center = self.symmetry_center();
        let transforms = self.symmetry().transforms();
        let front = self.front_faces_only;
        let Drag::GroupPaint { piece, group, last, changed, relax, .. } = &mut self.drag else { return };
        let doc = &mut self.documents[self.active_document];
        let Some(target) = doc.scene.get_mut(*piece) else { return };
        let history = &mut doc.history;
        for t in transforms {
            let q = center + t * (p - center);
            let facing = front.then(|| t * d);
            *changed |= if *relax {
                let regrouped = target.mesh.relax_groups(q, radius, facing);
                let moved =
                    target.mesh.smooth_group_borders(q, radius, SMOOTH_STRENGTH, facing, |m, c| history.touch(m, c));
                regrouped || moved
            } else {
                target.mesh.paint_group(q, radius, facing, *group)
            };
        }
        *last = p;
    }

    /// End the stroke: one undo step if anything changed, or (Escape) put
    /// the groups back.
    pub(crate) fn finish_group_paint(
        &mut self,
        piece: u64,
        before: Vec<u32>,
        changed: bool,
        cancel: bool,
        relax: bool,
    ) {
        if !changed {
            if relax {
                self.history.cancel();
            }
            return;
        }
        let doc = &mut self.documents[self.active_document];
        if cancel || doc.scene.get(piece).is_none_or(|p| before.len() != p.mesh.triangle_count()) {
            if relax {
                doc.history.revert_pending(&mut doc.scene);
            }
            if let Some(p) = doc.scene.get_mut(piece)
                && before.len() == p.mesh.triangle_count()
            {
                p.mesh.set_groups(before);
            }
            self.status = "Group painting cancelled".into();
            return;
        }
        let Some(p) = doc.scene.get(piece) else { return };
        let hidden = p.mesh.hidden().to_vec();
        if relax {
            // The moved points and the changed groups, as one step.
            doc.history.commit_with_faces(before, hidden);
        } else {
            doc.history.record_faces("Paint groups", piece, before, hidden);
        }
    }
}
