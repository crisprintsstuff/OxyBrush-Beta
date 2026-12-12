//! Persistent correspondence for local sculpt patches (RFC 0070).
use crate::{SavedStroke, SavedStrokes};
use glam::{Vec2, Vec3};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::sync::Arc;

pub const MAX_VERTICES: usize = 500_000;
pub const MAX_RECEIPTS: usize = 1024;
pub const MAX_FILE: usize = 32 << 20;
pub const MAX_STROKES: usize = 4096;
pub const MAX_VERSIONS: usize = 64;
pub const MAX_VERSION_BYTES: usize = 128 << 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Checkpoint {
    pub id: [u8; 32],
    pub topology: [u8; 32],
    pub prefix: [u8; 32],
    pub prefix_len: u32,
    pub level: Option<u32>,
    /// Baseline positions in checkpoint order.
    pub positions: Arc<[Vec3]>,
    /// Checkpoint index for each vertex in the current mesh order.
    pub order: Arc<[u32]>,
    pub receipts: Vec<Receipt>,
    pub draft: Option<Arc<ReviewDraft>>,
    pub versions: Vec<NamedVersion>,
}

/// A named point in a piece’s history and the source data needed to fork it.
#[derive(Debug, Clone, PartialEq)]
pub struct NamedVersion {
    pub id: [u8; 32],
    pub parent: [u8; 32],
    pub name: String,
    pub topology: [u8; 32],
    pub prefix: [u8; 32],
    pub prefix_len: u32,
    pub project: Arc<[u8]>,
}

impl NamedVersion {
    pub fn bytes(&self) -> usize {
        140 + self.name.len() + self.project.len()
    }
}

/// The incoming file and the group that accepted its strokes.
#[derive(Debug, Clone, PartialEq)]
pub struct Receipt {
    pub file: [u8; 32],
    pub group: u32,
    /// Original zero-based stroke indices. None means the whole file.
    pub accepted: Option<Vec<u32>>,
}

impl Receipt {
    pub fn whole(file: [u8; 32], group: u32) -> Self {
        Self { file, group, accepted: None }
    }
}

/// Review settings and the source file, independent of the current mesh order.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewDraft {
    pub file: [u8; 32],
    pub patch: Arc<[u8]>,
    pub selected: Vec<u32>,
    pub strength: f32,
    pub local: [u8; 32],
    pub masks: Vec<(u32, Vec2)>,
    pub placements: Vec<StrokePlacement>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrokePlacement {
    pub stroke: u32,
    pub position: Vec3,
    pub normal: Vec3,
}

impl ReviewDraft {
    pub fn bytes(&self) -> usize {
        self.patch.len() + self.selected.len() * 4 + self.masks.len() * 12 + self.placements.len() * 28 + 84
    }
}

impl Checkpoint {
    pub fn accepted_strokes(&self, file: [u8; 32], count: usize, has_group: impl Fn(u32) -> bool) -> Vec<bool> {
        let mut accepted = vec![false; count];
        for receipt in self.receipts.iter().filter(|r| r.file == file && has_group(r.group)) {
            let Some(indices) = &receipt.accepted else {
                accepted.fill(true);
                break;
            };
            for &index in indices {
                if let Some(value) = accepted.get_mut(index as usize) {
                    *value = true;
                }
            }
        }
        accepted
    }

    pub fn valid(&self) -> bool {
        let n = self.positions.len();
        if n == 0 || n > MAX_VERTICES || self.order.len() != n || self.receipts.len() > MAX_RECEIPTS {
            return false;
        }
        let mut seen = vec![false; n];
        self.order.iter().all(|&id| seen.get_mut(id as usize).is_some_and(|used| !std::mem::replace(used, true)))
            && self.positions.iter().all(|p| p.is_finite())
    }

    pub fn bytes(&self) -> usize {
        self.positions.len() * 16
            + self.receipts.iter().map(|r| 36 + r.accepted.as_ref().map_or(0, |rows| rows.len() * 4)).sum::<usize>()
            + self.draft.as_ref().map_or(0, |draft| draft.bytes())
            + self.versions.iter().map(NamedVersion::bytes).sum::<usize>()
            + 128
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    pub checkpoint: [u8; 32],
    pub name: String,
    pub author: String,
    pub strokes: crate::SavedStrokes,
    pub alphas: Vec<crate::AlphaData>,
}

/// A positional conflict. The two mask channels attenuate the local and
/// incoming contributions, respectively.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConflictPoint {
    pub vertex: u32,
    pub local: Vec3,
    pub incoming: Vec3,
    pub mask: Vec2,
}

impl ConflictPoint {
    pub fn correction(self) -> Vec3 {
        -self.local * self.mask.x - self.incoming * self.mask.y
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resolution {
    pub checkpoint: [u8; 32],
    /// Runtime stroke ID or, in a saved stroke group, its STRK index.
    pub stroke: u64,
    /// Projected points follow the rebuilt mesh. Exact points follow checkpoint order.
    pub projected: bool,
    pub points: Arc<[ConflictPoint]>,
}

/// Read and fingerprint the exact bytes of a standalone patch, with the same size cap as the decoder.
pub fn read_patch(path: &std::path::Path) -> Result<([u8; 32], Patch), String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).map_err(|err| err.to_string())?;
    Ok((Sha256::digest(&bytes).into(), crate::format::decode_patch(&bytes).map_err(|err| err.to_string())?))
}

