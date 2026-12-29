//! Keep a layer's native detail and its displayed projection in one undo step.
use super::{Coverage, LayerEdit, contributes};
use crate::editor::Editor;
use crate::living::{Living, LivingStroke, NativeStroke, NoRecipe, StrokeProjection};
use glam::Vec3;
use oxy_doc::Piece;
use oxy_mesh::multires::LevelDisplacements;
use oxy_sculpt::BrushKind;
use std::collections::BTreeMap;
use std::time::SystemTime;

const INVALID: &str = "Layer data no longer matches this subdivision stack. No changes applied.";

/// Build the entire edit before touching the surface or history. The displayed
/// projection alone cannot restore fine-only samples when the user undoes.
#[derive(Default)]
struct BrushEdit {
    edits: Vec<(LevelDisplacements, f32)>,
    records: Vec<(u64, StrokeProjection)>,
    added: Option<LivingStroke>,
}

impl BrushEdit {
    fn prepare(edit: &LayerEdit<'_>, living: &Living, piece: &Piece) -> Result<Self, &'static str> {
        let mesh = &piece.mesh;
        let stack = piece.multires.as_ref().ok_or(INVALID)?;
        let active = stack.active();
        let targets = living.strokes.iter().filter(|s| contributes(s, edit.piece, edit.group));
        let adjustment = targets.clone().find(|s| {
            s.no_recipe == Some(NoRecipe::LayerAdjustment)
                && s.strength == 1.0
                && s.native.as_ref().is_some_and(|n| n.positions.parts().0 == active)
        });
        let coverage = match edit.coverage {
            Coverage::Uniform(_) => None,
            _ => Some(stack.capture_level_weights(mesh, |i| edit.weight(i as u32)).ok_or(INVALID)?),
        };
        let mut weights = BTreeMap::new();
        let mut plan = Self::default();
        let mut correction = BTreeMap::<u32, Vec3>::new();

        for s in targets {
            let native = if let Some(native) = &s.native {
                let (level, count, old) = native.positions.parts();
                if level >= stack.level_count() || count != stack.level_vertex_count(level) {
                    return Err(INVALID);
                }
                // A dab can land between every control point of a coarser
                // stroke. Editing the control points would also move masked
                // neighbors. Keep the local difference on this level instead.
                if coverage.is_some() && (level < active || adjustment.is_some_and(|a| a.id == s.id)) {
                    for (&v, &d) in s.vertices.iter().zip(&s.deltas) {
                        let change = edit.change_at(v);
                        if change != 0.0 {
                            *correction.entry(v).or_default() += d * (s.strength * change);
                        }
                    }
                    continue;
                }
                // Transfer coverage, not geometry. A coarse projection may
                // omit the entire displacement of a fine stroke.
                let factors = coverage.as_ref().map(|c| weights.entry(level).or_insert_with(|| c.at(stack, level)));
                let mut difference = Vec::new();
                let mut updated = old.to_vec();
                for (v, d) in &mut updated {
                    let before = *d;
                    let weight = factors.as_ref().map_or_else(|| edit.weight(*v), |weights| weights[*v as usize]);
                    *d *= 1.0 + edit.tool.change(weight);
                    if *d != before {
                        difference.push((*v, *d - before));
                    }
                }
                if difference.is_empty() {
                    continue;
                }
                plan.edits.push((LevelDisplacements::from_parts(level, count, difference).ok_or(INVALID)?, s.applied));
                updated.retain(|(_, d)| *d != Vec3::ZERO);
                Some(NativeStroke {
                    positions: LevelDisplacements::from_parts(level, count, updated).ok_or(INVALID)?,
                    colors: native.colors.clone(),
                })
            } else {
                // A fresh stroke drawn since the last level switch is still
                // in mesh order. Keep its recipe editable on this level.
                let difference: Vec<_> = s
                    .vertices
                    .iter()
                    .zip(&s.deltas)
                    .filter_map(|(&v, &d)| {
                        let delta = d * edit.change_at(v);
                        (delta != Vec3::ZERO).then_some((v, delta))
                    })
                    .collect();
                if difference.is_empty() {
                    continue;
                }
                plan.edits.push((stack.capture_displacements(mesh, &difference).ok_or(INVALID)?, s.applied));
                None
            };
            // Inherited points keep their weights. A uniform scale also
            // commutes with projection from coarser source levels.
            let deltas = s.vertices.iter().zip(&s.deltas).map(|(&v, &d)| d * (1.0 + edit.change_at(v))).collect();
            plan.records.push((
                s.id,
                StrokeProjection {
                    topology: s.topology,
                    points: s.points,
                    vertices: s.vertices.clone(),
                    deltas,
                    colors: s.colors.clone(),
                    native,
                    path: None,
                    applied: s.applied,
                },
            ));
        }

        if !correction.is_empty() {
            plan.add_adjustment(piece, living, edit.group, adjustment, correction)?;
        }
        Ok(plan)
    }

    /// Accumulate changes to the projected coarse strokes in a single
    /// fine-level record. A faded adjustment keeps its own strength.
    fn add_adjustment(
        &mut self,
        piece: &Piece,
        living: &Living,
        group: u32,
        adjustment: Option<&LivingStroke>,
        mut correction: BTreeMap<u32, Vec3>,
    ) -> Result<(), &'static str> {
        let mesh = &piece.mesh;
        let stack = piece.multires.as_ref().ok_or(INVALID)?;
        let group_strength = living.group(group).ok_or(INVALID)?.factor();
        correction.retain(|_, d| *d != Vec3::ZERO);
        if !correction.is_empty() {
            let capture = |map: &BTreeMap<u32, Vec3>| {
                let sparse = map.iter().map(|(&v, &d)| (v, d)).collect::<Vec<_>>();
                stack.capture_displacements(mesh, &sparse).ok_or(INVALID)
            };
            self.edits.push((capture(&correction)?, group_strength));
            if let Some(s) = adjustment {
                for (&v, &d) in s.vertices.iter().zip(&s.deltas) {
                    *correction.entry(v).or_default() += d;
                }
                correction.retain(|_, d| *d != Vec3::ZERO);
            }
            let positions = capture(&correction)?;
            let (vertices, deltas) = correction.into_iter().unzip();
            let stroke = LivingStroke {
                id: adjustment.map_or(living.next_id, |s| s.id),
                piece: piece.id,
                brush: BrushKind::Layer,
                made: SystemTime::now(),
                entry: 0,
                topology: mesh.topology_version(),
                points: mesh.vertex_count(),
                vertices,
                deltas,
                native: Some(NativeStroke { positions, colors: None }),
                colors: Vec::new(),
                strength: 1.0,
                deleted: false,
                undone: false,
                group: Some(group),
                applied: group_strength,
                recipe: None,
                no_recipe: Some(NoRecipe::LayerAdjustment),
            };
            let bytes = living.bytes() - adjustment.map_or(0, LivingStroke::bytes) + stroke.bytes();
            if bytes > living.budget_mb as usize * 1024 * 1024 {
                return Err("Increase the Living strokes memory budget to keep this layer adjustment");
            }
            if let Some(s) = adjustment {
                self.records.push((
                    s.id,
                    StrokeProjection {
                        topology: stroke.topology,
                        points: stroke.points,
                        vertices: stroke.vertices,
                        deltas: stroke.deltas,
                        colors: stroke.colors,
                        native: stroke.native,
                        path: None,
                        applied: s.applied,
                    },
                ));
            } else {
                self.added = Some(stroke);
            }
        }

        Ok(())
    }
}

impl Editor {
    pub(super) fn commit_subdivision_brush(&mut self, edit: &LayerEdit<'_>, label: &str) -> Result<bool, &'static str> {
        let doc = &mut self.documents[self.active_document];
        let piece = doc.scene.active_mut();
        let BrushEdit { edits, records, added } = BrushEdit::prepare(edit, &doc.living, piece)?;
        let mesh = &mut piece.mesh;
        let stack = piece.multires.as_mut().ok_or(INVALID)?;
        let living = &mut doc.living;
        if edits.is_empty() {
            return Ok(false);
        }

        // Validate the complete batch before changing any stroke. The level
        // snapshot includes detail that isn't present in active mesh chunks.
        let before = mesh.clone();
        let levels = stack.clone();
        stack
            .apply_level_displacement_batch(mesh, edits.iter().map(|(record, scale)| (record, *scale)))
            .ok_or(INVALID)?;
        doc.history.record_topology(label, piece.id, before, Some(levels));
        let entry = doc.history.newest_id().expect("recorded layer brush");
        living.install_pose_records(entry, records);
        if let Some(mut stroke) = added {
            stroke.entry = entry;
            living.next_id += 1;
            living.strokes.push(stroke);
        }
        Ok(true)
    }
}
