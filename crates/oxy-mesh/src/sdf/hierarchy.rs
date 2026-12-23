//! Source ranges are in preorder. A group owns a contiguous span of
//! primitive leaves, including those belonging to its subgroups.
use super::*;

pub const MAX_GROUP_DEPTH: usize = 3;

/// Original row and zero-based linear copy indices, outermost first.
/// For a primitive the final index is its own array copy. Unused slots
/// are zero. Procedural symmetry does not allocate additional rows.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct OperandSource {
    pub index: usize,
    pub copies: [u8; MAX_GROUP_DEPTH + 1],
}

/// Row-aligned picking information for expanded or prepared operands.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct OperandSources {
    pub shapes: Vec<OperandSource>,
    pub groups: Vec<OperandSource>,
}

/// Uniform transform from member coordinates to model coordinates.
#[derive(Clone, Copy, Debug)]
pub struct GroupTransform {
    pub pivot: Vec3,
    pub center: Vec3,
    pub rotation: Quat,
    pub scale: f32,
}

impl GroupTransform {
    pub const IDENTITY: Self = Self { pivot: Vec3::ZERO, center: Vec3::ZERO, rotation: Quat::IDENTITY, scale: 1.0 };

    pub fn point(self, p: Vec3) -> Vec3 {
        if self.rotation == Quat::IDENTITY && self.scale == 1.0 {
            p + (self.center - self.pivot)
        } else {
            self.center + self.rotation * ((p - self.pivot) * self.scale)
        }
    }

    pub fn inverse_delta(self, delta: Vec3) -> Vec3 {
        self.rotation.conjugate() * delta / self.scale
    }

    pub fn child(self, g: Group) -> Self {
        Self {
            pivot: g.pivot,
            center: self.point(g.center),
            rotation: if self.rotation == Quat::IDENTITY {
                g.rotation()
            } else {
                (self.rotation * g.rotation()).normalize()
            },
            scale: self.scale * g.scale,
        }
    }
}

