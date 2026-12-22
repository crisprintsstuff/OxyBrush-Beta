//! Preview face connectivity before adding any automatic UV cuts.
use super::{Topology, UvEditError, root};
use std::collections::{HashMap, HashSet};

/// Interior edges and open rims, reusable until mesh topology changes.
pub struct SeamRegionGraph {
    faces: usize,
    links: Vec<([u32; 2], [usize; 2])>,
    rim: HashSet<u32>,
}

pub struct SeamRegions {
    /// One-based IDs in order of first source face.
    pub ids: Vec<u32>,
    pub count: u32,
    /// Degree-one cut vertices away from an open mesh boundary.
    pub loose_ends: Vec<u32>,
    /// Additional group cuts, excluding edges already marked.
    pub borders: Vec<[u32; 2]>,
}

impl SeamRegions {
    /// One-based IDs of connected regions the manual solver cannot flatten
    /// without more cuts. Supply the same marks (including drafts) as preview.
    pub fn needs_seams(
        &self,
        positions: &[glam::Vec3],
        triangles: &[[u32; 3]],
        marks: &[[u32; 2]],
    ) -> Result<Vec<u32>, UvEditError> {
        if self.ids.len() != triangles.len() {
            return Err(UvEditError::InvalidLayout);
        }
        let seams: Vec<_> = marks.iter().chain(&self.borders).copied().collect();
        let failed = crate::unwrap::failed_charts(positions, triangles, &seams).map_err(UvEditError::IslandUnwrap)?;
        Ok(failed.into_iter().map(|i| self.ids[i]).collect())
    }
}

impl SeamRegionGraph {
    pub fn new(triangles: &[[u32; 3]]) -> Result<Self, UvEditError> {
        let mut links = Vec::with_capacity(triangles.len() * 3 / 2);
        let mut rim = HashSet::new();
        for (edge, (a, b)) in Topology::edges(triangles)? {
            if let Some(b) = b {
                links.push((edge, [a.face, b.face]));
            } else {
                rim.extend(edge);
            }
        }
        // Merge sorted marks into this list on each edit. Avoid hashing
        // every uncut edge during repeated path edits on dense models.
        links.sort_unstable_by_key(|&(edge, _)| edge);
        Ok(Self { faces: triangles.len(), links, rim })
    }

    pub fn preview(&self, marks: &[[u32; 2]], groups: Option<&[u32]>) -> Result<SeamRegions, UvEditError> {
        if groups.is_some_and(|g| g.len() != self.faces) {
            return Err(UvEditError::InvalidLayout);
        }
        let mut cuts: Vec<_> = marks.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut pending = cuts.into_iter().peekable();
        let mut parent: Vec<_> = (0..self.faces).collect();
        let mut degree = HashMap::<u32, usize>::new();
        let mut borders = Vec::new();
        for &(edge, [a, b]) in &self.links {
            let marked = pending.next_if_eq(&edge).is_some();
            if marked || groups.is_some_and(|g| g[a] != g[b]) {
                if !marked {
                    borders.push(edge);
                }
                for v in edge {
                    *degree.entry(v).or_default() += 1;
                }
            } else {
                let (a, b) = (root(&mut parent, a), root(&mut parent, b));
                parent[a.max(b)] = a.min(b);
            }
        }
        if pending.next().is_some() {
            return Err(UvEditError::CutSelection);
        }
        let mut loose_ends: Vec<_> =
            degree.into_iter().filter_map(|(v, n)| (n == 1 && !self.rim.contains(&v)).then_some(v)).collect();
        loose_ends.sort_unstable();
        // The smaller root always wins, so its ID is ready before any child.
        let mut ids = vec![0; self.faces];
        let mut count = 0;
        for face in 0..self.faces {
            let component = root(&mut parent, face);
            if component == face {
                count += 1;
            }
            ids[face] = if component == face { count } else { ids[component] };
        }
        Ok(SeamRegions { ids, count, loose_ends, borders })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TETRA: [[u32; 3]; 4] = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]];

    #[test]
    fn check_finds_only_failing_parts_of_a_group_and_follows_interior_slits() {
        let mut p = vec![glam::Vec3::ZERO, glam::Vec3::X, glam::Vec3::Y, glam::Vec3::Z];
        p.extend([glam::Vec3::ZERO, glam::Vec3::X, glam::Vec3::Y]);
        let mut faces = TETRA.to_vec();
        faces.push([4, 5, 6]);
        let graph = SeamRegionGraph::new(&faces).unwrap();
        let check = |marks: &[[u32; 2]]| {
            let regions = graph.preview(marks, Some(&[42; 5])).unwrap();
            regions.needs_seams(&p, &faces, marks).unwrap()
        };
        assert_eq!(check(&[]), [1]);
        assert_eq!(check(&[[0, 1]]), [1]);
        assert!(check(&[[0, 1], [1, 2], [2, 0]]).is_empty());
        assert_eq!(check(&[]), [1]);
        let plane = oxy_mesh::primitives::plane(4, 1.);
        let graph = SeamRegionGraph::new(&plane.triangles).unwrap();
        let &[a, b] = &graph.links.iter().find(|(edge, _)| edge.iter().all(|v| !graph.rim.contains(v))).unwrap().0;
        for (marks, expected) in [(&[][..], &[][..]), (&[[a, b]][..], &[1][..])] {
            let regions = graph.preview(marks, None).unwrap();
            assert_eq!(regions.needs_seams(&plane.positions, &plane.triangles, marks).unwrap(), expected);
        }
    }

    #[test]
    fn open_close_and_reopen_a_loop_with_shared_group_edges() {
        let graph = SeamRegionGraph::new(&TETRA).unwrap();
        let path = [[1, 0], [1, 2], [2, 0]];
        for n in [0, 1, 2, 3, 2, 3, 0] {
            let regions = graph.preview(&path[..n], None).unwrap();
            assert_eq!(regions.count, if n == 3 { 2 } else { 1 });
            let ends = match n {
                1 => vec![0, 1],
                2 => vec![0, 2],
                _ => vec![],
            };
            assert_eq!(regions.loose_ends, ends);
            if n == 3 {
                assert_eq!(regions.ids, [1, 2, 2, 2]);
            }
        }
        let groups = [0, 4, 4, 4];
        let joined = graph.preview(&path[..2], Some(&groups)).unwrap();
        assert_eq!(joined.borders, [[0, 2]]);
        assert_eq!(joined.ids, [1, 2, 2, 2]);
        assert!(joined.loose_ends.is_empty());
        let branch = graph.preview(&[[0, 3]], Some(&groups)).unwrap();
        assert_eq!(branch.loose_ends, [3]);
    }

    #[test]
    fn open_rims_anchor_cuts_and_disconnected_faces_stay_separate() {
        let graph = SeamRegionGraph::new(&[[0, 1, 2], [0, 2, 3], [4, 5, 6]]).unwrap();
        let split = graph.preview(&[[0, 2], [2, 0]], Some(&[0; 3])).unwrap();
        assert_eq!(split.ids, [1, 2, 3]);
        assert!(split.loose_ends.is_empty());
        assert_eq!(graph.preview(&[], None).unwrap().ids, [1, 1, 2]);
        assert!(graph.preview(&[[0, 1]], None).is_err());
        assert!(graph.preview(&[], Some(&[0; 2])).is_err());
        assert!(SeamRegionGraph::new(&[[0, 1, 2], [1, 0, 3], [1, 0, 4]]).is_err());
    }
}
