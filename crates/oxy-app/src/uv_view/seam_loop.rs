//! Trace the same four-way junctions as Poly Edit's edge loop tool, directly
//! on the displayed mesh. Hover must not build a cage or scan the whole piece.

use std::collections::HashSet;

use oxy_mesh::Mesh;

fn edge(a: u32, b: u32) -> [u32; 2] {
    [a.min(b), a.max(b)]
}

/// Walk the triangle fan once, counting only spokes shown in the wireframe.
/// The second of four is opposite the incoming edge, even on a bent surface
/// or when adjacent quads were triangulated in different directions.
pub(super) fn opposite(mesh: &Mesh, from: u32, at: u32) -> Option<u32> {
    let mut links = [[0; 2]; 8]; // Four quads touch at most eight triangles here.
    let mut n = 0;
    for face in mesh.vertex_triangles(at).iter() {
        if mesh.hidden()[face as usize] {
            return None;
        }
        let tri = mesh.triangles[face as usize];
        let i = tri.iter().position(|&v| v == at)?;
        *links.get_mut(n)? = [tri[(i + 1) % 3], tri[(i + 2) % 3]];
        n += 1;
    }
    let mut current = from;
    let mut spokes = 0;
    let mut next = None;
    while n > 0 {
        let mut incident = links[..n].iter().enumerate().filter(|(_, pair)| pair.contains(&current));
        let (i, &[a, b]) = incident.next()?;
        // Two choices at the start, then exactly one unused link. Reject
        // boundaries, branches and disconnected fans instead of guessing.
        if incident.count() != usize::from(current == from) {
            return None;
        }
        n -= 1;
        links.swap(i, n);
        current = if a == current { b } else { a };
        if current == from {
            return if n == 0 && spokes == 3 { next } else { None };
        }
        if !mesh.is_inner_edge(edge(at, current)) {
            spokes += 1;
            if spokes == 2 {
                next = Some(current);
            }
        }
    }
    None
}

/// The picker supplies a canonical interior edge. A previously marked
/// triangulation diagonal can still be cleared individually.
pub(super) fn trace(mesh: &Mesh, seed: [u32; 2]) -> Vec<[u32; 2]> {
    let mut edges = vec![seed];
    if mesh.is_inner_edge(seed) {
        return edges;
    }
    let [a, b] = seed;
    let mut seen = HashSet::from([seed]);
    for (mut from, mut at) in [(a, b), (b, a)] {
        while let Some(next) = opposite(mesh, from, at) {
            let key = edge(at, next);
            if !seen.insert(key) {
                break;
            }
            edges.push(key);
            (from, at) = (at, next);
        }
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    #[test]
    fn hidden_faces_interrupt_the_loop_and_diagonals_do_not_start_one() {
        let mut mesh = primitives::lathe(&[(1., -1.), (1., 0.), (1., 1.)], 12, false, false);
        let diagonal = *mesh.quad_diagonals_ref().iter().next().unwrap();
        assert_eq!(trace(&mesh, diagonal), [diagonal]);
        // Use source numbers to pick the equator opposite the hidden strip.
        let v = |i| mesh.source_vertices().iter().position(|&s| s == i).unwrap() as u32;
        let seed = edge(v(12), v(13));
        let hidden = mesh.triangles.iter().map(|t| t.contains(&v(18))).collect();
        mesh.set_hidden(hidden);
        let path = trace(&mesh, seed);
        assert!(path.len() > 1 && path.len() < 12);
        assert!(path.iter().flatten().all(|&v| !mesh.is_vertex_hidden(v)));
    }

    #[test]
    fn stop_at_poles_and_nonmanifold_junctions() {
        let sphere = primitives::uv_sphere(12, 6, 1.);
        let pole = sphere.positions.iter().position(|p| p.y == 1.).unwrap() as u32;
        let face = sphere.vertex_triangles(pole).iter().next().unwrap();
        let v = sphere.triangles[face as usize].into_iter().find(|&v| v != pole).unwrap();
        let line = trace(&sphere, edge(v, pole));
        assert_eq!(line.len(), 6);
        assert_eq!(line.iter().filter(|e| e.contains(&pole)).count(), 1);

        let mut data = primitives::plane(4, 2.).to_data();
        let v = |x, z| data.positions.iter().position(|p| p.x == x && p.z == z).unwrap() as u32;
        let seed = edge(v(0., 0.), v(0., 0.5));
        let extra = [v(0., 0.), v(0.5, 0.), v(0.5, -0.5)];
        data.triangles.push(extra);
        let mesh = Mesh::from_data(data);
        let index = |v| mesh.source_vertices().iter().position(|&s| s == v).unwrap() as u32;
        let path = trace(&mesh, edge(index(seed[0]), index(seed[1])));
        assert!(path.iter().flatten().all(|&v| mesh.positions[v as usize].z >= 0.));
    }
}
