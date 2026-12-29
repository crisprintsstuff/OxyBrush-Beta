//! Local geometry edits to an existing sculpt layer (RFC 0017).
use super::{LivingStroke, Target};
mod subdivision;
use crate::editor::{Drag, Editor};
use glam::Vec3;
use oxy_doc::Piece;
use oxy_sculpt::{BrushKind, Stroke, StrokeSample};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayerBrush {
    Erase,
    Magnify,
    Reduce,
}

impl LayerBrush {
    pub fn label(self) -> &'static str {
        match self {
            Self::Erase => "Erase",
            Self::Magnify => "Magnify",
            Self::Reduce => "Reduce",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Self::Erase => "Remove detail from the active layer. Full strength erases it completely.",
            Self::Magnify => "Increase active layer detail up to twice its current strength per drag.",
            Self::Reduce => "Soften active layer detail by up to half per drag.",
        }
    }

    fn change(self, weight: f32) -> f32 {
        match self {
            Self::Erase => -weight,
            Self::Magnify => weight,
            Self::Reduce => -0.5 * weight,
        }
    }
}

struct Point {
    original: Vec3,
    displacement: Vec3,
    weight: f32,
}

pub struct LayerDrag {
    piece: u64,
    topology: u64,
    group: u32,
    tool: LayerBrush,
    footprint: Stroke,
    previous: Option<StrokeSample>,
    // A fine stroke can have no vertices in the displayed projection.
    cover_finer: bool,
    points: HashMap<u32, Point>,
}

fn contributes(s: &LivingStroke, piece: u64, group: u32) -> bool {
    s.piece == piece && s.group == Some(group) && s.listed() && s.applied != 0.0
}

impl LayerDrag {
    pub(crate) fn sample(&mut self, piece: &mut Piece, sample: Option<StrokeSample>) {
        let mesh = &mut piece.mesh;
        if piece.id != self.piece || mesh.topology_version() != self.topology {
            self.previous = None;
            return;
        }
        let previous = self.previous;
        self.previous = sample;
        let Some(end) = sample else { return };
        let start = previous.unwrap_or(end);
        let spacing = (self.footprint.settings().radius * 0.2).max(1e-6);
        let steps = (start.position.distance(end.position) / spacing).ceil().clamp(1.0, 64.0) as usize;
        let mut moved = Vec::new();
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let dab = StrokeSample {
                position: start.position.lerp(end.position, t),
                normal: start.normal.lerp(end.normal, t).try_normalize().unwrap_or(end.normal),
                pressure: start.pressure + (end.pressure - start.pressure) * t,
            };
            self.footprint.visit_round_dab(mesh, dab, |v, weight| {
                let point = if self.cover_finer {
                    self.points.entry(v).or_insert_with(|| Point {
                        original: mesh.positions[v as usize],
                        displacement: Vec3::ZERO,
                        weight: 0.0,
                    })
                } else if let Some(point) = self.points.get_mut(&v) {
                    point
                } else {
                    return;
                };
                if weight > point.weight {
                    point.weight = weight;
                    if point.displacement != Vec3::ZERO {
                        moved.push(v);
                    }
                }
            });
        }
        if moved.is_empty() {
            return;
        }
        moved.sort_unstable();
        moved.dedup();
        for &v in &moved {
            let p = &self.points[&v];
            mesh.positions[v as usize] = p.original + p.displacement * self.tool.change(p.weight);
        }
        mesh.update_after_move(&moved);
    }
}

impl Editor {
    pub(crate) fn set_layer_brush(&mut self, tool: Option<LayerBrush>) {
        if let Some(tool) = tool {
            self.brush_kind = BrushKind::Draw;
            self.sync_brush_look();
            self.texture_paint = false;
            self.gizmo = None;
            self.status = format!("{} layer detail • {}", tool.label(), self.living_target_name().unwrap_or_default());
        } else {
            self.status = "Layer brush off".into();
        }
        self.living.layer_brush = tool;
    }

