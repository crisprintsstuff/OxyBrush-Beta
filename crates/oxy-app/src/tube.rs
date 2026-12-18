//! Tube tool (RFC 0009): draw a path, get a tube along it, adjust it, then
//! add it to the scene as a new piece.
//!
//! While a tube is open it lives only here and in the preview slot the
//! renderer draws; the scene and the undo history change once, on Accept,
//! through the normal "add piece" step (architecture invariant 4).

use crate::editor::{Drag, Editor};
use glam::{Vec2, Vec3};
use oxy_doc::{Piece, TubeRecipe};
use oxy_mesh::{Mesh, MeshData, primitives};

/// Screen distance (logical points) within which a press picks a control
/// point or the curve between two.
const PICK_PT: f32 = 10.0;
/// At most this many control points from a drawn path.
const MAX_POINTS: usize = 8;
/// A piece remembers at most this many tubes.
const MAX_RECIPES: usize = 16;
/// Two presses on the same point within this long are a double-click.
const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(400);

/// The open tube.
pub struct TubeEdit {
    /// The piece Accept adds the tube into (the Tube brush); None makes a
    /// new piece (Pieces > + Add > Tube).
    pub into: Option<u64>,
    /// Control points of the centre line, in world space.
    pub points: Vec<Vec3>,
    /// Radius at each control point, blended along the tube.
    pub radii: Vec<f32>,
    /// Which control points are sharp corners (double-click one, #258).
    pub sharp: Vec<bool>,
    /// Vertices around the tube.
    pub sides: u32,
    /// Close both ends with rounded caps.
    pub caps: bool,
    /// Twist, Spin (coil) and Braid.
    pub shape: primitives::TubeShape,
    /// The cross-section shape (the window's Profile); None is round.
    pub profile: Option<primitives::TubeProfile>,
    /// The profile point being dragged in the window's editor, and its
    /// mirror partner while Mirror is on.
    pub profile_drag: Option<(usize, Option<usize>)>,
    /// Edit the profile symmetrically, left and right.
    pub profile_mirror: bool,
    /// Also build the copy mirrored across the active piece's X symmetry plane.
    pub mirror: bool,
    /// The point whose radius the window edits; None edits all of them.
    pub selected: Option<usize>,
    /// Editing a tube already in the piece `into`: the face group holding
    /// it, which Accept replaces, and the piece's hidden faces before the
    /// old tube was hidden for the edit.
    pub replace: Option<(u32, Vec<bool>)>,
    /// Where the mirror plane is (its X), fixed when the tube was drawn.
    mirror_x: f32,
    /// The tube (and its mirror copy) as drawn in the viewport.
    pub preview: Mesh,
    built: Option<TubeKey>,
    /// The last press on a point and when, to spot a double-click.
    last_press: Option<(usize, std::time::Instant)>,
    /// The open tube's own undo history (#271): Undo and Redo step
    /// through it while the tube is open, instead of the scene's.
    history: TubeHistory,
}

/// Undo and redo for the open tube. Each finished gesture (a drag in the
/// viewport or the profile editor, a slider, a click) is one step: once
/// nothing is held, a tube that differs from its last settled state pushes
/// that state.
#[derive(Default)]
struct TubeHistory {
    undo: Vec<TubeKey>,
    redo: Vec<TubeKey>,
    settled: Option<TubeKey>,
}

/// Most steps the open tube remembers.
const TUBE_UNDO_STEPS: usize = 100;

#[derive(Clone, PartialEq)]
struct TubeKey {
    points: Vec<Vec3>,
    radii: Vec<f32>,
    sharp: Vec<bool>,
    sides: u32,
    caps: bool,
    shape: primitives::TubeShape,
    profile: Option<primitives::TubeProfile>,
    mirror: bool,
}

