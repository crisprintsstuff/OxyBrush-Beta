//! Turn a local SVG's filled regions into an ordinary, closed mesh.
use crate::Error;
use glam::{DVec2, Vec3};
use i_overlay::core::{fill_rule::FillRule, overlay::Overlay, overlay_rule::OverlayRule};
use i_overlay::i_float::int::point::IntPoint;
use oxy_mesh::{Mesh, MeshData};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use usvg::tiny_skia_path::{PathSegment, Point};

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_POINTS: usize = 8192;
const MAX_BOUNDARY: usize = 32768;
// Coordinates are normalized to one scene unit before flattening or clipping.
const FLATNESS: f64 = 0.00025;
const GRID: f64 = 10_000_000.0;

type Outline = Vec<IntPoint<i32>>;

/// Load a single local SVG. The mesh fits in one unit across its largest
/// planar dimension, with its center at the origin and depth from -0.5 to 0.5.
/// Face groups 1, 2, and 3 identify the front cap, back cap, and walls.
pub fn read(path: &Path) -> Result<Mesh, Error> {
    let mut source = String::new();
    std::fs::File::open(path)?.take(MAX_BYTES + 1).read_to_string(&mut source)?;
    parse(&source)
}

pub fn parse(source: &str) -> Result<Mesh, Error> {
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
            other => return Err(Error::Unsupported(format!("SVG element <{other}>, use filled vector paths"))),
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
    let tree = usvg::Tree::from_xmltree(&xml, &options).map_err(|e| Error::Format(e.to_string()))?;
    let root = tree.root();
    let bounds = root.abs_bounding_box().ok_or_else(no_fill)?;
    let min = DVec2::new(f64::from(bounds.x()), f64::from(bounds.y()));
    let size = DVec2::new(f64::from(bounds.width()), f64::from(bounds.height()));
    let scale = size.max_element().recip();
    if !scale.is_finite() {
        return Err(no_fill());
    }

    let mut collector = Outlines { center: min + size * 0.5, scale, remaining: MAX_POINTS, resolved: Vec::new() };
    collector.group(root)?;
    // Each SVG element has its own fill rule. Its resolved contours now
    // share a common winding, so a single nonzero pass unions the elements.
    let shapes = Overlay::from_subj(&collector.resolved).overlay(OverlayRule::Subject, FillRule::NonZero);
    if shapes.is_empty() {
        return Err(no_fill());
    }
    if shapes.iter().flatten().map(Vec::len).sum::<usize>() > MAX_BOUNDARY {
        return Err(complexity());
    }

    let mut data = MeshData::default();
    let mut triangulator = earcut::Earcut::<f64>::new();
    for shape in shapes {
        extrude(&shape, &mut triangulator, &mut data)?;
    }
    // Root bounds can include stroke-only or hidden paths. Center and scale
    // using the actual extruded fill so the draft's size is predictable.
    let min = data.positions.iter().copied().reduce(Vec3::min).ok_or_else(no_fill)?;
    let max = data.positions.iter().copied().reduce(Vec3::max).ok_or_else(no_fill)?;
    let span = (max - min).truncate().max_element();
    let center = (min + max) * 0.5;
    for p in &mut data.positions {
        p.x = (p.x - center.x) / span;
        p.y = (p.y - center.y) / span;
    }
    let mesh = Mesh::from_data(data);
    if oxy_mesh::topo::inspect_import(&mesh).has_findings() {
        return Err(Error::Format("SVG outlines did not produce a closed, consistently wound mesh".into()));
    }
    Ok(mesh)
}

fn no_fill() -> Error {
    Error::Format("SVG has no filled outlines. Convert strokes or text to filled paths first.".into())
}

fn complexity() -> Error {
    Error::Format("SVG outlines exceed the import complexity limit".into())
}

struct Outlines {
    center: DVec2,
    scale: f64,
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
                _ => return Err(Error::Unsupported("SVG content other than filled vector shapes".into())),
            }
        }
        Ok(())
    }

    fn path(&mut self, path: &usvg::Path) -> Result<(), Error> {
        let Some(fill) = path.fill().filter(|fill| fill.opacity().get() > 0.0) else { return Ok(()) };
        let Some(data) = path.data().clone().transform(path.abs_transform()) else { return Ok(()) };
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
        if !outlines.is_empty() {
            let rule = match fill.rule() {
                usvg::FillRule::EvenOdd => FillRule::EvenOdd,
                usvg::FillRule::NonZero => FillRule::NonZero,
            };
            let shapes = Overlay::from_subj(&outlines).overlay(OverlayRule::Subject, rule);
            self.resolved.extend(shapes.into_iter().flatten());
            if self.resolved.iter().map(Vec::len).sum::<usize>() > MAX_BOUNDARY {
                return Err(complexity());
            }
        }
        Ok(())
    }
}

fn push_point(ring: &mut Outline, p: DVec2, remaining: &mut usize) -> Result<(), Error> {
    if !p.is_finite() || p.abs().max_element() > 2.0 {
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

    #[test]
    fn svg_reports_unavailable_features_and_bounds_input() {
        assert!(parse(&svg(r#"<path fill="none" stroke="black" d="M 0 0 L 60 60"/>"#)).is_err());
        assert!(parse(&svg(r#"<image href="photo.png" width="50" height="50"/>"#)).is_err());
        assert!(parse(r#"<!DOCTYPE svg [<!ENTITY name SYSTEM "local.svg">]><svg>&name;</svg>"#).is_err());
        assert!(parse(&svg("<path")).is_err());
        assert!(parse(&" ".repeat(MAX_BYTES as usize + 1)).is_err());
    }
}
