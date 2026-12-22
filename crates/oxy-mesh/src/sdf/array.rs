//! Resolve ordered linear copies before symmetry and field evaluation.
use super::{
    Group, MAX_POSITION, MAX_SHAPES, MAX_SYMMETRY_EVALUATIONS, OperandMirrors, OperandStyles, Operation, Primitive,
    Stack,
};
use super::{GroupTransform, MAX_GROUP_DEPTH, OperandSource, OperandSources, hierarchy::Row};
use glam::{Quat, Vec3};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArraySpace {
    #[default]
    World,
    Local,
}

/// Signed center spacing in model units. Local spacing follows the world
/// orientation of the operand, without inheriting any scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearArray {
    pub enabled: bool,
    /// Includes the original. A disabled modifier keeps this value but emits one row.
    pub count: u8,
    pub spacing: Vec3,
    pub space: ArraySpace,
}

impl LinearArray {
    pub fn valid(self) -> bool {
        (1..=super::MAX_ARRAY_COUNT).contains(&self.count) && self.spacing.is_finite()
    }

    pub(super) fn allowed(self, operation: Operation) -> bool {
        self.valid() && !matches!(operation, Operation::Shell { .. })
    }

    pub(super) fn offsets(array: Option<Self>, rotation: Quat) -> impl Iterator<Item = Vec3> {
        let (count, step) = match array {
            Some(a) if a.enabled => (
                a.count,
                match a.space {
                    ArraySpace::World => a.spacing,
                    ArraySpace::Local => rotation * a.spacing,
                },
            ),
            _ => (1, Vec3::ZERO),
        };
        (0..count).map(move |i| if i == 0 { Vec3::ZERO } else { step * f32::from(i) })
    }
}

/// Validated explicit rows for consumers that need ordered duplicates.
/// Legacy mirrors are folded into symmetry. Styles follow the expanded rows.
pub struct ExpandedStack {
    pub primitives: Vec<Primitive>,
    pub groups: Vec<Group>,
    pub styles: OperandStyles,
}

impl ExpandedStack {
    pub fn stack(&self) -> Stack<'_> {
        Stack { primitives: &self.primitives, groups: &self.groups }
    }
}

impl Stack<'_> {
    /// Count slots after expanding group and member arrays. Includes
    /// disabled rows. Symmetry consumes evaluations but no additional slots.
    /// Invalid recipes return an error, never a truncated count.
    pub fn expanded_len(self) -> Result<usize, &'static str> {
        if self.has_arrays() {
            Ok(self.expand_arrays(OperandMirrors::default(), &OperandStyles::default())?.primitives.len())
        } else if self.valid() {
            Ok(self.primitives.len())
        } else {
            Err("Invalid SDF stack or evaluation budget exceeded")
        }
    }

    pub fn has_arrays(self) -> bool {
        self.primitives.iter().any(|p| p.array.is_some()) || self.groups.iter().any(|g| g.array.is_some())
    }

    /// Materialize complete group copies in order, then each member's copies
    /// inside its group. Keep disabled rows in the slot budget. No partial
    /// expansion is returned on invalid input or budget exhaustion.
    pub fn expand_arrays(self, mirrors: OperandMirrors, styles: &OperandStyles) -> Result<ExpandedStack, &'static str> {
        self.expand_arrays_with_sources(mirrors, styles).map(|(rows, _)| rows)
    }

    /// Expand and retain a source index and linear copy path per output row.
    pub fn expand_arrays_with_sources(
        self,
        mirrors: OperandMirrors,
        styles: &OperandStyles,
    ) -> Result<(ExpandedStack, OperandSources), &'static str> {
        if !self.valid_rows() {
            return Err("Invalid SDF array or operand");
        }
        let mut expansion = Expansion {
            stack: self,
            mirrors,
            styles,
            rows: ExpandedStack { primitives: Vec::new(), groups: Vec::new(), styles: OperandStyles::default() },
            sources: OperandSources::default(),
        };
        expansion.level(None, None, GroupTransform::IDENTITY, 0, [0; MAX_GROUP_DEPTH + 1])?;
        if expansion.rows.stack().symmetry_evaluations(&OperandMirrors::default()) > MAX_SYMMETRY_EVALUATIONS {
            return Err("SDF arrays exceed the symmetry evaluation limit");
        }
        Ok((expansion.rows, expansion.sources))
    }
}