impl Stack<'_> {
    /// Direct enclosing group in the current stack, before or after expansion.
    pub fn group_parent(self, index: usize) -> Option<usize> {
        self.groups.get(index)?.parent
    }

    pub fn group_transform(self, index: usize) -> Option<GroupTransform> {
        let mut chain = [index; MAX_GROUP_DEPTH];
        let mut depth = 1;
        while let Some(parent) = self.groups.get(chain[depth - 1])?.parent {
            if parent >= chain[depth - 1] || depth == MAX_GROUP_DEPTH {
                return None;
            }
            chain[depth] = parent;
            depth += 1;
        }
        Some(chain[..depth].iter().rev().fold(GroupTransform::IDENTITY, |world, &i| world.child(self.groups[i])))
    }

    /// Selection bounds include disabled rows, masks and cutters. Scene bounds
    /// instead use PreparedStack::bounds to respect Boolean composition.
    pub fn group_operand_bounds(self, index: usize) -> Option<Aabb> {
        self.groups.get(index)?;
        if self.has_arrays() {
            let (expanded, sources) =
                self.expand_arrays_with_sources(OperandMirrors::default(), &OperandStyles::default()).ok()?;
            let mut bounds = Aabb::EMPTY;
            for (i, source) in sources.groups.iter().enumerate() {
                if source.index == index {
                    bounds = bounds.union(&expanded.stack().operand_bounds(i));
                }
            }
            Some(bounds)
        } else {
            self.valid().then(|| self.operand_bounds(index))
        }
    }

    fn operand_bounds(self, i: usize) -> Aabb {
        let g = self.groups[i];
        let world = self.group_transform(i).expect("validated group");
        let mut bounds = Aabb::EMPTY;
        for row in self.rows(Some(i)) {
            let operand = match row {
                Row::Shape(index) => {
                    let (p, q) = world.transform_shape(self.primitives[index]);
                    p.bounds_with_rotation(q)
                }
                Row::Group(index) => self.operand_bounds(index),
            };
            bounds = bounds.union(&operand);
        }
        g.symmetry.bounds(expand(bounds, g.operation.scaled(world.scale / g.scale).clearance()), Vec3::ZERO)
    }

    pub fn has_nested_groups(self) -> bool {
        self.groups.iter().any(|g| g.parent.is_some())
    }

    pub(super) fn valid_rows(self) -> bool {
        if self.primitives.len() > MAX_SHAPES
            || self.groups.len() > MAX_SHAPES
            || !self.primitives.iter().all(|p| p.valid())
        {
            return false;
        }
        let mut ends = [0; MAX_GROUP_DEPTH];
        let mut ancestors = [None; MAX_GROUP_DEPTH + 1];
        let mut depth = 0;
        let mut previous = 0;
        for (index, &g) in self.groups.iter().enumerate() {
            while depth > 0 && g.start >= ends[depth - 1] {
                depth -= 1;
            }
            let end = g.range().end;
            if !g.valid()
                || g.start < previous
                || g.count == 0
                || end > self.primitives.len()
                || depth == MAX_GROUP_DEPTH
                || g.parent != ancestors[depth]
                || (depth > 0 && end > ends[depth - 1])
            {
                return false;
            }
            ends[depth] = end;
            previous = g.start;
            depth += 1;
            ancestors[depth] = Some(index);
        }
        true
    }

    pub(super) fn symmetry_evaluations(self, mirrors: &OperandMirrors) -> usize {
        let mut weights = [1usize; MAX_SHAPES];
        for (i, g) in self.groups.iter().enumerate() {
            let copies = if g.enabled { usize::from(g.symmetry.with_legacy(mirrors.groups[i]).copies()) } else { 0 };
            for w in &mut weights[g.range()] {
                *w *= copies;
            }
        }
        self.primitives
            .iter()
            .enumerate()
            .filter(|(_, p)| p.enabled)
            .map(|(i, p)| weights[i] * usize::from(p.symmetry.with_legacy(mirrors.shapes[i]).copies()))
            .sum()
    }
}

pub(super) enum Row {
    Shape(usize),
    Group(usize),
}

impl Stack<'_> {
    /// Walk direct children in leaf order, skipping complete subtrees.
    pub(super) fn rows(self, parent: Option<usize>) -> impl Iterator<Item = Row> {
        let range = parent.map_or(0..self.primitives.len(), |i| self.groups[i].range());
        let mut leaf = range.start;
        let mut group = parent.map_or(0, |i| i + 1);
        std::iter::from_fn(move || {
            if leaf == range.end {
                return None;
            }
            while group < self.groups.len() && self.groups[group].start < leaf {
                group += 1;
            }
            if group < self.groups.len() && self.groups[group].start == leaf {
                leaf = self.groups[group].range().end;
                Some(Row::Group(group))
            } else {
                leaf += 1;
                Some(Row::Shape(leaf - 1))
            }
        })
    }

    pub(super) fn prepare_rows(
        self,
        origin: Vec3,
        mirrors: OperandMirrors,
        styles: &OperandStyles,
        sources: Option<&OperandSources>,
    ) -> PreparedStack {
        let mut out = PreparedStack::empty(origin);
        out.shapes.reserve(self.primitives.len());
        Compiler { stack: self, mirrors, styles, sources }.level(None, GroupTransform::IDENTITY, &mut out);
        out
    }
}

impl PreparedStack {
    pub(super) fn empty(origin: Vec3) -> Self {
        Self {
            shapes: Vec::new(),
            groups: Vec::new(),
            subtree_ends: Vec::new(),
            sources: OperandSources::default(),
            mirrors: [None; MAX_SHAPES],
            styles: [OperandStyle::default(); MAX_SHAPES],
            splines: std::array::from_fn(|_| None),
            spline_radii: std::array::from_fn(|_| None),
            local_scales: [PreparedLocalScale::default(); MAX_SHAPES],
            origin,
        }
    }
}