impl TubeEdit {
    fn key(&self) -> TubeKey {
        TubeKey {
            points: self.points.clone(),
            radii: self.radii.clone(),
            sharp: self.sharp.clone(),
            sides: self.sides,
            caps: self.caps,
            shape: self.shape,
            profile: self.profile.clone(),
            mirror: self.mirror,
        }
    }

    /// The tube's mesh (with its mirror copy, if on).
    pub fn mesh(&self) -> Mesh {
        let tube = primitives::tube_profiled(
            &self.points,
            &self.radii,
            &self.sharp,
            self.sides,
            self.caps,
            self.shape,
            self.profile.as_ref(),
        );
        if !self.mirror {
            return tube;
        }
        let mut data = tube.to_data();
        let n = data.positions.len() as u32;
        let mirrored: Vec<Vec3> =
            data.positions.iter().map(|p| Vec3::new(2.0 * self.mirror_x - p.x, p.y, p.z)).collect();
        // A mirror image turns the faces inside out; swap two corners back.
        let flipped: Vec<[u32; 3]> = data.triangles.iter().map(|t| [t[0] + n, t[2] + n, t[1] + n]).collect();
        data.positions.extend(mirrored);
        data.triangles.extend(flipped);
        Mesh::from_data(MeshData { positions: data.positions, triangles: data.triangles, ..Default::default() })
    }

    /// Put the tube back to `k` (an undo or redo step).
    fn restore(&mut self, k: TubeKey) {
        self.points = k.points;
        self.radii = k.radii;
        self.sharp = k.sharp;
        self.sides = k.sides;
        self.caps = k.caps;
        self.shape = k.shape;
        self.profile = k.profile;
        self.mirror = k.mirror;
        self.selected = self.selected.filter(|&i| i < self.points.len());
        self.profile_drag = None;
        self.last_press = None;
    }

    /// Remove control point `i` (the tube keeps at least two).
    fn remove_point(&mut self, i: usize) -> bool {
        if self.points.len() <= 2 || i >= self.points.len() {
            return false;
        }
        self.points.remove(i);
        self.radii.remove(i);
        self.sharp.remove(i);
        self.selected = None;
        self.last_press = None;
        true
    }

    /// Rebuild the preview if anything changed since the last build.
    fn update(&mut self) {
        let key = self.key();
        if self.built.as_ref() != Some(&key) {
            self.preview = self.mesh();
            self.built = Some(key);
        }
    }
}

impl Editor {
    /// Arm the tube tool: the next drag in the viewport draws a tube's path.
    pub fn start_tube(&mut self) {
        self.cancel_tube();
        self.tube_armed = true;
        self.status = "Tube: drag a path, from the model or empty space".into();
    }

    pub fn cancel_tube(&mut self) {
        let was = self.tube.is_some() || self.tube_armed;
        if let Some(t) = self.tube.take() {
            self.restore_tube_hidden(&t);
        }
        self.tube_armed = false;
        if matches!(self.drag, Drag::TubeDraw { .. } | Drag::TubePoint { .. } | Drag::TubeRadius { .. }) {
            self.drag = Drag::None;
        }
        if was {
            self.status = "Tube cancelled".into();
        }
    }

