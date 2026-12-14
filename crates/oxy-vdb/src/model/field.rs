//! Signed storage for the SDF brush checkpoint. Saturated tiles keep their
//! side of the surface without allocating a leaf of identical values.

use super::coarse::CoarseTile;
use crate::{BitMask512, LEAF_VOXELS, LeafNode, VdbFloatGrid};
use glam::IVec3;
use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;

pub(super) enum FieldTile {
    Background,
    Inside,
    Coarse(Box<CoarseTile>),
    Samples(LeafNode),
}

impl FieldTile {
    pub(super) fn from_dense(leaf: LeafNode, background: f32) -> Self {
        let first = leaf.values[0];
        if (first == background || first == -background) && leaf.values.iter().all(|&value| value == first) {
            return if first < 0.0 { Self::Inside } else { Self::Background };
        }
        Self::Samples(leaf)
    }

    pub(super) fn contour_leaf(&self, origin: IVec3, spacing: f32, limit: f32) -> Option<Cow<'_, LeafNode>> {
        match self {
            Self::Samples(leaf) => Some(Cow::Borrowed(leaf)),
            Self::Coarse(tile) => Some(Cow::Owned(tile.expand(origin, spacing, limit, false))),
            Self::Background | Self::Inside => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct SampledField {
    // The grid holds only explicit leaves. The contourer never needs
    // the saturated tiles, whose absolute values exceed the surface band.
    pub(super) grid: VdbFloatGrid,
    pub(super) inside: FxHashSet<IVec3>,
    pub(super) coarse: FxHashMap<IVec3, Box<CoarseTile>>,
    // Once a sampled tile is promoted, retain its reconstructed field at
    // full resolution. Repeated edits cannot accumulate interpolation error
    // by compressing and expanding the same tile over and over.
    keep_fine: FxHashSet<IVec3>,
}

impl SampledField {
    pub(super) fn new(grid: VdbFloatGrid) -> Self {
        Self { grid, inside: FxHashSet::default(), coarse: FxHashMap::default(), keep_fine: FxHashSet::default() }
    }

    pub(super) fn snapshot_bytes(&self) -> usize {
        // Allow for hash-table overhead and the separately allocated samples.
        let samples = self.grid.leaves.len() + self.coarse.len();
        let buckets = self.grid.leaves.capacity() + self.coarse.capacity();
        samples * (size_of::<[f32; LEAF_VOXELS]>() + size_of::<CoarseTile>())
            + buckets * (size_of::<LeafNode>() + 32)
            + (self.inside.capacity() + self.keep_fine.capacity()) * 32
    }

    pub(super) fn replace(&mut self, origin: IVec3, tile: FieldTile) {
        self.inside.remove(&origin);
        if self.coarse.remove(&origin).is_some_and(|tile| tile.is_edited()) {
            self.keep_fine.insert(origin);
        }
        match tile {
            FieldTile::Samples(leaf) => {
                self.grid.leaves.insert(origin, leaf);
            }
            FieldTile::Inside => {
                self.grid.leaves.remove(&origin);
                self.inside.insert(origin);
            }
            FieldTile::Coarse(tile) => {
                self.grid.leaves.remove(&origin);
                self.coarse.insert(origin, tile);
            }
            FieldTile::Background => {
                self.grid.leaves.remove(&origin);
            }
        }
    }

    pub(super) fn may_coarsen_edit(&self, origin: IVec3) -> bool {
        !self.keep_fine.contains(&origin) && self.coarse.get(&origin).is_none_or(|tile| !tile.is_edited())
    }

    fn constant_at(&self, origin: IVec3) -> f32 {
        if self.inside.contains(&origin) { -self.grid.background } else { self.grid.background }
    }

    pub(super) fn dense_value(&self, coord: IVec3) -> f32 {
        let origin = VdbFloatGrid::leaf_origin(coord);
        if let Some(leaf) = self.grid.leaves.get(&origin) {
            leaf.get(LeafNode::offset_of(coord))
        } else if let Some(tile) = self.coarse.get(&origin) {
            tile.edit_value(origin, coord, self.grid.transform.voxel_size, self.grid.background)
        } else {
            self.constant_at(origin)
        }
    }

    pub(super) fn contour_leaf(&self, origin: IVec3) -> Option<Cow<'_, LeafNode>> {
        if let Some(leaf) = self.grid.leaves.get(&origin) {
            Some(Cow::Borrowed(leaf))
        } else {
            self.coarse.get(&origin).map(|tile| {
                Cow::Owned(tile.expand(origin, self.grid.transform.voxel_size, self.grid.background, false))
            })
        }
    }

    pub(super) fn dense_leaf(&self, origin: IVec3) -> LeafNode {
        if let Some(leaf) = self.grid.leaves.get(&origin) {
            leaf.clone()
        } else if let Some(tile) = self.coarse.get(&origin) {
            tile.expand(origin, self.grid.transform.voxel_size, self.grid.background, true)
        } else {
            LeafNode {
                origin,
                mask: BitMask512 { words: [u64::MAX; crate::tree::LEAF_MASK_WORDS] },
                values: Box::new([self.constant_at(origin); LEAF_VOXELS]),
            }
        }
    }
}
