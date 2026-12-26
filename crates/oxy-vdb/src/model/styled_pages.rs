//! Partition the final contour. Adaptive collapse, speck removal and normal
//! estimation all need neighbors on both sides of a page boundary.
use super::*;
use oxy_mesh::sdf::OperandStyles;

#[derive(Default, PartialEq)]
struct Page {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    colors: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

impl Page {
    fn mesh(&self) -> Mesh {
        let mut mesh = Mesh::new(self.positions.clone(), self.triangles.clone());
        // Mesh::new reorders vertices. Keep the whole contour's normals.
        for i in 0..mesh.vertex_count() {
            let v = mesh.source_vertices()[i] as usize;
            mesh.normals[i] = self.normals[v];
            mesh.color[i] = self.colors[v];
        }
        mesh
    }
}

type Pages = FxHashMap<[i32; 3], Page>;

fn partition(mesh: &Mesh, layout: SamplingLayout) -> Pages {
    // Whole-mesh face ordering can shift after a distant edit. Accumulate
    // the same area-weighted normals in double precision so rounding in
    // another page doesn't invalidate every GPU buffer.
    let mut sums = vec![glam::DVec3::ZERO; mesh.vertex_count()];
    let mut faces = FxHashMap::<_, Vec<_>>::default();
    for (t, &tri) in mesh.triangles.iter().enumerate() {
        let normal = mesh.face_normal_unnormalized(t as u32).as_dvec3();
        for v in tri {
            sums[v as usize] += normal;
        }
        let [a, b, c] = tri.map(|i| mesh.positions[i as usize]);
        let centroid = (a + b + c) / 3.;
        let origin = ((centroid - layout.origin) / layout.h).floor().as_ivec3() & IVec3::splat(-32);
        faces.entry(origin.to_array()).or_default().push(tri);
    }
    faces
        .into_par_iter()
        .map(|(key, mut tris)| {
            // Input order can change with the global Morton bounds.
            tris.sort_by_cached_key(|t| t.map(|i| mesh.positions[i as usize].to_array().map(f32::to_bits)));
            let mut ids = FxHashMap::default();
            let mut page = Page::default();
            for tri in tris {
                let local = tri.map(|v| {
                    *ids.entry(v).or_insert_with(|| {
                        let id = page.positions.len() as u32;
                        let i = v as usize;
                        page.positions.push(mesh.positions[i]);
                        page.normals.push(sums[i].as_vec3().normalize_or(Vec3::Z));
                        page.colors.push(mesh.color[i]);
                        id
                    })
                });
                page.triangles.push(local);
            }
            (key, page)
        })
        .collect()
}

pub(super) struct Snapshot {
    source: Option<Arc<MeshSource>>,
    primitives: Vec<Primitive>,
    groups: Vec<Group>,
    styles: OperandStyles,
    mode: ColorBlendMode,
    strokes: Vec<BrushStroke>,
    pending: Option<BrushStroke>,
    resolution: u32,
    adaptive: bool,
    options: BakeOptions,
    lattice: Option<(Vec3, f32)>,
    center: Vec3,
    pages: Pages,
}

impl StrokePreviewCache {
    /// Incremental, colored counterpart to [Self::mesh_with_styles]. A reset
    /// clears the consumer's map before applying replacements and removals.
    /// Apply successful results in order. If a stale result is dropped, use
    /// a fresh cache for the latest request to get a complete reset. Also
    /// start a fresh cache when switching documents sharing the same source.
    #[allow(clippy::too_many_arguments)]
    pub fn pages_with_styles(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        styles: &OperandStyles,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
    ) -> Result<PreviewPages, &'static str> {
        self.pages_with_styles_and_options(
            source,
            stack,
            styles,
            strokes,
            pending,
            resolution,
            adaptive_detail,
            BakeOptions::default(),
        )
    }