    /// Add the open tube to the scene as a new piece, or into its piece, or
    /// in place of the tube it edits (one undo step). The piece remembers
    /// how the tube was made, so it can be edited again.
    pub fn accept_tube(&mut self) {
        let Some(tube) = self.tube.take() else { return };
        self.tube_armed = false;
        // The next tube drawn starts with this one's shape.
        self.tube_shape = tube.shape;
        self.tube_profile = tube.profile.clone();
        self.restore_tube_hidden(&tube);
        let mesh = tube.mesh();
        let group = if let Some(i) = tube.into.and_then(|id| self.scene.index_of(id)) {
            self.scene.set_active(i);
            let name = self.scene.active().name.clone();
            let base = &self.scene.active().mesh;
            match &tube.replace {
                Some((group, _)) => {
                    let merged = replace_group(base, *group, &mesh);
                    self.replace_active_mesh("Edit tube", merged);
                    self.status = format!("Tube in {name} updated");
                    *group
                }
                None => {
                    let merged = append_with_new_group(base, &mesh);
                    let group = merged.groups().last().copied().unwrap_or(0);
                    self.replace_active_mesh("Add tube", merged);
                    self.status = format!("Tube added to {name}, in a face group of its own");
                    group
                }
            }
        } else {
            self.add_piece(Piece::new("Tube", mesh), "Add tube");
            self.status = "Tube added as a new piece".into();
            0
        };
        let piece = self.scene.active_mut();
        let (triangles, fingerprint) = oxy_doc::group_fingerprint(&piece.mesh, group);
        // Older recipes stay: undo brings back the tube they describe.
        piece.tubes.push(TubeRecipe {
            points: tube.points,
            sharp: if tube.sharp.iter().any(|&s| s) { tube.sharp } else { Vec::new() },
            radii: tube.radii,
            sides: tube.sides,
            caps: tube.caps,
            mirror: tube.mirror,
            mirror_x: tube.mirror_x,
            shape: tube.shape,
            profile: tube.profile,
            group,
            triangles,
            fingerprint,
        });
        if piece.tubes.len() > MAX_RECIPES {
            piece.tubes.remove(0);
        }
    }

    /// Whether the active piece has a tube that can be edited again: one
    /// made with the tube tool and not changed since (sculpting, remeshing
    /// or regrouping it makes it an ordinary part of the mesh).
    pub fn can_edit_tube(&self) -> bool {
        self.scene.try_active().is_some_and(|p| p.tube_recipe().is_some())
    }

    /// Reopen the active piece's most recent tube for editing. Its
    /// triangles are hidden while it is open; Accept replaces them.
    pub fn edit_tube(&mut self) {
        if self.job.is_some() {
            self.status = "Wait for the running operation to finish".into();
            return;
        }
        self.cancel_tube();
        let piece = self.scene.active();
        let Some(r) = piece.tube_recipe().cloned() else {
            self.status = "This piece has no tube to edit (sculpted or remeshed tubes can't be)".into();
            return;
        };
        let id = piece.id;
        let before = piece.mesh.hidden().to_vec();
        let hidden: Vec<bool> = piece.mesh.groups().iter().zip(&before).map(|(&g, &h)| h || g == r.group).collect();
        self.scene.active_mut().mesh.set_hidden(hidden);
        let mut tube = TubeEdit {
            // Replaced by `update` below, with the tube's shape.
            preview: primitives::tube(&r.points, &r.radii, 3, false),
            sharp: if r.sharp.len() == r.points.len() { r.sharp } else { vec![false; r.points.len()] },
            points: r.points,
            radii: r.radii,
            sides: r.sides,
            caps: r.caps,
            shape: r.shape,
            profile: r.profile,
            profile_drag: None,
            profile_mirror: true,
            mirror: r.mirror,
            selected: None,
            replace: Some((r.group, before)),
            mirror_x: r.mirror_x,
            into: Some(id),
            built: None,
            last_press: None,
            history: TubeHistory::default(),
        };
        tube.update();
        self.tube = Some(tube);
        self.status = "Editing the tube: drag points to shape it; Enter updates it, Esc keeps it as it was".into();
    }

    /// Show again the faces of the tube being edited (see `edit_tube`).
    fn restore_tube_hidden(&mut self, tube: &TubeEdit) {
        let (Some((_, before)), Some(i)) = (&tube.replace, tube.into.and_then(|id| self.scene.index_of(id))) else {
            return;
        };
        let mesh = &mut self.scene.pieces[i].mesh;
        if mesh.triangle_count() == before.len() && mesh.hidden() != before.as_slice() {
            mesh.set_hidden(before.clone());
        }
    }

