//! Signed storage for the SDF brush checkpoint. Saturated tiles keep their
//! side of the surface without allocating a leaf of identical values.

use crate::{BitMask512, LEAF_VOXELS, LeafNode, VdbFloatGrid};
use glam::IVec3;
use rustc_hash::FxHashSet;

pub(super) enum FieldTile {
    Background,
    Inside,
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

    pub(super) fn samples(&self) -> Option<&LeafNode> {
        match self {
            Self::Samples(leaf) => Some(leaf),
            Self::Background | Self::Inside => None,
        }
    }
}

pub(super) struct SampledField {
    // The grid holds only explicit leaves. The contourer never needs
    // the saturated tiles, whose absolute values exceed the surface band.
    pub(super) grid: VdbFloatGrid,
    pub(super) inside: FxHashSet<IVec3>,
}

impl SampledField {
    pub(super) fn new(grid: VdbFloatGrid) -> Self {
        Self { grid, inside: FxHashSet::default() }
    }

    pub(super) fn replace(&mut self, origin: IVec3, tile: FieldTile) {
        match tile {
            FieldTile::Samples(leaf) => {
                self.inside.remove(&origin);
                self.grid.leaves.insert(origin, leaf);
            }
            FieldTile::Inside => {
                self.grid.leaves.remove(&origin);
                self.inside.insert(origin);
            }
            FieldTile::Background => {
                self.grid.leaves.remove(&origin);
                self.inside.remove(&origin);
            }
        }
    }

    fn constant_at(&self, origin: IVec3) -> f32 {
        if self.inside.contains(&origin) { -self.grid.background } else { self.grid.background }
    }

    pub(super) fn dense_value(&self, coord: IVec3) -> f32 {
        let origin = VdbFloatGrid::leaf_origin(coord);
        self.grid
            .leaves
            .get(&origin)
            .map_or_else(|| self.constant_at(origin), |leaf| leaf.get(LeafNode::offset_of(coord)))
    }

    pub(super) fn dense_leaf(&self, origin: IVec3) -> LeafNode {
        self.grid.leaves.get(&origin).cloned().unwrap_or_else(|| LeafNode {
            origin,
            mask: BitMask512 { words: [u64::MAX; crate::tree::LEAF_MASK_WORDS] },
            values: Box::new([self.constant_at(origin); LEAF_VOXELS]),
        })
    }
}