struct Compiler<'a> {
    stack: Stack<'a>,
    mirrors: OperandMirrors,
    styles: &'a OperandStyles,
    sources: Option<&'a OperandSources>,
}

impl Compiler<'_> {
    fn level(&self, parent: Option<usize>, world: GroupTransform, out: &mut PreparedStack) {
        // Only the root can have a converted source before the first operand.
        let first = out.shapes.len();
        for row in self.stack.rows(parent) {
            let empty = parent.is_some() && first == out.shapes.len();
            match row {
                Row::Shape(i) => {
                    let p = self.stack.primitives[i];
                    let style = self.styles.shapes[i];
                    if !p.enabled || (empty && (!p.operation.seeds_surface() || style.paint_only)) {
                        continue;
                    }
                    let (mut p, rotation) = world.transform_shape(p);
                    p.symmetry = p.symmetry.with_legacy(self.mirrors.shapes[i]);
                    let inverse = (parent.is_some() || p.shape.degrees() != Vec3::ZERO).then(|| rotation.conjugate());
                    out.mirrors[out.shapes.len()] = p.symmetry.mirror_axis();
                    out.styles[out.shapes.len()] = style;
                    out.sources
                        .shapes
                        .push(self.sources.map_or(OperandSource { index: i, ..Default::default() }, |s| s.shapes[i]));
                    out.push_shape(Primitive { center: p.center - out.origin, ..p }, inverse);
                }
                Row::Group(i) => {
                    let g = self.stack.groups[i];
                    let style = self.styles.groups[i];
                    if !g.enabled || (empty && (!g.operation.seeds_surface() || style.paint_only)) {
                        continue;
                    }
                    let start = out.shapes.len();
                    let index = out.groups.len();
                    let symmetry = g.symmetry.with_legacy(self.mirrors.groups[i]);
                    out.groups.push(PreparedGroup {
                        start,
                        end: start,
                        operation: g.operation.scaled(world.scale),
                        blend: g.blend * world.scale,
                        blend_profile: g.blend_profile,
                        relief_edge: g.relief_edge.map(|e| e.scaled(world.scale)),
                        mirror: symmetry.mirror_axis(),
                        symmetry,
                        style,
                    });
                    out.sources
                        .groups
                        .push(self.sources.map_or(OperandSource { index: i, ..Default::default() }, |s| s.groups[i]));
                    out.subtree_ends.push(0);
                    self.level(Some(i), world.child(g), out);
                    if start == out.shapes.len() {
                        out.groups.pop();
                        out.sources.groups.pop();
                        out.subtree_ends.pop();
                    } else {
                        out.groups[index].end = out.shapes.len();
                        out.subtree_ends[index] = out.groups.len();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball() -> Primitive {
        Primitive::new(Shape::Sphere { radius: 0.2 }, Vec3::X, Operation::Add)
    }

    #[test]
    fn nested_ranges_and_evaluation_budgets_are_atomic() {
        let p = ball();
        let g = Group::new(0, 1, Vec3::ZERO);
        for invalid in [
            vec![g, g.with_parent(0), g.with_parent(1), g.with_parent(2)],
            vec![g.with_parent(0)],
            vec![g.with_parent(1), g.with_parent(0)],
            vec![g, g],
            vec![g, g.with_parent(0), g.with_parent(0)],
            vec![g, Group::new(1, 1, Vec3::ZERO).with_parent(0)],
            vec![g, g.with_parent(usize::MAX)],
            vec![Group { count: 2, ..g }, Group { start: 1, count: 2, ..g }],
            vec![Group { start: 1, ..g }, g],
            vec![Group { count: 0, ..g }],
            vec![Group { count: usize::MAX, ..g }],
            vec![g, Group { count: 2, ..g }],
        ] {
            let stack = Stack { primitives: &[p; 3], groups: &invalid };
            assert!(stack.expanded_len().is_err());
            assert!(stack.prepare(Vec3::ZERO).groups.is_empty());
            assert!(stack.bounds(Aabb::EMPTY).is_empty());
        }
        let radial = |repetitions| OperandSymmetry::Radial { axis: Axis::Z, repetitions };
        let mut groups = [
            g.with_symmetry(radial(2)),
            g.with_symmetry(radial(4)).with_parent(0),
            g.with_symmetry(radial(3)).with_parent(1),
        ];
        let array = LinearArray { enabled: true, count: 4, spacing: Vec3::X, space: ArraySpace::World };
        let p = p.with_array(array).with_symmetry(radial(2));
        let check = |groups: &[Group]| Stack { primitives: &[p], groups }.expanded_len();
        assert_eq!(check(&groups), Ok(4)); // 4 * 2 * 4 * 3 * 2
        groups[1].symmetry = radial(5);
        assert!(check(&groups).is_err());
        groups[1].enabled = false;
        assert_eq!(check(&groups), Ok(4));
        groups[0].array = Some(LinearArray { count: 16, ..array });
        assert_eq!(check(&groups), Ok(64));
        groups[2].array = Some(array);
        assert!(check(&groups).is_err());
    }

    #[test]
    fn nested_transforms_and_picking_follow_every_array_copy() {
        let array = LinearArray { enabled: true, count: 2, spacing: Vec3::X * 0.7, space: ArraySpace::Local };
        let p = ball().with_array(array).with_local_scale(Vec3::new(1., 2., 3.));
        let rows = [Primitive { enabled: false, ..ball() }, p];
        let groups = [
            Group {
                scale: 1.5,
                degrees: Vec3::Y * 33.,
                center: Vec3::Y,
                ..Group::new(0, 2, Vec3::Z).with_array(array)
            },
            Group {
                scale: 2.,
                degrees: Vec3::Z * 48.,
                center: Vec3::X,
                ..Group::new(1, 1, Vec3::Y).with_parent(0).with_array(array)
            },
            Group { scale: 0.5, degrees: Vec3::X * 20., ..Group::new(1, 1, Vec3::X).with_parent(1).with_array(array) },
        ];
        let stack = Stack { primitives: &rows, groups: &groups };
        let (expanded, map) =
            stack.expand_arrays_with_sources(OperandMirrors::default(), &OperandStyles::default()).unwrap();
        let prepared = stack.prepare(Vec3::ZERO);
        assert_eq!(expanded.primitives.len(), 18);
        assert!(expanded.stack().valid());
        assert_eq!(
            expanded.groups.iter().map(|g| g.parent).collect::<Vec<_>>(),
            [
                None,
                Some(0),
                Some(1),
                Some(1),
                Some(0),
                Some(4),
                Some(4),
                None,
                Some(7),
                Some(8),
                Some(8),
                Some(7),
                Some(11),
                Some(11)
            ]
        );
        assert_eq!(prepared.shapes.len(), 16);
        assert_eq!(prepared.sources.shapes, map.shapes.into_iter().filter(|s| s.index == 1).collect::<Vec<_>>());
        assert_eq!(prepared.sources.groups, map.groups);
        let [a, b, c] = groups;
        let start = a.to_world(b.to_world(c.to_world(p.center)));
        let r = a.rotation();
        let s = r * b.rotation();
        let t = s * c.rotation();
        for (i, source) in prepared.sources.shapes.iter().enumerate() {
            let [x, y, z, w] = source.copies.map(f32::from);
            assert_eq!(i, (8. * x + 4. * y + 2. * z + w) as usize);
            let expected = start + r * array.spacing * x + s * array.spacing * y + t * array.spacing * (z + w);
            let (shape, inverse) = prepared.shapes[i];
            assert!(shape.center.abs_diff_eq(expected, 1e-5));
            assert!(inverse.unwrap().conjugate().abs_diff_eq(t, 1e-5));
            assert_eq!(shape.local_scale, p.local_scale);
            let bounds = prepared.bounds(Aabb::EMPTY);
            assert!(shape.center.cmpgt(bounds.min).all() && shape.center.cmplt(bounds.max).all());
        }
    }
}