    /// Record a step of the open tube's history once its gesture is over
    /// (`held`: a mouse button or drag is still going). Called every frame
    /// while the Tube window is open.
    pub fn tube_settle(&mut self, held: bool) {
        let Some(t) = &mut self.tube else { return };
        let now = t.key();
        match &t.history.settled {
            None => t.history.settled = Some(now),
            Some(s) if !held && *s != now => {
                let before = t.history.settled.replace(now).expect("matched Some");
                t.history.undo.push(before);
                if t.history.undo.len() > TUBE_UNDO_STEPS {
                    t.history.undo.remove(0);
                }
                t.history.redo.clear();
            }
            _ => {}
        }
    }

    /// Undo the open tube's last step. With none left, close the tube
    /// (as before it was opened) and return false.
    pub fn tube_undo(&mut self) -> bool {
        self.tube_settle(false);
        let Some(t) = &mut self.tube else { return false };
        let Some(before) = t.history.undo.pop() else {
            // Nothing left in the tube: step back to before it was opened.
            // The scene's own undo waits for the next Undo.
            self.cancel_tube();
            self.status = "Tube closed: nothing left to undo in it".into();
            return false;
        };
        t.history.redo.push(t.key());
        t.history.settled = Some(before.clone());
        t.restore(before);
        self.status = "Tube: undone".into();
        true
    }

    /// Redo the open tube's last undone step. False when there's none.
    pub fn tube_redo(&mut self) -> bool {
        let Some(t) = &mut self.tube else { return false };
        let Some(after) = t.history.redo.pop() else {
            self.status = "Nothing to redo in this tube".into();
            return false;
        };
        t.history.undo.push(t.key());
        t.history.settled = Some(after.clone());
        t.restore(after);
        self.status = "Tube: redone".into();
        true
    }

    pub fn update_tube(&mut self) {
        if let Some(t) = &mut self.tube {
            t.update();
        }
    }

    /// The point under the pointer on the view plane through `at`.
    pub(crate) fn tube_on_plane(&self, pixel: Vec2, at: Vec3) -> Option<Vec3> {
        let (o, d) = self.camera.ray(self.canvas_local(pixel), self.canvas_size());
        let forward = self.camera.forward();
        let denom = d.dot(forward);
        if denom.abs() < 1e-6 {
            return None;
        }
        let t = (at - o).dot(forward) / denom;
        (t > 0.0).then(|| o + d * t)
    }

    /// Screen position (physical px, window coordinates) of a world point.
    pub fn tube_screen(&self, p: Vec3) -> Option<Vec2> {
        let s = self.camera.project(p, self.canvas_size())?;
        Some(s + Vec2::new(self.canvas[0], self.canvas[1]))
    }

