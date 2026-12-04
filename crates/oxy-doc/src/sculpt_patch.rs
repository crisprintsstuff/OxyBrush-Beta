//! Persistent correspondence for local sculpt patches (RFC 0070).
use glam::{Vec2, Vec3};
use std::sync::Arc;

pub const MAX_VERTICES: usize = 500_000;
pub const MAX_RECEIPTS: usize = 1024;
pub const MAX_FILE: usize = 32 << 20;
pub const MAX_STROKES: usize = 4096;

#[derive(Debug, Clone, PartialEq)]
pub struct Checkpoint {
    pub id: [u8; 32],
    pub topology: [u8; 32],
    pub prefix: [u8; 32],
    pub prefix_len: u32,
    /// Baseline positions in checkpoint order.
    pub positions: Arc<[Vec3]>,
    /// Checkpoint index for each vertex in the current mesh order.
    pub order: Arc<[u32]>,
    /// File fingerprint and the group it added.
    pub receipts: Vec<([u8; 32], u32)>,
}

impl Checkpoint {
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
        self.positions.len() * 16 + self.receipts.len() * 36 + 128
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

/// A positional conflict in checkpoint vertex order. The two mask channels
/// attenuate the local and incoming contributions, respectively.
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
    pub points: Arc<[ConflictPoint]>,
}