    /// Smooth the full contour before splitting pages, including across page boundaries.
    #[allow(clippy::too_many_arguments)]
    pub fn pages_with_styles_and_options(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        styles: &OperandStyles,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
        options: BakeOptions,
    ) -> Result<PreviewPages, &'static str> {
        self.pages_with_appearance(
            source,
            stack,
            styles.appearance(ColorBlendMode::Legacy),
            strokes,
            pending,
            resolution,
            adaptive_detail,
            options,
        )
    }

    /// Use the editable recipe's color mode together with its original style indices.
    #[allow(clippy::too_many_arguments)]
    pub fn pages_with_appearance(
        &mut self,
        source: Option<&Arc<MeshSource>>,
        stack: Stack<'_>,
        appearance: Appearance<'_>,
        strokes: &[BrushStroke],
        pending: Option<&BrushStroke>,
        resolution: u32,
        adaptive_detail: bool,
        options: BakeOptions,
    ) -> Result<PreviewPages, &'static str> {
        let Appearance { styles, mode } = appearance;
        let same_document = self.styled.as_ref().is_some_and(|old| {
            old.resolution == resolution
                && old.adaptive == adaptive_detail
                && old.options == options
                && match (&old.source, source) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                }
        });
        if same_document
            && let Some(old) = self.styled.as_mut()
            && old.primitives == stack.primitives
            && old.groups == stack.groups
            && old.strokes == strokes
            && old.pending.as_ref() == pending
            && old
                .styles
                .shapes
                .iter()
                .chain(&old.styles.groups)
                .zip(styles.shapes.iter().chain(&styles.groups))
                .all(|(a, b)| a.paint_only == b.paint_only)
        {
            // Swatches can influence distant copies through groups, blends
            // and symmetry. Resample colors without touching the contour.
            let mut updates = Vec::new();
            if old.styles != *styles || old.mode != mode {
                let sample = appearance::color_sampler(
                    source.map(Arc::as_ref),
                    stack,
                    OperandMirrors::default(),
                    appearance,
                    old.center,
                );
                updates = old
                    .pages
                    .par_iter_mut()
                    .filter_map(|(key, page)| {
                        let mut changed = false;
                        for (&p, color) in page.positions.iter().zip(&mut page.colors) {
                            let next = sample.as_ref().map_or(Vec3::ONE, |f| f(p));
                            changed |= next != *color;
                            *color = next;
                        }
                        changed.then(|| (*key, Some(page.mesh())))
                    })
                    .collect();
                old.styles = *styles;
                old.mode = mode;
            }
            return Ok(PreviewPages { reset: false, updates });
        }
        let mesh = appearance::styled_contour(
            source.map(Arc::as_ref),
            stack,
            OperandMirrors::default(),
            appearance,
            options,
            |geometry, _| match self.evaluate(
                source,
                geometry,
                strokes,
                pending,
                resolution,
                PreviewMode::StyledPages { adaptive_detail },
            )? {
                PreviewResult::Mesh(mesh) => Ok(mesh.map(|m| *m)),
                PreviewResult::Pages(_) => unreachable!(),
            },
        )?;
        let layout = self.checkpoint.as_ref().map(|saved| saved.layout);
        let lattice = layout.map(|l| (l.origin, l.h));
        let center = mesh.as_ref().map_or(Vec3::ZERO, |m| m.bounds().center());
        let pages = match (&mesh, layout) {
            (Some(mesh), Some(layout)) => partition(mesh, layout),
            _ => Pages::default(),
        };
        let previous = self.styled.as_ref().filter(|s| same_document && s.lattice == lattice);
        let mut updates: Vec<_> = pages
            .par_iter()
            .filter_map(|(key, page)| {
                (previous.and_then(|s| s.pages.get(key)) != Some(page)).then(|| (*key, Some(page.mesh())))
            })
            .collect();
        if let Some(old) = previous {
            updates.extend(old.pages.keys().filter(|key| !pages.contains_key(*key)).map(|key| (*key, None)));
        }
        let reset = previous.is_none();
        self.styled = Some(Box::new(Snapshot {
            source: source.cloned(),
            primitives: stack.primitives.to_vec(),
            groups: stack.groups.to_vec(),
            styles: *styles,
            mode,
            strokes: strokes.to_vec(),
            pending: pending.cloned(),
            resolution,
            adaptive: adaptive_detail,
            options,
            lattice,
            center,
            pages,
        }));
        Ok(PreviewPages { reset, updates })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::{sdf::OperandStyle, symmetry::Axis};

    fn facets<'a>(meshes: impl IntoIterator<Item = &'a Mesh>) -> Vec<[[[u32; 3]; 2]; 3]> {
        let mut result = Vec::new();
        for m in meshes {
            for tri in &m.triangles {
                let mut face =
                    tri.map(|i| [m.positions[i as usize], m.color[i as usize]].map(|v| v.to_array().map(f32::to_bits)));
                let start = (0..3).min_by_key(|&i| face[i]).unwrap();
                face.rotate_left(start);
                result.push(face);
            }
        }
        result.sort_unstable();
        result
    }

    fn scene() -> ([Primitive; 4], OperandStyles) {
        let body = Primitive::new(Shape::Sphere { radius: 1. }, Vec3::ZERO, Operation::Add);
        let cut = Primitive::new(Shape::Sphere { radius: 0.23 }, Vec3::Z * 0.93, Operation::Subtract);
        let paint = Primitive { center: Vec3::new(0.71, 0.12, 0.65), operation: Operation::Add, ..cut };
        let mut styles = OperandStyles::default();
        styles.shapes[0].color = Some([130, 210, 89]);
        styles.shapes[1].color = Some([80, 50, 210]);
        styles.shapes[2] = OperandStyle { color: Some([255, 0, 0]), paint_only: true };
        ([body, cut, paint, Primitive { enabled: false, ..body }], styles)
    }

    #[test]
    fn styled_pages_reconstruct_fresh_bakes_through_edits_and_recovery() {
        let (mut rows, mut styles) = scene();
        styles.shapes[2].paint_only = false;
        styles.groups[0].paint_only = true;
        let array = LinearArray { enabled: true, count: 2, spacing: Vec3::NEG_Y * 0.25, space: ArraySpace::Local };
        rows[2] = rows[2].with_array(array).with_symmetry(OperandSymmetry::Mirror {
            axis: Axis::X,
            width: 0.,
            profile: BlendProfile::Smooth,
        });
        let groups = [Group { degrees: Vec3::Z * 25., scale: 0.96, ..Group::new(2, 1, Vec3::ZERO) }
            .with_symmetry(OperandSymmetry::Radial { axis: Axis::Y, repetitions: 3 })];
        let cube = oxy_mesh::primitives::cube(1, 0.4);
        let source = Arc::new(MeshSource::new(cube.positions, cube.triangles).unwrap());
        let strokes = [
            BrushStroke::new(BrushOperation::PaintMask, 0.15, 0., vec![Vec3::Y]),
            BrushStroke::new(BrushOperation::Subtract, 0.27, 0., vec![Vec3::Y * 0.87]),
        ];
        let mut cache = StrokePreviewCache::default();
        let mut pages = FxHashMap::default();
        let mut check = |rows: &[Primitive],
                         styles: &OperandStyles,
                         source: Option<&Arc<MeshSource>>,
                         n: usize,
                         pending: bool,
                         adaptive: bool,
                         reset: bool| {
            let stack = Stack { primitives: rows, groups: &groups };
            let update = cache
                .pages_with_styles(source, stack, styles, &strokes[..n], pending.then(|| &strokes[n]), 32, adaptive)
                .unwrap();
            assert_eq!(update.reset, reset);
            if reset {
                pages.clear();
            }
            let changed = update.updates.len();
            for (key, m) in update.updates {
                if let Some(m) = m {
                    pages.insert(key, m);
                } else {
                    assert!(pages.remove(&key).is_some());
                }
            }
            let fresh =
                bake_stack_with_styles(source, stack, styles, &strokes[..n + usize::from(pending)], 32, adaptive)
                    .unwrap();
            assert!(facets(pages.values()) == facets(&fresh), "n={n} pending={pending} adaptive={adaptive}");
            changed
        };
        check(&rows, &styles, None, 0, false, false, true);
        assert_eq!(check(&rows, &styles, None, 0, false, false, false), 0);
        styles.shapes[2].color = Some([10, 20, 255]);
        assert!(check(&rows, &styles, None, 0, false, false, false) > 0);
        rows[1].center.x += 0.15;
        check(&rows, &styles, None, 0, false, false, false);
        check(&rows, &styles, None, 1, true, false, false);
        check(&rows, &styles, None, 2, false, false, false);
        check(&rows, &styles, None, 0, false, false, false);
        check(&rows, &styles, Some(&source), 0, false, true, true);
        check(&rows, &styles, Some(&source), 1, true, true, false);
        check(&rows, &styles, Some(&source), 2, false, true, false);
        styles.shapes[2].color = None;
        check(&rows, &styles, Some(&source), 2, false, true, false);
        // Drop a delta and recover on a new stream.
        let stack = Stack { primitives: &rows, groups: &groups };
        let _lost = cache.pages_with_styles(None, stack, &styles, &[], None, 32, false).unwrap();
        cache = StrokePreviewCache::default();
        let recovered = cache.pages_with_styles(None, stack, &styles, &[], None, 32, false).unwrap();
        assert!(recovered.reset && !recovered.updates.is_empty());
        assert!(cache.pages_with_stack(None, stack, &[], None, 32).unwrap().reset);
        assert!(cache.pages_with_styles(None, stack, &styles, &[], None, 32, false).unwrap().reset);
    }

    #[test]
    fn styled_pages_delete_disappearing_regions_and_reject_invalid_changes() {
        let (rows, styles) = scene();
        let mut cache = StrokePreviewCache::default();
        let cutter = Primitive { shape: Shape::Sphere { radius: 2. }, center: Vec3::ZERO, ..rows[1] };
        let mut request =
            |rows: &[Primitive], res| cache.pages_with_styles(None, Stack::flat(rows), &styles, &[], None, res, false);
        let initial = request(&rows[..1], 32).unwrap();
        assert!(!initial.updates.is_empty());
        assert!(request(&rows, 0).is_err());
        assert!(request(&rows[..1], 32).unwrap().updates.is_empty());
        let empty = request(&[rows[0], cutter], 32).unwrap();
        assert!(!empty.reset);
        assert_eq!(empty.updates.len(), initial.updates.len());
        assert!(empty.updates.iter().all(|(_, mesh)| mesh.is_none()));
        let clear = request(&[], 32).unwrap();
        assert!(clear.reset && clear.updates.is_empty());
    }
    #[test]
    fn local_changes_retain_distant_pages_even_when_face_order_changes() {
        let (mut rows, mut styles) = scene();
        let mut cache = StrokePreviewCache::default();
        let mut draw = |rows: &[Primitive], styles: &OperandStyles| {
            cache.pages_with_styles(None, Stack::flat(rows), styles, &[], None, 64, false).unwrap()
        };
        let count = draw(&rows, &styles).updates.len();
        rows[1].center.x += 0.08;
        let moved = draw(&rows, &styles);
        assert!(!moved.reset && (1..count).contains(&moved.updates.len()));
        styles.shapes[2].color = Some([0, 255, 80]);
        let recolored = draw(&rows, &styles);
        assert!(!recolored.reset && (1..count).contains(&recolored.updates.len()));
        styles.shapes[3].color = Some([0, 0, 255]);
        assert!(draw(&rows, &styles).updates.is_empty());
    }

    #[test]
    fn changing_color_mode_replaces_only_affected_pages() {
        use ColorBlendMode::{Continuous, Legacy};
        let (mut rows, styles) = scene();
        rows[1].blend = 0.19;
        rows[1].blend_profile = oxy_mesh::sdf::BlendProfile::Chamfer;
        let stack = Stack::flat(&rows);
        let mut cache = StrokePreviewCache::default();
        let mut pages = FxHashMap::default();
        let options = BakeOptions::default();
        for (i, mode) in [Legacy, Continuous, Legacy].into_iter().enumerate() {
            let look = styles.appearance(mode);
            let delta = cache.pages_with_appearance(None, stack, look, &[], None, 48, false, options).unwrap();
            assert_eq!(delta.reset, i == 0);
            assert!(!delta.updates.is_empty());
            if i > 0 {
                assert!(delta.updates.len() < pages.len());
            }
            for (key, mesh) in delta.updates {
                pages.insert(key, mesh.unwrap());
            }
            let fresh = crate::model::bake_stack_with_appearance(None, stack, look, &[], 48, false, options).unwrap();
            assert!(facets(pages.values()) == facets(&fresh));
        }
    }

    #[test]
    fn adaptive_pages_match_a_fresh_coarsened_contour() {
        let (rows, styles) = scene();
        let stack = Stack::flat(&rows);
        let strokes = [BrushStroke::new(BrushOperation::Smooth, 0.2, 0.5, vec![Vec3::Y])];
        let mut cache = StrokePreviewCache::default();
        let result = cache.pages_with_styles(None, stack, &styles, &strokes, None, 64, true).unwrap();
        let fresh = bake_stack_with_styles(None, stack, &styles, &strokes, 64, true).unwrap();
        assert!(facets(result.updates.iter().filter_map(|(_, m)| m.as_ref())) == facets(&fresh));
        let options = BakeOptions { smooth_passes: 2 };
        let result =
            cache.pages_with_styles_and_options(None, stack, &styles, &strokes, None, 64, true, options).unwrap();
        assert!(result.reset);
        let fresh = bake_stack_with_styles_and_options(None, stack, &styles, &strokes, 64, true, options).unwrap();
        assert!(facets(result.updates.iter().filter_map(|(_, m)| m.as_ref())) == facets(&fresh));
    }
}
