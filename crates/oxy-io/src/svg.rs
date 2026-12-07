//! Turn a local SVG's fills and strokes into an ordinary, closed mesh.
use crate::Error;
use glam::{DVec2, Vec2, Vec3};
use i_overlay::core::{fill_rule::FillRule, overlay::Overlay, overlay_rule::OverlayRule};
use i_overlay::i_float::int::point::IntPoint;
use oxy_mesh::{Mesh, MeshData};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use usvg::tiny_skia_path::{Path as VectorPath, PathBuilder, PathSegment, PathStroker, Point, Transform};

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_POINTS: usize = 8192;
const MAX_BOUNDARY: usize = 32768;
// Coordinates are normalized to one scene unit before flattening or clipping.
const FLATNESS: f64 = 0.00025;
const GRID: f64 = 10_000_000.0;

type Outline = Vec<IntPoint<i32>>;

/// Alignment of a stroke on a closed path. Open paths remain centered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StrokeAlignment {
    #[default]
    Centered,
    Inside,
    Outside,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeSettings {
    pub alignment: StrokeAlignment,
    pub width_scale: f32,
}

impl Default for StrokeSettings {
    fn default() -> Self {
        Self { alignment: StrokeAlignment::Centered, width_scale: 1.0 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StrokeControls {
    pub has_strokes: bool,
    pub has_closed_paths: bool,
}

/// A local SVG and the fixed mesh frame established by its original fills
/// and strokes. Changes to stroke width and alignment use the same frame.
#[derive(Debug)]
pub struct Drawing {
    tree: usvg::Tree,
    center: DVec2,
    scale: f64,
    mesh_center: Vec2,
    mesh_span: f32,
    controls: StrokeControls,
}

impl Drawing {
    pub fn read(path: &Path) -> Result<(Self, Mesh), Error> {
        let mut source = String::new();
        std::fs::File::open(path)?.take(MAX_BYTES + 1).read_to_string(&mut source)?;
        Self::parse(&source)
    }

    /// Return the drawing and its initial closed extrusion. Face groups 1,
    /// 2, and 3 identify the front cap, back cap, and walls.
    pub fn parse(source: &str) -> Result<(Self, Mesh), Error> {
        let tree = parse_tree(source)?;
        let bounds = tree.root().abs_stroke_bounding_box().ok_or_else(no_outline)?;
        let min = DVec2::new(f64::from(bounds.x()), f64::from(bounds.y()));
        let size = DVec2::new(f64::from(bounds.width()), f64::from(bounds.height()));
        let center = min + size * 0.5;
        let scale = size.max_element().recip();
        if !scale.is_finite() {
            return Err(no_outline());
        }
        let (data, controls) = build_data(tree.root(), center, scale, StrokeSettings::default())?;
        let (mesh_center, mesh_span) = mesh_frame(&data).ok_or_else(no_outline)?;
        let drawing = Self { tree, center, scale, mesh_center, mesh_span, controls };
        let mesh = drawing.finish(data)?;
        Ok((drawing, mesh))
    }

    pub fn stroke_controls(&self) -> StrokeControls {
        self.controls
    }

    pub fn mesh(&self, settings: StrokeSettings) -> Result<Mesh, Error> {
        if !(0.1..=4.0).contains(&settings.width_scale) {
            return Err(Error::Format("SVG stroke width must be between 0.1× and 4×".into()));
        }
        let (data, _) = build_data(self.tree.root(), self.center, self.scale, settings)?;
        self.finish(data)
    }

    fn finish(&self, mut data: MeshData) -> Result<Mesh, Error> {
        finish_mesh(&mut data, self.mesh_center, self.mesh_span)
            .ok_or_else(|| Error::Format("SVG outlines did not produce a closed, consistently wound mesh".into()))
    }
}

fn mesh_frame(data: &MeshData) -> Option<(Vec2, f32)> {
    let min = data.positions.iter().map(|p| p.truncate()).reduce(Vec2::min)?;
    let max = data.positions.iter().map(|p| p.truncate()).reduce(Vec2::max)?;
    Some(((min + max) * 0.5, (max - min).max_element()))
}

fn finish_mesh(data: &mut MeshData, center: Vec2, span: f32) -> Option<Mesh> {
    for p in &mut data.positions {
        *p = ((p.truncate() - center) / span).extend(p.z);
    }
    let mesh = Mesh::from_data(std::mem::take(data));
    (!oxy_mesh::topo::inspect_import(&mesh).has_findings()).then_some(mesh)
}

/// Extrude separate font outlines through the same union and cap pipeline
/// used by SVG. Font outlines enter in model coordinates with Y up, and
/// an optional stroke is measured in the same units as those outlines.
pub(crate) fn font_paths(paths: &[VectorPath], stroke: Option<(f32, StrokeAlignment)>) -> Result<Mesh, Error> {
    let min = paths.iter().map(|p| Vec2::new(p.bounds().left(), p.bounds().top())).reduce(Vec2::min);
    let max = paths.iter().map(|p| Vec2::new(p.bounds().right(), p.bounds().bottom())).reduce(Vec2::max);
    let (Some(min), Some(max)) = (min, max) else {
        return Err(Error::Format("Enter text containing visible glyphs".into()));
    };
    let span = (max - min).max_element();
    if !span.is_finite() || span <= 0.0 {
        return Err(Error::Format("Text has no visible outlines".into()));
    }
    let mut collector = Outlines {
        center: (((min + max) * 0.5) * Vec2::new(1.0, -1.0)).as_dvec2(),
        scale: f64::from(span).recip(),
        settings: StrokeSettings::default(),
        controls: StrokeControls::default(),
        remaining: MAX_POINTS,
        resolved: Vec::new(),
    };
    for path in paths {
        let contours = collector.contours(path, Transform::from_scale(1.0, -1.0))?;
        collector.add_contours(contours, FillRule::NonZero)?;
    }
    let mut data = cap_outlines(&collector.resolved)?;
    let (center, frame_span) = mesh_frame(&data).ok_or_else(|| Error::Format("Text has no visible outlines".into()))?;
    if let Some((width, alignment)) = stroke {
        let interior = Overlay::from_subj(&collector.resolved).overlay(OverlayRule::Subject, FillRule::NonZero);
        let mut path = PathBuilder::new();
        for ring in interior.iter().flatten() {
            let point = |p: &IntPoint<i32>| (p.x as f32 / GRID as f32, -p.y as f32 / GRID as f32);
            let Some((first, rest)) = ring.split_first() else { continue };
            let (x, y) = point(first);
            path.move_to(x, y);
            for p in rest {
                let (x, y) = point(p);
                path.line_to(x, y);
            }
            path.close();
        }
        let path = path.finish().ok_or_else(|| Error::Format("Text has no visible outline to stroke".into()))?;
        collector.center = DVec2::ZERO;
        collector.scale = 1.0;
        collector.remaining = MAX_POINTS;
        collector.resolved.clear();
        let style = usvg::tiny_skia_path::Stroke {
            width: width / span,
            line_join: usvg::tiny_skia_path::LineJoin::Round,
            ..Default::default()
        };
        let factor = if alignment == StrokeAlignment::Centered { 1.0 } else { 2.0 };
        let band = collector.stroke_contours(&path, Transform::identity(), &style, factor)?;
        let contours = clip_stroke(&band, &interior, alignment);
        data = cap_outlines(&contours)?;
    }
    finish_mesh(&mut data, center, frame_span)
        .ok_or_else(|| Error::Format("Text outlines did not produce a closed, consistently wound mesh".into()))
}

pub fn read(path: &Path) -> Result<Mesh, Error> {
    Drawing::read(path).map(|(_, mesh)| mesh)
}

pub fn parse(source: &str) -> Result<Mesh, Error> {
    Drawing::parse(source).map(|(_, mesh)| mesh)
}

fn parse_tree(source: &str) -> Result<usvg::Tree, Error> {
    if source.len() as u64 > MAX_BYTES {
        return Err(Error::Format("SVG exceeds the 2 MiB import limit".into()));
    }
    let xml = usvg::roxmltree::Document::parse_with_options(
        source,
        usvg::roxmltree::ParsingOptions { nodes_limit: 16_384, ..Default::default() },
    )
    .map_err(|e| Error::Format(e.to_string()))?;
    for node in xml.descendants().filter(|n| n.is_element()) {
        let tag = node.tag_name();
        if tag.namespace() != Some("http://www.w3.org/2000/svg") {
            continue;
        }
        match tag.name() {
            "svg" | "g" | "path" | "rect" | "circle" | "ellipse" | "polygon" | "polyline" | "line" | "defs"
            | "style" | "linearGradient" | "radialGradient" | "stop" | "title" | "desc" | "metadata" => {}
            other => return Err(Error::Unsupported(format!("SVG element <{other}>, use vector paths or shapes"))),
        }
        if node.attributes().any(|attr| attr.name() == "href" && !attr.value().starts_with('#')) {
            return Err(Error::Unsupported("SVG external references".into()));
        }
    }

    let options = usvg::Options {
        max_depth: 64,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    usvg::Tree::from_xmltree(&xml, &options).map_err(|e| Error::Format(e.to_string()))
}

fn build_data(
    root: &usvg::Group,
    center: DVec2,
    scale: f64,
    settings: StrokeSettings,
) -> Result<(MeshData, StrokeControls), Error> {
    let mut collector = Outlines {
        center,
        scale,
        settings,
        controls: StrokeControls::default(),
        remaining: MAX_POINTS,
        resolved: Vec::new(),
    };
    collector.group(root)?;
    // Resolve each source fill or stroke independently before unioning the
    // outlines so overlaps never introduce internal walls.
    Ok((cap_outlines(&collector.resolved)?, collector.controls))
}

fn cap_outlines(outlines: &[Outline]) -> Result<MeshData, Error> {
    let shapes = Overlay::from_subj(outlines).overlay(OverlayRule::Subject, FillRule::NonZero);
    if shapes.is_empty() {
        return Err(no_outline());
    }
    if shapes.iter().flatten().map(Vec::len).sum::<usize>() > MAX_BOUNDARY {
        return Err(complexity());
    }

    let mut data = MeshData::default();
    let mut triangulator = earcut::Earcut::<f64>::new();
    for shape in shapes {
        extrude(&shape, &mut triangulator, &mut data)?;
    }
    Ok(data)
}

fn no_outline() -> Error {
    Error::Format("SVG has no visible filled shapes or strokes. Convert text to vector paths first.".into())
}

fn complexity() -> Error {
    Error::Format("SVG outlines exceed the import complexity limit".into())
}

struct Outlines {
    center: DVec2,
    scale: f64,
    settings: StrokeSettings,
    controls: StrokeControls,
    remaining: usize,
    resolved: Vec<Outline>,
}

impl Outlines {
    fn group(&mut self, group: &usvg::Group) -> Result<(), Error> {
        if group.opacity().get() == 0.0 {
            return Ok(());
        }
        if group.clip_path().is_some() || group.mask().is_some() || !group.filters().is_empty() {
            return Err(Error::Unsupported("SVG clip paths, masks, and filters".into()));
        }
        for child in group.children() {
            match child {
                usvg::Node::Group(group) => self.group(group)?,
                usvg::Node::Path(path) if path.is_visible() => self.path(path)?,
                usvg::Node::Path(_) => {}
                _ => return Err(Error::Unsupported("SVG content other than vector paths and shapes".into())),
            }
        }
        Ok(())
    }

    fn path(&mut self, path: &usvg::Path) -> Result<(), Error> {
        let data = path.data();
        let transform = path.abs_transform();
        let fill = path.fill();
        if let Some(fill) = fill.filter(|fill| fill.opacity().get() > 0.0) {
            let contours = self.contours(data, transform)?;
            self.add_contours(contours, fill_rule(fill.rule()))?;
        }

        let Some(stroke) = path.stroke().filter(|stroke| stroke.opacity().get() > 0.0) else { return Ok(()) };
        self.controls.has_strokes = true;
        let closed = data.segments().any(|segment| matches!(segment, PathSegment::Close));
        self.controls.has_closed_paths |= closed;
        let style = stroke.to_tiny_skia();
        if !closed || self.settings.alignment == StrokeAlignment::Centered {
            let contours = self.stroke_contours(data, transform, &style, self.settings.width_scale)?;
            return self.add_contours(contours, FillRule::NonZero);
        }

        let (open, closed) = split_paths(data);
        if let Some(open) = open {
            let contours = self.stroke_contours(&open, transform, &style, self.settings.width_scale)?;
            self.add_contours(contours, FillRule::NonZero)?;
        }
        if let Some(closed) = closed {
            let band = self.stroke_contours(&closed, transform, &style, self.settings.width_scale * 2.0)?;
            if band.is_empty() {
                return Ok(());
            }
            let boundary = self.contours(&closed, transform)?;
            // Unfilled compound strokes use nesting to identify their inside.
            let rule = fill.map_or(FillRule::EvenOdd, |fill| fill_rule(fill.rule()));
            let interior = Overlay::from_subj(&boundary).overlay(OverlayRule::Subject, rule);
            self.add_resolved(clip_stroke(&band, &interior, self.settings.alignment))?;
        }
        Ok(())
    }

    fn stroke_contours(
        &mut self,
        data: &VectorPath,
        transform: Transform,
        style: &usvg::tiny_skia_path::Stroke,
        width_scale: f32,
    ) -> Result<Vec<Outline>, Error> {
        if data.len() > self.remaining {
            return Err(complexity());
        }
        let mut style = style.clone();
        style.width *= width_scale;
        let resolution =
            (PathStroker::compute_resolution_scale(&transform) * self.scale as f32 * 2048.0).clamp(0.0001, 10_000.0);
        let dashed;
        let data = if let Some(dash) = style.dash.take() {
            let Some(path) = data.dash(&dash, resolution) else { return Ok(Vec::new()) };
            if path.len() > self.remaining {
                return Err(complexity());
            }
            dashed = path;
            &dashed
        } else {
            data
        };
        let Some(outline) = data.stroke(&style, resolution) else { return Ok(Vec::new()) };
        self.contours(&outline, transform)
    }

    fn contours(&mut self, data: &VectorPath, transform: Transform) -> Result<Vec<Outline>, Error> {
        if data.len() > self.remaining {
            return Err(complexity());
        }
        let Some(data) = data.clone().transform(transform) else { return Ok(Vec::new()) };
        let center = self.center;
        let scale = self.scale;
        let point = |p: Point| (DVec2::new(f64::from(p.x), f64::from(p.y)) - center) * DVec2::new(scale, -scale);
        let mut outlines = Vec::new();
        let mut ring = Vec::new();
        let mut last = DVec2::ZERO;
        for segment in data.segments() {
            match segment {
                PathSegment::MoveTo(p) => {
                    finish_ring(&mut outlines, &mut ring);
                    last = point(p);
                    push_point(&mut ring, last, &mut self.remaining)?;
                }
                PathSegment::LineTo(p) => {
                    last = point(p);
                    push_point(&mut ring, last, &mut self.remaining)?;
                }
                PathSegment::QuadTo(control, target) => {
                    let control = point(control);
                    let target = point(target);
                    let a = last.lerp(control, 2.0 / 3.0);
                    let b = target.lerp(control, 2.0 / 3.0);
                    flatten([last, a, b, target], 0, &mut ring, &mut self.remaining)?;
                    last = target;
                }
                PathSegment::CubicTo(a, b, target) => {
                    let target = point(target);
                    flatten([last, point(a), point(b), target], 0, &mut ring, &mut self.remaining)?;
                    last = target;
                }
                PathSegment::Close => finish_ring(&mut outlines, &mut ring),
            }
        }
        // SVG fills implicitly close open subpaths.
        finish_ring(&mut outlines, &mut ring);
        Ok(outlines)
    }

    fn add_contours(&mut self, outlines: Vec<Outline>, rule: FillRule) -> Result<(), Error> {
        if outlines.is_empty() {
            return Ok(());
        }
        let shapes = Overlay::from_subj(&outlines).overlay(OverlayRule::Subject, rule);
        self.add_resolved(shapes.into_iter().flatten())
    }

    fn add_resolved(&mut self, outlines: impl IntoIterator<Item = Outline>) -> Result<(), Error> {
        self.resolved.extend(outlines);
        if self.resolved.iter().map(Vec::len).sum::<usize>() > MAX_BOUNDARY {
            return Err(complexity());
        }
        Ok(())
    }
}

fn clip_stroke(band: &[Outline], interior: &[Vec<Outline>], alignment: StrokeAlignment) -> Vec<Outline> {
    let operation = match alignment {
        StrokeAlignment::Centered => return band.to_vec(),
        StrokeAlignment::Inside => OverlayRule::Intersect,
        StrokeAlignment::Outside => OverlayRule::Difference,
    };
    Overlay::from_subj_and_clip(band, interior).overlay(operation, FillRule::NonZero).into_iter().flatten().collect()
}

fn fill_rule(rule: usvg::FillRule) -> FillRule {
    match rule {
        usvg::FillRule::EvenOdd => FillRule::EvenOdd,
        usvg::FillRule::NonZero => FillRule::NonZero,
    }
}

fn split_paths(path: &VectorPath) -> (Option<VectorPath>, Option<VectorPath>) {
    let mut open = PathBuilder::new();
    let mut closed = PathBuilder::new();
    let mut subpath = Vec::new();
    let mut append = |segments: &[PathSegment]| {
        let builder = if matches!(segments.last(), Some(PathSegment::Close)) { &mut closed } else { &mut open };
        for segment in segments {
            match *segment {
                PathSegment::MoveTo(p) => builder.move_to(p.x, p.y),
                PathSegment::LineTo(p) => builder.line_to(p.x, p.y),
                PathSegment::QuadTo(a, p) => builder.quad_to(a.x, a.y, p.x, p.y),
                PathSegment::CubicTo(a, b, p) => builder.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
                PathSegment::Close => builder.close(),
            }
        }
    };
    for segment in path.segments() {
        if matches!(segment, PathSegment::MoveTo(_)) {
            append(&subpath);
            subpath.clear();
        }
        subpath.push(segment);
    }
    append(&subpath);
    (open.finish(), closed.finish())
}

fn push_point(ring: &mut Outline, p: DVec2, remaining: &mut usize) -> Result<(), Error> {
    if !p.is_finite() || p.abs().max_element() > 32.0 {
        return Err(Error::Format("SVG contains coordinates outside the supported bounds".into()));
    }
    *remaining = remaining.checked_sub(1).ok_or_else(complexity)?;
    let next = IntPoint::new((p.x * GRID).round() as i32, (p.y * GRID).round() as i32);
    if ring.last() != Some(&next) {
        ring.push(next);
    }
    Ok(())
}

fn finish_ring(outlines: &mut Vec<Outline>, ring: &mut Outline) {
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    if ring.len() >= 3 {
        outlines.push(std::mem::take(ring));
    } else {
        ring.clear();
    }
}

fn flatten([start, a, b, end]: [DVec2; 4], depth: u8, ring: &mut Outline, remaining: &mut usize) -> Result<(), Error> {
    let chord = end - start;
    let deviation = |p: DVec2| {
        let t = ((p - start).dot(chord) / chord.length_squared().max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
        p.distance_squared(start + chord * t)
    };
    if deviation(a).max(deviation(b)) <= FLATNESS * FLATNESS {
        return push_point(ring, end, remaining);
    }
    if depth >= 14 {
        return Err(complexity());
    }
    let [m0, m1, m2] = [start.midpoint(a), a.midpoint(b), b.midpoint(end)];
    let [l, r] = [m0.midpoint(m1), m1.midpoint(m2)];
    let center = l.midpoint(r);
    flatten([start, m0, l, center], depth + 1, ring, remaining)?;
    flatten([center, r, m2, end], depth + 1, ring, remaining)
}

fn extrude(shape: &[Outline], earcut: &mut earcut::Earcut<f64>, data: &mut MeshData) -> Result<(), Error> {
    let mut points = Vec::new();
    let mut holes = Vec::new();
    let mut outline_edges = BTreeSet::new();
    let edge_key = |a: u32, b: u32| [a.min(b), a.max(b)];
    for contour in shape {
        let first = points.len() as u32;
        if first > 0 {
            holes.push(first);
        }
        let len = contour.len() as u32;
        outline_edges.extend((0..len).map(|i| edge_key(first + i, first + (i + 1) % len)));
        points.extend(contour.iter().map(|p| [f64::from(p.x) / GRID, f64::from(p.y) / GRID]));
    }
    let mut cap = Vec::new();
    earcut.earcut_slice(&points, &holes, &mut cap);
    // Use directed cap boundaries for the walls so the shared edges always
    // have opposite winding. Reject incomplete or ambiguous triangulations.
    let invalid_cap = || Error::Format("SVG outlines could not be capped as a closed mesh".into());
    let mut edges = BTreeMap::new();
    let first = data.positions.len() as u32;
    let back = first + points.len() as u32;
    for &[a, mut b, mut c] in cap.as_chunks::<3>().0 {
        let [p, q, r] = [a, b, c].map(|v| DVec2::from_array(points[v as usize]));
        let area = (q - p).perp_dot(r - p);
        if area == 0.0 {
            return Err(invalid_cap());
        }
        if area < 0.0 {
            std::mem::swap(&mut b, &mut c);
        }
        for (from, to) in [(a, b), (b, c), (c, a)] {
            let edge = edges.entry(edge_key(from, to)).or_insert((from, to, 0_u8));
            if edge.2 > 1 || (edge.2 == 1 && edge.0 == from) {
                return Err(invalid_cap());
            }
            edge.2 += 1;
        }
        data.triangles.extend([[first + a, first + b, first + c], [back + a, back + c, back + b]]);
        data.groups.extend([1, 2]);
    }
    let boundary: BTreeSet<_> = edges.iter().filter_map(|(key, edge)| (edge.2 == 1).then_some(*key)).collect();
    if cap.is_empty() || boundary != outline_edges {
        return Err(invalid_cap());
    }
    for (a, b, count) in edges.into_values() {
        if count == 1 {
            data.triangles.extend([[first + b, first + a, back + a], [first + b, back + a, back + b]]);
            data.groups.extend([3, 3]);
        }
    }
    for z in [0.5, -0.5] {
        data.positions.extend(points.iter().map(|&[x, y]| Vec3::new(x as f32, y as f32, z)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(body: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">{body}</svg>"#)
    }

    fn mesh(body: &str) -> Mesh {
        let mesh = parse(&svg(body)).expect("filled SVG");
        let report = oxy_mesh::topo::inspect_import(&mesh);
        assert!(!report.has_findings(), "{report:?}");
        let mut groups = BTreeSet::new();
        for (tri, &group) in mesh.triangles.iter().zip(mesh.groups()) {
            groups.insert(group);
            let [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
            let z = (b - a).cross(c - a).z;
            match group {
                1 => assert!(z > 0.0),
                2 => assert!(z < 0.0),
                3 => assert_eq!(z, 0.0),
                _ => panic!("unexpected group {group}"),
            }
        }
        assert_eq!(groups, [1, 2, 3].into_iter().collect());
        mesh
    }

    #[test]
    fn svg_holes_follow_each_fill_rule_before_union() {
        let outline = "M 0 0 H 100 V 100 H 0 Z M 25 25 H 75 V 75 H 25 Z";
        let even_odd = mesh(&format!(r#"<path fill-rule="evenodd" d="{outline}"/>"#));
        assert!(even_odd.raycast(Vec3::Z * 2.0, -Vec3::Z).is_none(), "the center stays open");
        assert!(even_odd.raycast(Vec3::new(0.4, 0.0, 2.0), -Vec3::Z).is_some());

        let nonzero = mesh(&format!(r#"<path d="{outline}"/>"#));
        assert!(nonzero.raycast(Vec3::Z * 2.0, -Vec3::Z).is_some(), "matching winding fills the center");
        let opposite = mesh(r#"<path d="M 0 0 H 100 V 100 H 0 Z M 25 25 V 75 H 75 V 25 Z"/>"#);
        assert!(opposite.raycast(Vec3::Z * 2.0, -Vec3::Z).is_none(), "opposite winding opens the center");

        let union =
            mesh(&format!(r#"<path fill-rule="evenodd" d="{outline}"/><rect x="40" y="40" width="20" height="20"/>"#,));
        assert!(union.raycast(Vec3::Z * 2.0, -Vec3::Z).is_some(), "an independent shape fills part of the hole");
        assert!(union.raycast(Vec3::new(0.15, 0.0, 2.0), -Vec3::Z).is_none());
    }

    #[test]
    fn svg_unions_overlapping_transformed_shapes_into_one_shell() {
        let mesh = mesh(
            r#"<rect width="70" height="40"/>
               <g transform="translate(100, 40) scale(-1)">
                 <path d="M 0 0 H 70 V 40 H 0 Z"/>
               </g>"#,
        );
        assert_eq!(mesh.vertex_count(), 8, "the union removes the shared interior boundaries");
        assert_eq!(mesh.triangle_count(), 12);
        let extent = mesh.bounds().extent();
        assert!((extent - Vec3::new(1.0, 0.4, 1.0)).abs().max_element() < 1e-5, "{extent}");
    }

    #[test]
    fn svg_flattens_curves_and_caps_a_concave_outline() {
        let mesh = mesh(
            r#"<g transform="translate(4 7) scale(0.8)">
                 <path d="M 3 10 Q 50 -15 90 10 V 85 H 65 V 50 H 30 V 85 H 3"/>
               </g>"#,
        );
        assert!(mesh.vertex_count() > 20);
        let extent = mesh.bounds().extent();
        assert_eq!(extent.truncate().max_element(), 1.0);
    }

    fn assert_closed(mesh: &Mesh) {
        let report = oxy_mesh::topo::inspect_import(mesh);
        assert!(!report.has_findings(), "{report:?}");
    }

    fn hit(mesh: &Mesh, x: f32, y: f32) -> bool {
        mesh.raycast(Vec3::new(x, y, 2.0), -Vec3::Z).is_some()
    }

    #[test]
    fn svg_open_stroke_extrudes_round_caps_and_stays_centered() {
        let (drawing, centered) = Drawing::parse(&svg(
            r#"<path d="M 10 50 H 90" fill="none" stroke="black" stroke-width="10" stroke-linecap="round"/>"#,
        ))
        .unwrap();
        assert!(drawing.stroke_controls().has_strokes);
        assert!(!drawing.stroke_controls().has_closed_paths);
        assert_closed(&centered);
        let extent = centered.bounds().extent();
        assert!((extent.y - 10.0 / 90.0).abs() < 1e-4, "{extent}");
        assert!(hit(&centered, 0.49, 0.005));
        assert!(!hit(&centered, 0.49, 0.049), "the cap is rounded");
        let inside = drawing.mesh(StrokeSettings { alignment: StrokeAlignment::Inside, width_scale: 1.0 }).unwrap();
        assert_eq!(inside.to_data(), centered.to_data());
        let wider = drawing.mesh(StrokeSettings { alignment: StrokeAlignment::Outside, width_scale: 2.0 }).unwrap();
        assert_closed(&wider);
        assert!((wider.bounds().extent().y - extent.y * 2.0).abs() < 1e-4);
        assert!(wider.bounds().extent().x > 1.0, "the original mesh frame is kept");
    }

    #[test]
    fn svg_closed_stroke_uses_inside_outside_and_centered_alignment() {
        let (drawing, centered) = Drawing::parse(&svg(
            r#"<rect x="10" y="10" width="80" height="80" fill="none" stroke="black" stroke-width="10"/>"#,
        ))
        .unwrap();
        assert!(drawing.stroke_controls().has_closed_paths);
        let inside = drawing.mesh(StrokeSettings { alignment: StrokeAlignment::Inside, width_scale: 1.0 }).unwrap();
        let outside = drawing.mesh(StrokeSettings { alignment: StrokeAlignment::Outside, width_scale: 1.0 }).unwrap();
        for mesh in [&centered, &inside, &outside] {
            assert_closed(mesh);
            assert!(!hit(mesh, 0.0, 0.0), "the stroke keeps the center open");
        }
        assert!(hit(&centered, 0.44, 0.0));
        assert!(!hit(&centered, 0.52, 0.0));
        assert!(hit(&inside, 0.37, 0.0));
        assert!(!hit(&inside, 0.53, 0.0));
        assert!(!hit(&outside, 0.37, 0.0));
        assert!(hit(&outside, 0.53, 0.0));
    }

    #[test]
    fn svg_stroke_distinguishes_dashes_and_unions_filled_borders() {
        let dashed =
            mesh(r#"<line x1="0" y1="50" x2="100" y2="50" stroke="black" stroke-width="8" stroke-dasharray="10 10"/>"#);
        assert!(hit(&dashed, -0.44, 0.0));
        assert!(!hit(&dashed, -0.33, 0.0));
        assert!(hit(&dashed, -0.22, 0.0));

        let (drawing, _) = Drawing::parse(&svg(
            r#"<rect x="10" y="10" width="80" height="80" fill="black" stroke="black" stroke-width="10"/>"#,
        ))
        .unwrap();
        let outside = drawing.mesh(StrokeSettings { alignment: StrokeAlignment::Outside, width_scale: 1.0 }).unwrap();
        assert_closed(&outside);
        assert_eq!(outside.triangle_count(), 12, "the shared stroke edge creates no internal walls");
        assert!(hit(&outside, 0.53, 0.0));
    }

    #[test]
    fn svg_mixed_subpaths_align_only_the_closed_contour() {
        let (drawing, centered) = Drawing::parse(&svg(
            r#"<path d="M 10 15 H 90 M 25 40 H 75 V 90 H 25 Z" fill="none" stroke="black" stroke-width="10"/>"#,
        ))
        .unwrap();
        let outside = drawing.mesh(StrokeSettings { alignment: StrokeAlignment::Outside, width_scale: 1.0 }).unwrap();
        assert_closed(&outside);
        assert_eq!(outside.bounds().max.y, centered.bounds().max.y, "the open stroke stays centered");
        assert!(outside.bounds().min.y < centered.bounds().min.y, "the closed stroke moves outward");
    }

    #[test]
    fn svg_reports_unavailable_features_and_bounds_input() {
        assert!(parse(&svg(r#"<path fill="none" stroke="none" d="M 0 0 L 60 60"/>"#)).is_err());
        assert!(parse(&svg(r#"<image href="photo.png" width="50" height="50"/>"#)).is_err());
        assert!(parse(r#"<!DOCTYPE svg [<!ENTITY name SYSTEM "local.svg">]><svg>&name;</svg>"#).is_err());
        assert!(parse(&svg("<path")).is_err());
        assert!(parse(&" ".repeat(MAX_BYTES as usize + 1)).is_err());
    }
}
