use super::{BlendProfile, MAX_SIZE, expand};
use crate::{Aabb, symmetry::Axis};
use glam::{Vec2, Vec3};
use std::sync::OnceLock;

/// Maximum copies of one radial operand, including the original.
pub const MAX_RADIAL_REPETITIONS: u8 = 12;
/// Maximum primitive evaluations per sample after applying all levels of symmetry.
pub const MAX_SYMMETRY_EVALUATIONS: usize = 192;

/// Procedural symmetry of a single SDF operand after its model transform.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum OperandSymmetry {
    #[default]
    None,
    /// Reflect across the world-origin plane perpendicular to `axis` and join
    /// the copy with a blend width in model units.
    Mirror { axis: Axis, width: f32, profile: BlendProfile },
    /// Rotate around the world-origin axis. One repetition uses only the original.
    Radial { axis: Axis, repetitions: u8 },
}

impl OperandSymmetry {
    pub fn valid(self) -> bool {
        match self {
            Self::None => true,
            Self::Mirror { width, .. } => (0.0..=MAX_SIZE).contains(&width),
            Self::Radial { repetitions, .. } => (1..=MAX_RADIAL_REPETITIONS).contains(&repetitions),
        }
    }

    pub const fn copies(self) -> u8 {
        match self {
            Self::None => 1,
            Self::Mirror { .. } => 2,
            Self::Radial { repetitions, .. } => repetitions,
        }
    }

    pub(super) fn with_legacy(self, axis: Option<Axis>) -> Self {
        match (self, axis) {
            (Self::None, Some(axis)) => Self::Mirror { axis, width: 0.0, profile: BlendProfile::Smooth },
            (symmetry, _) => symmetry,
        }
    }

    pub(super) fn mirror_axis(self) -> Option<Axis> {
        if let Self::Mirror { axis, .. } = self { Some(axis) } else { None }
    }

    /// Inverse-transform a sample relative to the sampling origin.
    /// `copy` is an index below `copies()`. Copy zero is the original.
    pub fn sample(self, p: Vec3, origin: Vec3, copy: u8) -> Vec3 {
        if copy == 0 {
            return p;
        }
        match self {
            Self::None => p,
            Self::Mirror { axis, .. } => p - (2.0 * (p + origin)) * axis.vector(),
            Self::Radial { axis, repetitions } => {
                let turn = radial_turn(repetitions, copy);
                let inverse = Vec2::new(turn.x, -turn.y);
                rotate(p, axis, inverse) + (rotate(origin, axis, inverse) - origin)
            }
        }
    }

    pub(super) fn bounds(self, bounds: Aabb, origin: Vec3) -> Aabb {
        if bounds.is_empty() {
            return bounds;
        }
        match self {
            Self::Mirror { width, profile, .. } => {
                let mirrored =
                    Aabb::from_points([self.sample(bounds.min, origin, 1), self.sample(bounds.max, origin, 1)]);
                expand(bounds.union(&mirrored), profile.bound_growth(width))
            }
            Self::Radial { axis, repetitions } => {
                let center = bounds.center();
                let half = bounds.extent() * 0.5;
                let axial = half * axis.vector();
                let across = half - axial;
                let perpendicular = rotate(across, axis, Vec2::Y).abs();
                (1..repetitions).fold(bounds, |total, i| {
                    let turn = radial_turn(repetitions, i);
                    let center = rotate(center, axis, turn) + (rotate(origin, axis, turn) - origin);
                    let extent = axial + across * turn.x.abs() + perpendicular * turn.y.abs();
                    total.union(&Aabb { min: center - extent, max: center + extent })
                })
            }
            Self::None => bounds,
        }
    }
}

