//! Offset the two caps of a planar extrusion and bridge them back to its walls.
use crate::Error;
use glam::{DVec2, Vec2};
use i_overlay::core::{fill_rule::FillRule, overlay::Overlay, overlay_rule::OverlayRule};
use i_overlay::i_float::int::point::IntPoint;
use oxy_mesh::{Mesh, MeshData};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EdgeFinish {
    pub front: f32,
    pub back: f32,
    pub rounded: bool,
}

impl EdgeFinish {
    pub fn is_hard(self) -> bool {
        self.front == 0.0 && self.back == 0.0
    }
}

fn narrow() -> Error {
    Error::Format("An edge radius is too large for this outline. Reduce the radius or set it to zero.".into())
}

struct Rim {
    front: Vec<u32>,
    back: Vec<u32>,
    xy: Vec<Vec2>,
    inward: Vec<Vec2>,
}

fn rims(data: &MeshData) -> Result<Vec<Rim>, Error> {
    let mut edges = BTreeMap::new();
    let mut back = BTreeMap::new();
    let xy_key = |v: u32| data.positions[v as usize].truncate().to_array().map(f32::to_bits);
    for (&[a, b, c], &group) in data.triangles.iter().zip(&data.groups) {
        match group {
            1 => {
                for (a, b) in [(a, b), (b, c), (c, a)] {
                    if edges.remove(&(b, a)).is_none() {
                        edges.insert((a, b), ());
                    }
                }
            }
            2 => {
                for v in [a, b, c] {
                    back.insert(xy_key(v), v);
                }
            }
            _ => {}
        }
    }
    let mut next = BTreeMap::new();
    for (a, b) in edges.into_keys() {
        if next.insert(a, b).is_some() {
            return Err(narrow());
        }
    }
    let mut rims = Vec::new();
    while let Some((&start, _)) = next.first_key_value() {
        let mut front = Vec::new();
        let mut v = start;
        loop {
            front.push(v);
            v = next.remove(&v).ok_or_else(narrow)?;
            if v == start {
                break;
            }
        }
        let xy: Vec<_> = front.iter().map(|&v| data.positions[v as usize].truncate()).collect();
        let mut inward = Vec::new();
        let mut other = Vec::new();
        for (i, &p) in xy.iter().enumerate() {
            let a = (p - xy[(i + xy.len() - 1) % xy.len()]).normalize_or_zero().perp();
            let b = (xy[(i + 1) % xy.len()] - p).normalize_or_zero().perp();
            let miter = (a + b) / (1.0 + a.dot(b));
            if !miter.is_finite() || miter.length() > 8.0 {
                return Err(narrow());
            }
            inward.push(miter);
            other.push(*back.get(&xy_key(front[i])).ok_or_else(narrow)?);
        }
        rims.push(Rim { front, back: other, xy, inward });
    }
    Ok(rims)
}

fn ring_area(ring: &[IntPoint<i32>]) -> f64 {
    let points = ring.iter().map(|p| DVec2::new(f64::from(p.x), f64::from(p.y)));
    points.clone().zip(points.cycle().skip(1)).map(|(a, b)| a.perp_dot(b)).sum::<f64>() * 0.5
}

fn validate_inset(rims: &[Rim], inset: f32) -> Result<(), Error> {
    const GRID: f32 = 10_000_000.0;
    let rings: Vec<Vec<_>> = rims
        .iter()
        .map(|rim| {
            rim.xy
                .iter()
                .zip(&rim.inward)
                .map(|(&p, &n)| {
                    let p = (p + n * inset) * GRID;
                    IntPoint::new(p.x.round() as i32, p.y.round() as i32)
                })
                .collect()
        })
        .collect();
    let expected: f64 = rings.iter().map(|ring| ring_area(ring)).sum();
    let union = Overlay::from_subj(&rings).overlay(OverlayRule::Subject, FillRule::NonZero);
    let boundary_count = union.iter().map(Vec::len).sum::<usize>();
    let area: f64 = union.iter().map(|shape| shape.iter().map(|ring| ring_area(ring)).sum::<f64>().abs()).sum();
    if expected <= 0.0 || boundary_count != rims.len() || (area - expected).abs() > expected * 0.00001 {
        return Err(narrow());
    }
    Ok(())
}