    /// The control point within reach of `p`, if any.
    fn tube_point_at(&self, p: Vec2) -> Option<usize> {
        let tube = self.tube.as_ref()?;
        let reach = PICK_PT * self.pixels_per_point.max(0.5);
        tube.points
            .iter()
            .enumerate()
            .filter_map(|(i, &w)| self.tube_screen(w).map(|s| (i, s.distance(p))))
            .filter(|&(_, d)| d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// The segment (between control points `i` and `i + 1`) passing within
    /// reach of `p`, and how far along it `p` is.
    fn tube_segment_at(&self, p: Vec2) -> Option<(usize, f32)> {
        let tube = self.tube.as_ref()?;
        let reach = PICK_PT * self.pixels_per_point.max(0.5);
        let mut best: Option<(usize, f32, f32)> = None;
        for i in 0..tube.points.len() - 1 {
            let (Some(a), Some(b)) = (self.tube_screen(tube.points[i]), self.tube_screen(tube.points[i + 1])) else {
                continue;
            };
            let ab = b - a;
            let f =
                if ab.length_squared() < 1e-6 { 0.0 } else { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) };
            let d = (a + ab * f).distance(p);
            if d <= reach && best.is_none_or(|bst| d < bst.2) {
                best = Some((i, f, d));
            }
        }
        best.map(|(i, f, _)| (i, f))
    }

    /// Handle a press for the tube tool. True if the tube took it.
    pub(crate) fn tube_pointer_down(&mut self, p: Vec2) -> bool {
        let brush = self.brush_kind == oxy_sculpt::BrushKind::Tube;
        if self.tube.is_none() {
            if !self.tube_armed && !brush {
                return false;
            }
            // The Tube brush adds into the active piece; the menu tool makes a new one.
            self.tube_into =
                (!self.tube_armed && brush).then(|| self.scene.try_active().map(|piece| piece.id)).flatten();
            // Start on the model where it is under the pointer, else on the
            // view plane through the middle of the active piece (the origin
            // when the scene is empty, so the tube becomes a new piece).
            let anchor = match self.surface_hit_at(p) {
                Some(hit) => hit.point,
                None => {
                    let c = self.scene.try_active().map(|piece| piece.mesh.bounds().center()).unwrap_or(Vec3::ZERO);
                    match self.tube_on_plane(p, c) {
                        Some(w) => w,
                        None => return false,
                    }
                }
            };
            self.drag = Drag::TubeDraw { points: vec![p], anchor };
            return true;
        }
        let m = self.active_modifiers();
        if let Some(i) = self.tube_point_at(p) {
            let doc = &mut self.documents[self.active_document];
            let tube = doc.tube.as_mut().unwrap();
            if m.alt {
                tube.remove_point(i);
                return true;
            }
            // A second press on the same point soon after: a double-click
            // turns it into a sharp corner, or back into a smooth point.
            let now = std::time::Instant::now();
            let double = tube.last_press.is_some_and(|(j, t)| j == i && now.duration_since(t) < DOUBLE_CLICK);
            tube.last_press = if double { None } else { Some((i, now)) };
            if double {
                tube.sharp[i] = !tube.sharp[i];
                self.status = if tube.sharp[i] { "Sharp corner" } else { "Smooth point" }.into();
            }
            tube.selected = Some(i);
            self.drag = if m.shift {
                Drag::TubeRadius { index: i, start_y: p.y, start: tube.radii[i] }
            } else {
                Drag::TubePoint { index: i }
            };
            return true;
        }
        if let Some((i, f)) = self.tube_segment_at(p) {
            let tube = self.tube.as_ref().unwrap();
            let mid = tube.points[i].lerp(tube.points[i + 1], f);
            let r = tube.radii[i] + (tube.radii[i + 1] - tube.radii[i]) * f;
            let at = self.tube_on_plane(p, mid).unwrap_or(mid);
            let tube = self.tube.as_mut().unwrap();
            tube.points.insert(i + 1, at);
            tube.radii.insert(i + 1, r);
            tube.sharp.insert(i + 1, false);
            tube.selected = Some(i + 1);
            self.drag = Drag::TubePoint { index: i + 1 };
            return true;
        }
        // With the Tube brush there's no stroke to make: a press away from
        // the tube's points and line moves the view, as a press on empty
        // space does (#258). Other brushes sculpt as usual.
        if brush {
            self.drag = match self.keymap.nav_action(crate::keymap::NavButton::Left, m) {
                Some(action) => self.drag_for_nav(Some(action), crate::editor::PointerButton::Primary),
                None => Drag::Orbit,
            };
        }
        brush
    }

    /// Delete the selected control point (Delete or Backspace, #258).
    pub fn tube_delete_selected(&mut self) {
        let Some(tube) = &mut self.tube else { return };
        let Some(i) = tube.selected else {
            self.status = "Click a point first, then Delete removes it".into();
            return;
        };
        self.status =
            if tube.remove_point(i) { "Point removed".into() } else { "A tube needs at least two points".into() };
    }

    /// Handle pointer movement for a tube drag. True if one is active.
    pub(crate) fn tube_pointer_moved(&mut self, pos: Vec2) -> bool {
        match &mut self.drag {
            Drag::TubeDraw { points, .. } => {
                if points.last().is_none_or(|l| l.distance(pos) > 2.0) {
                    points.push(pos);
                }
                true
            }
            Drag::TubePoint { index } => {
                let i = *index;
                let Some(at) = self.tube.as_ref().and_then(|t| t.points.get(i).copied()) else { return true };
                if let Some(w) = self.tube_on_plane(pos, at)
                    && let Some(t) = &mut self.tube
                {
                    t.points[i] = w;
                }
                true
            }
            Drag::TubeRadius { index, start_y, start } => {
                let (i, y0, r0) = (*index, *start_y, *start);
                let px = 120.0 * self.pixels_per_point.max(0.5);
                if let Some(t) = &mut self.tube {
                    // Up grows, down shrinks; doubling per 120 points.
                    t.radii[i] = (r0 * 2f32.powf((y0 - pos.y) / px)).max(1e-4);
                }
                true
            }
            _ => false,
        }
    }

    /// Finish a tube drag. True if one was active.
    pub(crate) fn tube_pointer_up(&mut self) -> bool {
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::TubeDraw { points, anchor } => {
                self.finish_tube_path(&points, anchor);
                true
            }
            Drag::TubePoint { index } => {
                self.tube_merge_dropped(index);
                true
            }
            Drag::TubeRadius { .. } => true,
            other => {
                self.drag = other;
                false
            }
        }
    }