struct Expansion<'a> {
    stack: Stack<'a>,
    mirrors: OperandMirrors,
    styles: &'a OperandStyles,
    rows: ExpandedStack,
    sources: OperandSources,
}

impl Expansion<'_> {
    fn level(
        &mut self,
        parent: Option<usize>,
        expanded_parent: Option<usize>,
        world: GroupTransform,
        depth: usize,
        mut copies: [u8; MAX_GROUP_DEPTH + 1],
    ) -> Result<(), &'static str> {
        let stack = self.stack;
        for row in stack.rows(parent) {
            match row {
                Row::Shape(index) => {
                    let mut p = stack.primitives[index];
                    p.symmetry = p.symmetry.with_legacy(self.mirrors.shapes[index]);
                    for (n, offset) in
                        LinearArray::offsets(p.array.take(), world.rotation * p.shape.rotation()).enumerate()
                    {
                        let slot = self.rows.primitives.len();
                        if slot == MAX_SHAPES {
                            return Err("SDF arrays exceed the primitive slot limit");
                        }
                        let copy = Primitive { center: p.center + world.inverse_delta(offset), ..p };
                        if !in_range(copy.center) || !in_range(world.point(copy.center)) {
                            return Err("SDF array member position is out of range");
                        }
                        self.rows.styles.shapes[slot] = self.styles.shapes[index];
                        self.rows.primitives.push(copy);
                        copies[depth] = n as u8;
                        self.sources.shapes.push(OperandSource { index, copies });
                    }
                }
                Row::Group(index) => {
                    let source = stack.groups[index];
                    for (n, offset) in
                        LinearArray::offsets(source.array, world.rotation * source.rotation()).enumerate()
                    {
                        let slot = self.rows.groups.len();
                        if slot == MAX_SHAPES {
                            return Err("SDF arrays exceed the group slot limit");
                        }
                        let group = Group {
                            parent: expanded_parent,
                            center: source.center + world.inverse_delta(offset),
                            start: self.rows.primitives.len(),
                            array: None,
                            symmetry: source.symmetry.with_legacy(self.mirrors.groups[index]),
                            ..source
                        };
                        let child = world.child(group);
                        if !in_range(group.center) || !in_range(child.center) {
                            return Err("SDF array group position is out of range");
                        }
                        self.rows.styles.groups[slot] = self.styles.groups[index];
                        self.rows.groups.push(group);
                        copies[depth] = n as u8;
                        self.sources.groups.push(OperandSource { index, copies });
                        self.level(Some(index), Some(slot), child, depth + 1, copies)?;
                        self.rows.groups[slot].count = self.rows.primitives.len() - group.start;
                    }
                }
            }
        }
        Ok(())
    }
}