fn add_end(
    data: &mut MeshData,
    rims: &[Rim],
    wall: &mut [u32],
    inset: f32,
    rise: f32,
    front: bool,
    rounded: bool,
) -> Result<(), Error> {
    if inset == 0.0 {
        return Ok(());
    }
    validate_inset(rims, inset)?;
    validate_inset(rims, inset * 0.5)?;
    let side = if front { 1.0 } else { -1.0 };
    for rim in rims {
        let cap = if front { &rim.front } else { &rim.back };
        for ((&v, &p), &n) in cap.iter().zip(&rim.xy).zip(&rim.inward) {
            data.positions[v as usize] = (p + n * inset).extend(side * 0.5);
        }
        let steps = if rounded { 4 } else { 1 };
        let mut previous = cap.clone();
        for step in 1..=steps {
            let (inset_fraction, depth_fraction) = if step == steps {
                (0.0, 1.0)
            } else {
                let angle = std::f32::consts::FRAC_PI_2 * step as f32 / steps as f32;
                (1.0 - angle.sin(), 1.0 - angle.cos())
            };
            let ring: Vec<_> = rim
                .xy
                .iter()
                .zip(&rim.inward)
                .map(|(&p, &n)| {
                    let index = data.positions.len() as u32;
                    let z = side * (0.5 - depth_fraction * rise);
                    data.positions.push((p + n * inset * inset_fraction).extend(z));
                    index
                })
                .collect();
            for i in 0..cap.len() {
                let j = (i + 1) % cap.len();
                let mut triangles = [[previous[j], previous[i], ring[i]], [previous[j], ring[i], ring[j]]];
                if !front {
                    triangles.iter_mut().for_each(|tri| tri.swap(1, 2));
                }
                data.triangles.extend(triangles);
                data.groups.extend([if front { 4 } else { 5 }; 2]);
            }
            previous = ring;
        }
        for (&from, to) in cap.iter().zip(previous) {
            wall[from as usize] = to;
        }
    }
    Ok(())
}

/// Finish independent front and back edges. The input must be the planar,
/// normalized output of the SVG or text extrusion pipeline, before warping.
pub fn finish_edges(mesh: Mesh, size: f32, depth: f32, profile: EdgeFinish) -> Result<Mesh, Error> {
    if profile.is_hard() {
        return Ok(mesh);
    }
    if !size.is_finite()
        || size <= 0.0
        || !depth.is_finite()
        || !profile.front.is_finite()
        || !profile.back.is_finite()
        || profile.front < 0.0
        || profile.back < 0.0
        || profile.front + profile.back >= depth
    {
        return Err(Error::Format("Front and back radii together must be smaller than the extrusion depth.".into()));
    }
    let mut data = mesh.to_data();
    let rims = rims(&data)?;
    let original_count = data.triangles.len();
    let mut wall: Vec<u32> = (0..data.positions.len() as u32).collect();
    add_end(&mut data, &rims, &mut wall, profile.front / size, profile.front / depth, true, profile.rounded)?;
    add_end(&mut data, &rims, &mut wall, profile.back / size, profile.back / depth, false, profile.rounded)?;
    for (triangle, &group) in data.triangles[..original_count].iter_mut().zip(&data.groups) {
        if group == 3 {
            *triangle = triangle.map(|v| wall[v as usize]);
        } else {
            let [a, b, c] = triangle.map(|v| data.positions[v as usize]);
            let area = (b - a).cross(c - a).z;
            if area * if group == 1 { 1.0 } else { -1.0 } <= 0.0 {
                return Err(narrow());
            }
        }
    }
    data.mask.clear();
    data.hidden.clear();
    let mesh = Mesh::from_data(data);
    if oxy_mesh::topo::inspect_import(&mesh).has_findings() {
        return Err(narrow());
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_and_counters_survive_independent_edge_finishes() {
        let mesh = crate::svg::parse(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
            <path fill-rule="evenodd" d="M0 0h10v10H0z M3 3h4v4H3z"/>
        </svg>"#,
        )
        .unwrap();
        for rounded in [false, true] {
            let out = finish_edges(mesh.clone(), 2.0, 0.3, EdgeFinish { front: 0.08, back: 0.03, rounded }).unwrap();
            assert!(!oxy_mesh::topo::inspect_import(&out).has_findings());
            assert_eq!(mesh.bounds(), out.bounds());
            assert!(out.groups().contains(&4) && out.groups().contains(&5));
            assert_eq!(out.vertex_count() * 2, out.triangle_count());
        }
        assert!(finish_edges(mesh, 2.0, 1.0, EdgeFinish { front: 0.5, back: 0.0, rounded: false }).is_err());
    }
}