    pub(crate) fn begin_layer_brush(&mut self, tool: LayerBrush, footprint: Stroke, sample: StrokeSample) {
        self.living_end_drag();
        self.living_sync();
        let piece = self.scene.active().id;
        let Some(Target::Group(group)) = self.living.target else {
            self.status = "Choose a sculpt layer under Sculpt into first".into();
            return;
        };
        if !self.living.enabled || !self.living.group(group).is_some_and(|g| g.piece == piece && g.factor() != 0.0) {
            self.status = "Choose a visible layer with nonzero strength on the active piece".into();
            return;
        }
        if self.living.solo.is_some() || self.living.editing.is_some() {
            self.status = "Leave Solo and finish editing individual strokes before brushing a layer".into();
            return;
        }
        // Sum only this layer's visible contribution, never the difference
        // between the current mesh and a historical snapshot of the piece.
        let mesh = &self.scene.active().mesh;
        let mut points = HashMap::new();
        let mut cover_finer = false;
        for s in self.living.strokes.iter().filter(|s| contributes(s, piece, group)) {
            if let Some(native) = &s.native {
                let Some(stack) = &self.scene.active().multires else {
                    self.status = "Missing subdivision levels for this layer".into();
                    return;
                };
                let (level, _, deltas) = native.positions.parts();
                cover_finer |= level > stack.active() && !deltas.is_empty();
            }
            for (&v, &delta) in s.vertices.iter().zip(&s.deltas) {
                if delta != Vec3::ZERO {
                    points
                        .entry(v)
                        .or_insert_with(|| Point {
                            original: mesh.positions[v as usize],
                            displacement: Vec3::ZERO,
                            weight: 0.0,
                        })
                        .displacement += delta * s.applied;
                }
            }
        }
        if points.is_empty() && !cover_finer {
            self.status = "This layer has no visible sculpt detail".into();
            return;
        }
        let mut drag = Box::new(LayerDrag {
            piece,
            topology: mesh.topology_version(),
            group,
            tool,
            footprint,
            previous: None,
            cover_finer,
            points,
        });
        drag.sample(self.scene.active_mut(), Some(sample));
        self.drag = Drag::LayerBrush(drag);
    }

    pub(crate) fn finish_layer_brush(&mut self, drag: LayerDrag, cancel: bool) {
        let Some(index) = self.scene.index_of(drag.piece) else { return };
        // Restore the preview before living_commit takes the undo snapshot.
        let mesh = &mut self.scene.pieces[index].mesh;
        if mesh.topology_version() != drag.topology {
            return;
        }
        let mut moved = Vec::new();
        for (&v, point) in &drag.points {
            if point.weight > 0.0 && point.displacement != Vec3::ZERO {
                mesh.positions[v as usize] = point.original;
                moved.push(v);
            }
        }
        if !moved.is_empty() {
            mesh.update_after_move(&moved);
            mesh.tighten_bounds();
        } else if !drag.cover_finer || !drag.points.values().any(|p| p.weight > 0.0) {
            return;
        }
        if cancel || self.living.target != Some(Target::Group(drag.group)) || self.scene.active().id != drag.piece {
            self.status = "Layer brush cancelled".into();
            return;
        }
        let label = format!("{} layer detail", drag.tool.label());
        if self.living.strokes.iter().any(|s| contributes(s, drag.piece, drag.group) && s.native.is_some()) {
            self.status = match self.commit_subdivision_brush(&drag, &label) {
                Ok(true) => label,
                Ok(false) => "No layer detail under the brush".into(),
                Err(message) => message.into(),
            };
            return;
        }
        let mut data = Vec::new();
        for s in self.living.strokes.iter().filter(|s| contributes(s, drag.piece, drag.group)) {
            let mut deltas = None;
            for (i, &v) in s.vertices.iter().enumerate() {
                if let Some(point) = drag.points.get(&v)
                    && point.weight > 0.0
                    && s.deltas[i] != Vec3::ZERO
                {
                    deltas.get_or_insert_with(|| s.deltas.clone())[i] *= 1.0 + drag.tool.change(point.weight);
                }
            }
            if let Some(deltas) = deltas {
                data.push((s.id, deltas, s.colors.clone()));
            }
        }

        if self.living_commit(&label, drag.piece, data, |_| {}) {
            self.status = label;
        }
    }
}