    /// A point dropped onto a neighbour merges into it (#258): the
    /// neighbour stays, the dropped point goes.
    fn tube_merge_dropped(&mut self, i: usize) {
        let reach = PICK_PT * self.pixels_per_point.max(0.5);
        let Some(tube) = &self.tube else { return };
        let Some(at) = tube.points.get(i).and_then(|&w| self.tube_screen(w)) else { return };
        let near = [i.checked_sub(1), Some(i + 1)]
            .into_iter()
            .flatten()
            .filter(|&j| j < tube.points.len())
            .any(|j| self.tube_screen(tube.points[j]).is_some_and(|s| s.distance(at) <= reach));
        if near && let Some(tube) = &mut self.tube {
            self.status =
                if tube.remove_point(i) { "Points merged".into() } else { "A tube needs at least two points".into() };
        }
    }

    /// Turn a drawn screen path into an open tube.
    fn finish_tube_path(&mut self, path: &[Vec2], anchor: Vec3) {
        let ppp = self.pixels_per_point.max(0.5);
        let simple = crate::editor::simplify_path(path, 6.0 * ppp, MAX_POINTS);
        let mut points: Vec<Vec3> = simple.iter().filter_map(|&s| self.tube_on_plane(s, anchor)).collect();
        // The first point stays where the drag started (on the model, if it did).
        if let Some(first) = points.first_mut() {
            *first = anchor;
        }
        points.dedup_by(|a, b| a.distance(*b) < 1e-5);
        if points.len() < 2 {
            self.status = "Tube: drag a longer path".into();
            return;
        }
        // Start as thick as half the brush, at the depth the path was drawn.
        let world_per_px =
            match (self.tube_on_plane(simple[0], anchor), self.tube_on_plane(simple[0] + Vec2::X, anchor)) {
                (Some(a), Some(b)) => a.distance(b),
                _ => 0.01,
            };
        let radius = (self.brush_radius_pt * ppp * world_per_px * 0.5).max(1e-3);
        self.open_tube(points, radius, self.tube_into);
    }