fn radial_turn(repetitions: u8, index: u8) -> Vec2 {
    const COUNT: usize = MAX_RADIAL_REPETITIONS as usize;
    static TURNS: OnceLock<[[Vec2; COUNT]; COUNT]> = OnceLock::new();
    let turns = TURNS.get_or_init(|| {
        std::array::from_fn(|n| {
            std::array::from_fn(|i| {
                let (sin, cos) = (std::f32::consts::TAU * i as f32 / (n + 1) as f32).sin_cos();
                Vec2::new(cos, sin)
            })
        })
    });
    turns[usize::from(repetitions) - 1][usize::from(index)]
}

fn rotate(p: Vec3, axis: Axis, turn: Vec2) -> Vec3 {
    let Vec2 { x: cos, y: sin } = turn;
    match axis {
        Axis::X => Vec3::new(p.x, cos * p.y - sin * p.z, sin * p.y + cos * p.z),
        Axis::Y => Vec3::new(sin * p.z + cos * p.x, p.y, cos * p.z - sin * p.x),
        Axis::Z => Vec3::new(cos * p.x - sin * p.y, sin * p.x + cos * p.y, p.z),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdf::{Group, OperandMirrors, Operation, Primitive, Shape, Stack};

    #[test]
    fn validates_modes_and_limits_the_combined_copy_count() {
        let axis = Axis::Y;
        let radial = OperandSymmetry::Radial { axis, repetitions: MAX_RADIAL_REPETITIONS };
        assert!(!OperandSymmetry::Radial { axis, repetitions: 0 }.valid());
        assert!(!OperandSymmetry::Radial { axis, repetitions: MAX_RADIAL_REPETITIONS + 1 }.valid());
        assert!(!OperandSymmetry::Mirror { axis, width: f32::INFINITY, profile: BlendProfile::Smooth }.valid());
        let p = Primitive::new(Shape::Sphere { radius: 0.2 }, Vec3::X, Operation::Add).with_symmetry(radial);
        let group = Group::new(0, 1, Vec3::ZERO).with_symmetry(radial);
        let stack = Stack { primitives: &[p], groups: &[group] };
        assert!(stack.valid());
        let stack = Stack { primitives: &[p, p], groups: &[Group { count: 2, ..group }] };
        assert!(!stack.valid());
        assert!(Stack { primitives: &[p, p], groups: &[Group { count: 2, enabled: false, ..group }] }.valid());
        let mut mirrors = OperandMirrors::default();
        mirrors.shapes[0] = Some(Axis::Z);
        assert!(stack.prepare_with_mirrors(Vec3::ZERO, mirrors).shapes.is_empty());
        let prepared = Stack { primitives: &[p], groups: &[group] }.prepare_with_mirrors(Vec3::ZERO, mirrors);
        assert_eq!(prepared.shapes[0].0.symmetry, radial);
    }

    #[test]
    fn radial_bounds_enclose_each_rotated_copy_even_with_an_offset_sampling_origin() {
        let bounds = Aabb::from_points([Vec3::new(0.3, -0.8, 0.5), Vec3::new(0.6, -0.2, 0.9)]);
        let origin = Vec3::new(2.1, -1.8, 0.4);
        for axis in [Axis::X, Axis::Y, Axis::Z] {
            let symmetry = OperandSymmetry::Radial { axis, repetitions: 7 };
            let combined = expand(symmetry.bounds(bounds, origin), 1e-5);
            for copy in 0..7 {
                let turn = radial_turn(7, copy);
                for i in 0..8 {
                    let corner = Vec3::new(
                        if i & 1 == 0 { bounds.min.x } else { bounds.max.x },
                        if i & 2 == 0 { bounds.min.y } else { bounds.max.y },
                        if i & 4 == 0 { bounds.min.z } else { bounds.max.z },
                    );
                    let transformed = rotate(corner + origin, axis, turn) - origin;
                    assert!(transformed.cmpge(combined.min).all() && transformed.cmple(combined.max).all());
                    assert!(symmetry.sample(transformed, origin, copy).abs_diff_eq(corner, 1e-5));
                }
            }
        }
    }
}