fn in_range(point: Vec3) -> bool {
    point.is_finite() && point.abs().max_element() <= MAX_POSITION
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        sdf::{OperandSymmetry, Shape},
        symmetry::Axis,
    };

    const ARRAY: LinearArray = LinearArray { enabled: true, count: 2, space: ArraySpace::Local, spacing: Vec3::X };

    #[test]
    fn sdf_array_limits_include_disabled_rows_and_both_symmetry_levels() {
        let p = Primitive::new(Shape::Sphere { radius: 0.1 }, Vec3::ZERO, Operation::Add);
        let disabled = Primitive { enabled: false, ..p };
        let copies = |count| p.with_array(LinearArray { count, ..ARRAY });
        assert!(Stack::flat(&[copies(16)]).valid());
        assert!(Stack::flat(&[copies(15), disabled]).valid());
        let full = [copies(16); 4];
        assert_eq!(Stack::flat(&full).expanded_len(), Ok(64));
        assert!(Stack::flat(&[copies(16), copies(16), copies(16), copies(16), disabled]).expanded_len().is_err());
        assert!(Stack::flat(&[disabled; 65]).expanded_len().is_err());
        let shell = Operation::Shell { thickness: 0.1 };
        let group = Group::new(0, 1, Vec3::ZERO).with_array(ARRAY);
        for invalid in [
            copies(0),
            copies(17),
            Primitive { operation: shell, ..copies(1) },
            Primitive { center: Vec3::X * MAX_POSITION, ..copies(2) },
            p.with_array(LinearArray { spacing: Vec3::splat(f32::NAN), enabled: false, ..ARRAY }),
            p.with_array(LinearArray { spacing: Vec3::splat(f32::MAX), count: 3, ..ARRAY }),
        ] {
            let rows = [p, invalid];
            let stack = Stack::flat(&rows);
            assert!(stack.expand_arrays(OperandMirrors::default(), &OperandStyles::default()).is_err());
            assert!(stack.prepare(Vec3::ZERO).shapes.is_empty());
        }
        for g in [Group { operation: shell, ..group }, Group { center: Vec3::X * MAX_POSITION, ..group }] {
            assert!(!Stack { primitives: &[p], groups: &[g] }.valid());
        }
        let radial = |repetitions| OperandSymmetry::Radial { axis: Axis::Z, repetitions };
        let groups = [group.with_symmetry(radial(12))];
        // 2 groups x 2 members x 12 x 4 = 192.
        assert!(Stack { primitives: &[copies(2).with_symmetry(radial(4))], groups: &groups }.valid());
        assert!(!Stack { primitives: &[copies(2).with_symmetry(radial(5))], groups: &groups }.valid());
        assert_eq!(
            Stack { primitives: &[copies(16), copies(16)], groups: &[Group { count: 2, ..group }] }.expanded_len(),
            Ok(64)
        );
        assert!(
            Stack { primitives: &[copies(16), copies(16), disabled], groups: &[Group { count: 2, ..group }] }
                .expanded_len()
                .is_err()
        );
        assert!(Stack::flat(&[p.with_symmetry(radial(3)); 64]).valid());
        let mut over = [p.with_symmetry(radial(3)); 64];
        over[63].symmetry = radial(4);
        assert!(!Stack::flat(&over).valid());
    }

    #[test]
    fn sdf_array_world_offsets_ignore_scale_and_follow_order_and_style_indices() {
        let p = Primitive::new(Shape::Box { size: Vec3::ONE, degrees: Vec3::Z * 40.0 }, Vec3::X, Operation::Add)
            .with_local_scale(Vec3::new(0.5, 2.0, 1.2));
        let a = LinearArray { spacing: Vec3::new(-0.5, 0.3, 0.2), ..ARRAY };
        let rows = [p, p.with_array(a), p.with_array(LinearArray { space: ArraySpace::World, ..a }), p];
        let g =
            Group { center: Vec3::Y, scale: 1.8, degrees: Vec3::Y * 67.0, ..Group::new(1, 2, Vec3::Z).with_array(a) };
        let mut styles = OperandStyles::default();
        styles.shapes[2].paint_only = true;
        styles.groups[0].color = Some([25, 45, 100]);
        let mut mirrors = OperandMirrors::default();
        mirrors.shapes[1] = Some(Axis::Y);
        let expanded = Stack { primitives: &rows, groups: &[g] }.expand_arrays(mirrors, &styles).unwrap();
        assert!(!expanded.stack().has_arrays());
        assert_eq!(expanded.primitives.len(), 10);
        assert_eq!(expanded.primitives[9], p);
        for (i, group) in expanded.groups.iter().enumerate() {
            let start = 1 + 4 * i;
            assert_eq!(group.range(), start..start + 4);
            assert_eq!(group.pivot, g.pivot);
            assert_eq!(expanded.styles.groups[i], styles.groups[0]);
            let base = g.to_world(p.center) + g.rotation() * a.spacing * i as f32;
            for (j, delta) in [Vec3::ZERO, g.rotation() * (p.shape.rotation() * a.spacing), Vec3::ZERO, a.spacing]
                .into_iter()
                .enumerate()
            {
                let row = expanded.primitives[start + j];
                assert!(group.to_world(row.center).distance(base + delta) < 1e-5);
                assert_eq!(row.symmetry.copies(), if j < 2 { 2 } else { 1 });
                assert_eq!(expanded.styles.shapes[start + j].paint_only, j >= 2);
            }
        }
    }
}