    /// Open a tube along `points` (world space), `radius` thick, to be added
    /// into piece `into` (or as a new piece).
    pub(crate) fn open_tube(&mut self, points: Vec<Vec3>, radius: f32, into: Option<u64>) {
        let radii = vec![radius; points.len()];
        let sharp = vec![false; points.len()];
        let mut tube = TubeEdit {
            sharp,
            last_press: None,
            history: TubeHistory::default(),
            // Replaced by `update` below, with the tube's shape.
            preview: primitives::tube(&points, &radii, 3, false),
            points,
            radii,
            sides: 24,
            caps: true,
            shape: self.tube_shape,
            profile: self.tube_profile.clone(),
            profile_drag: None,
            profile_mirror: true,
            mirror: self.symmetry().x,
            selected: None,
            replace: None,
            mirror_x: self.symmetry_center().x,
            into,
            built: None,
        };
        tube.update();
        self.tube = Some(tube);
        self.tube_armed = false;
        self.status = "Tube: drag points to shape it, Shift+drag to change thickness; Enter adds it".into();
    }
}

/// `base` with `extra` appended as new triangles in a face group of their
/// own; the existing vertices, triangles and their mask, groups, visibility
/// and color are unchanged, and the new vertices are unmasked and white.
pub(crate) fn append_with_new_group(base: &Mesh, extra: &Mesh) -> Mesh {
    let mut d = base.to_data();
    let e = extra.to_data();
    let (nv, nt) = (d.positions.len(), d.triangles.len());
    let off = nv as u32;
    let group = d.groups.iter().copied().max().map_or(1, |g| g + 1);
    d.positions.extend(&e.positions);
    d.triangles.extend(e.triangles.iter().map(|t| t.map(|v| v + off)));
    if d.mask.len() == nv {
        d.mask.extend(std::iter::repeat_n(0.0, e.positions.len()));
    }
    if d.groups.len() == nt {
        d.groups.extend(std::iter::repeat_n(group, e.triangles.len()));
    }
    if d.hidden.len() == nt {
        d.hidden.extend(std::iter::repeat_n(false, e.triangles.len()));
    }
    if d.color.len() == nv {
        d.color.extend(std::iter::repeat_n(Vec3::ONE, e.positions.len()));
    }
    Mesh::from_data(d)
}

/// `base` with the triangles of face group `group` replaced by `extra`, in
/// that group. Vertices only the old triangles used are dropped; everything
/// else keeps its mask, groups, visibility and color.
pub(crate) fn replace_group(base: &Mesh, group: u32, extra: &Mesh) -> Mesh {
    let d = base.to_data();
    let nv = d.positions.len();
    let nt = d.triangles.len();
    let keep: Vec<bool> = (0..nt).map(|t| d.groups.get(t).is_none_or(|&g| g != group)).collect();
    let mut remap = vec![u32::MAX; nv];
    let mut out = MeshData::default();
    let (has_mask, has_color) = (d.mask.len() == nv, d.color.len() == nv);
    for (t, tri) in d.triangles.iter().enumerate() {
        if !keep[t] {
            continue;
        }
        let tri = tri.map(|v| {
            let v = v as usize;
            if remap[v] == u32::MAX {
                remap[v] = out.positions.len() as u32;
                out.positions.push(d.positions[v]);
                if has_mask {
                    out.mask.push(d.mask[v]);
                }
                if has_color {
                    out.color.push(d.color[v]);
                }
            }
            remap[v]
        });
        out.triangles.push(tri);
        out.groups.push(d.groups.get(t).copied().unwrap_or(0));
        out.hidden.push(d.hidden.get(t).copied().unwrap_or(false));
    }
    let e = extra.to_data();
    let off = out.positions.len() as u32;
    out.positions.extend(&e.positions);
    out.triangles.extend(e.triangles.iter().map(|t| t.map(|v| v + off)));
    out.groups.extend(std::iter::repeat_n(group, e.triangles.len()));
    out.hidden.extend(std::iter::repeat_n(false, e.triangles.len()));
    if has_mask {
        out.mask.extend(std::iter::repeat_n(0.0, e.positions.len()));
    }
    if has_color {
        out.color.extend(std::iter::repeat_n(Vec3::ONE, e.positions.len()));
    }
    Mesh::from_data(out)
}