/// Invert a validated checkpoint order, a permutation of the point indices.
pub fn inverse(order: &[u32]) -> Vec<u32> {
    let mut result = vec![0; order.len()];
    for (vertex, &id) in order.iter().enumerate() {
        result[id as usize] = vertex as u32;
    }
    result
}

/// Fingerprint oriented triangles by their checkpoint indices.
pub fn topology(triangles: &[[u32; 3]], order: &[u32]) -> [u8; 32] {
    let mut faces: Vec<_> = triangles
        .iter()
        .map(|face| {
            let mut ids = face.map(|v| order[v as usize]);
            if ids[1] < ids[0] && ids[1] < ids[2] {
                ids.rotate_left(1);
            } else if ids[2] < ids[0] {
                ids.rotate_left(2);
            }
            ids
        })
        .collect();
    faces.sort_unstable();
    let mut hash = Sha256::new();
    hash.update((order.len() as u64).to_le_bytes());
    for face in faces {
        for id in face {
            hash.update(id.to_le_bytes());
        }
    }
    hash.finalize().into()
}

pub fn prefix_hash(strokes: &[SavedStroke]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for stroke in strokes {
        hash.update((stroke.brush.len() as u32).to_le_bytes());
        hash.update(&stroke.brush);
        hash.update(stroke.made.to_le_bytes());
        hash.update(stroke.strength.to_le_bytes());
        hash.update((stroke.vertices.len() as u32).to_le_bytes());
        hash.update((stroke.colors.len() as u32).to_le_bytes());
        for &vertex in &stroke.vertices {
            hash.update(vertex.to_le_bytes());
        }
        for value in stroke.deltas.iter().chain(&stroke.colors).flat_map(|v| v.to_array()) {
            hash.update(value.to_le_bytes());
        }
    }
    hash.finalize().into()
}

pub fn scene_scale(c: &Checkpoint) -> f32 {
    oxy_mesh::Aabb::from_points(c.positions.iter().copied()).extent().max_element().max(1e-6)
}

pub fn verify_baseline(positions: &[Vec3], c: &Checkpoint, strokes: &SavedStrokes) -> Result<(), String> {
    if positions.len() != c.order.len() || strokes.vertices as usize != c.order.len() {
        return Err("The mesh topology no longer matches the sculpt checkpoint".into());
    }
    let (Some(prefix), Some(after)) =
        (strokes.strokes.get(..c.prefix_len as usize), strokes.strokes.get(c.prefix_len as usize..))
    else {
        return Err("The checkpoint’s original strokes are missing".into());
    };
    if prefix_hash(prefix) != c.prefix {
        return Err("The checkpoint’s original strokes have changed".into());
    }
    let mut expected = c.positions.to_vec();
    let mut rounding = vec![Vec3::ZERO; expected.len()];
    for stroke in after {
        for (&v, &delta) in stroke.vertices.iter().zip(&stroke.deltas) {
            let v = v as usize;
            let delta = delta * stroke.strength;
            rounding[v] += expected[v].abs() + delta.abs();
            expected[v] += delta;
        }
    }
    let scale = scene_scale(c);
    for (&actual, &id) in positions.iter().zip(c.order.iter()) {
        let id = id as usize;
        let drift = (actual - expected[id]).abs();
        let epsilon =
            (Vec3::splat(scale) + expected[id].abs()) * (32.0 * f32::EPSILON) + rounding[id] * (4.0 * f32::EPSILON);
        if !actual.is_finite() || !expected[id].is_finite() || !drift.cmple(epsilon).all() {
            return Err("This piece has changes outside its saved strokes. Use the original checkpoint copy.".into());
        }
    }
    Ok(())
}

/// Flatten saved group strengths and convert strokes from mesh order to checkpoint order.
pub fn checkpoint_strokes(mut saved: SavedStrokes, order: &[u32]) -> SavedStrokes {
    let factors: HashMap<_, _> =
        saved.groups.iter().map(|g| (g.id, if g.visible { g.strength } else { 0.0 })).collect();
    for stroke in &mut saved.strokes {
        if let Some(factor) = stroke.group.take().and_then(|id| factors.get(&id)) {
            stroke.strength *= factor;
        }
    }
    saved.groups.clear();
    saved.parts.clear();
    saved.renumbered(&inverse(order))
}

/// Points in both the recorded local and incoming changes, in checkpoint order.
pub fn overlap_vertices<'a>(local: &[SavedStroke], incoming: impl IntoIterator<Item = &'a SavedStroke>) -> Vec<u32> {
    let local: BTreeSet<_> =
        local.iter().filter(|s| s.strength > 0.0).flat_map(|s| s.vertices.iter().copied()).collect();
    incoming
        .into_iter()
        .flat_map(|s| s.vertices.iter().copied())
        .filter(|v| local.contains(v))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Bound cumulative per-point displacement at the full range of patch group strengths.
pub fn validate_displacements(c: &Checkpoint, patch: &Patch) -> Result<(), String> {
    let scale = scene_scale(c);
    let mut budgets = vec![0.0; c.positions.len()];
    for stroke in &patch.strokes.strokes {
        for (&id, delta) in stroke.vertices.iter().zip(&stroke.deltas) {
            let budget = budgets.get_mut(id as usize).ok_or("Sculpt patch refers to a missing point")?;
            *budget += delta.abs().max_element() * stroke.strength * 1.5;
            if !budget.is_finite() || *budget > scale * 100.0 {
                return Err("Sculpt patch displacement exceeds the bounds of this piece".into());
            }
        }
    }
    Ok(())
}
