use super::{Coat, Frame, MAX_ROOTS, Mesh, Root, frame, guide_mask};
use crate::RayHit;
use glam::{Mat4, Vec2, Vec3};
use std::sync::Arc;

pub const MAX_LOCKS: usize = 32;
pub const MAX_LOCK_POINTS: usize = 8;
const POINT_GAP: f32 = 1.0 / 32.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Lock {
    pub anchor: u32,
    pub roots: Arc<[u32]>,
    /// Direction and amount of lay in the anchor's tangent frame.
    pub direction: Vec2,
    /// Heading in the last compatible surface, for a paused coat.
    pub rebind_heading: Vec3,
    /// Height and forward bend in strand-length units. Empty uses the standard ribbon.
    pub points: Vec<Vec2>,
}

fn pose(root: &Root, mesh: &Mesh) -> Option<Frame> {
    frame(root, &mesh.positions, &mesh.normals, &mesh.triangles)
}

impl Coat {
    /// Select free roots within a brush dab after checking that the coat fits the mesh.
    pub fn add_lock(&mut self, mesh: &Mesh, hit: RayHit, radius: f32) -> Option<usize> {
        if self.locks.len() >= MAX_LOCKS || !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let mut occupied = vec![false; self.roots.len()];
        for lock in &*self.locks {
            for &root in &*lock.roots {
                occupied[root as usize] = true;
            }
        }
        let mut members = Vec::new();
        let mut nearest = None;
        let reach = radius * radius;
        let mut best_distance = reach;
        for (index, root) in self.roots.iter().enumerate() {
            if occupied[index]
                || mesh.hidden().get(root.triangle as usize).is_none_or(|hidden| *hidden)
                || guide_mask(root, mesh) >= 0.999
            {
                continue;
            }
            let Some(pose) = pose(root, mesh) else { continue };
            let distance = pose.point.distance_squared(hit.point);
            if distance >= reach || pose.normal.dot(hit.normal) <= 0.25 {
                continue;
            }
            let index = index as u32;
            members.push(index);
            if distance < best_distance {
                nearest = Some(index);
                best_distance = distance;
            }
        }
        let anchor = nearest?;
        let locks = Arc::make_mut(&mut self.locks);
        let index = locks.len();
        locks.push(Lock {
            anchor,
            roots: members.into(),
            direction: Vec2::ZERO,
            rebind_heading: Vec3::ZERO,
            points: Vec::new(),
        });
        Some(index)
    }

    /// Turn a world-space drag into a change in the guide's tangent direction.
    pub fn lay_lock(&mut self, mesh: &Mesh, index: usize, initial: Vec2, delta: Vec3, radius: f32) -> bool {
        let Some(lock) = self.locks.get(index) else { return false };
        let Some(pose) = pose(&self.roots[lock.anchor as usize], mesh) else { return false };
        let direction = (initial + pose.local(delta) / radius.max(1e-6)).clamp_length_max(1.0);
        if !direction.is_finite() || lock.direction == direction {
            return false;
        }
        Arc::make_mut(&mut self.locks)[index].direction = direction;
        true
    }

    pub fn lock_profile(&self, index: usize) -> Option<&[Vec2]> {
        let lock = self.locks.get(index)?;
        Some(if lock.points.is_empty() { &super::RIBBON_GUIDE } else { &lock.points })
    }

    pub fn lock_frame(&self, mesh: &Mesh, index: usize) -> Option<Mat4> {
        let lock = self.locks.get(index)?;
        let root = &self.roots[lock.anchor as usize];
        if *mesh.hidden().get(root.triangle as usize)? {
            return None;
        }
        let pose = pose(root, mesh)?;
        let flow = if lock.direction == Vec2::ZERO {
            self.groom_flow(mesh, lock.anchor as usize)
        } else {
            pose.world(lock.direction)
        };
        self.strand_matrix(mesh, root, self.settings.length, flow, None)
    }

    pub fn lock_guide(&self, mesh: &Mesh, index: usize) -> Option<Vec<Vec3>> {
        let frame = self.lock_frame(mesh, index)?;
        Some(self.lock_profile(index)?.iter().map(|p| super::guide_position(frame, *p)).collect())
    }

    pub fn move_lock_point(&mut self, index: usize, point: usize, value: Vec2) -> bool {
        let Some(points) = self.lock_profile(index) else { return false };
        let mut points = points.to_vec();
        if point == 0 || point >= points.len() || !value.is_finite() {
            return false;
        }
        let height = if point + 1 == points.len() {
            1.0
        } else {
            let min = points[point - 1].x + POINT_GAP;
            let max = points[point + 1].x - POINT_GAP;
            value.x.clamp(min.min(max), max)
        };
        let value = Vec2::new(height, value.y.clamp(-1.0, 1.0));
        if points[point] == value {
            return false;
        }
        points[point] = value;
        if !valid_lock_points(&points) {
            return false;
        }
        Arc::make_mut(&mut self.locks)[index].points = points;
        true
    }

    pub fn insert_lock_point(&mut self, index: usize, selected: usize) -> Option<usize> {
        let mut points = self.lock_profile(index)?.to_vec();
        if points.len() == MAX_LOCK_POINTS {
            return None;
        }
        let left = selected.min(points.len() - 2);
        let midpoint = points[left].lerp(points[left + 1], 0.5);
        points.insert(left + 1, midpoint);
        if !valid_lock_points(&points) {
            return None;
        }
        Arc::make_mut(&mut self.locks)[index].points = points;
        Some(left + 1)
    }

    pub fn remove_lock_point(&mut self, index: usize, point: usize) -> bool {
        let Some(points) = self.lock_profile(index) else { return false };
        if point == 0 || point >= points.len() - 1 {
            return false;
        }
        let mut points = points.to_vec();
        points.remove(point);
        Arc::make_mut(&mut self.locks)[index].points = points;
        true
    }

    /// Only allocate a root lookup for laid or edited locks.
    pub(super) fn lock_indices(&self, styled: &[bool; MAX_LOCKS]) -> Vec<Option<usize>> {
        if !styled.iter().any(|&value| value)
            && self.locks.iter().all(|lock| lock.direction == Vec2::ZERO && lock.points.is_empty())
        {
            return Vec::new();
        }
        let mut indices = vec![None; self.roots.len()];
        for (index, lock) in self.locks.iter().enumerate() {
            if styled[index] || lock.direction != Vec2::ZERO || !lock.points.is_empty() {
                for &root in &*lock.roots {
                    indices[root as usize] = Some(index);
                }
            }
        }
        indices
    }

    pub(super) fn remember_locks(&mut self, poses: &[Option<Frame>]) {
        for lock in Arc::make_mut(&mut self.locks) {
            lock.rebind_heading = poses[lock.anchor as usize].map_or(Vec3::ZERO, |pose| pose.world(lock.direction));
        }
    }

    pub(super) fn rebind_locks(&self, mapped: &[Option<(u32, Frame)>]) -> Arc<Vec<Lock>> {
        self.locks
            .iter()
            .filter_map(|lock| {
                let members: Arc<[u32]> =
                    lock.roots.iter().filter_map(|&root| mapped[root as usize].map(|m| m.0)).collect();
                let (anchor, pose) = mapped_anchor(lock, mapped)?;
                Some(Lock {
                    anchor,
                    roots: members,
                    direction: pose.local(lock.rebind_heading).clamp_length_max(1.0),
                    rebind_heading: Vec3::ZERO,
                    points: lock.points.clone(),
                })
            })
            .collect::<Vec<_>>()
            .into()
    }
}

pub(super) fn mapped_anchor(lock: &Lock, mapped: &[Option<(u32, Frame)>]) -> Option<(u32, Frame)> {
    mapped[lock.anchor as usize].or_else(|| lock.roots.iter().find_map(|&root| mapped[root as usize]))
}

pub fn valid_lock_points(points: &[Vec2]) -> bool {
    points.is_empty()
        || ((2..=MAX_LOCK_POINTS).contains(&points.len())
            && points[0] == Vec2::ZERO
            && points.last().is_some_and(|point| point.x == 1.0)
            && points.iter().all(|point| point.is_finite() && point.y.abs() <= 1.0)
            && points.windows(2).all(|pair| pair[1].x - pair[0].x >= POINT_GAP))
}

/// Check the entire saved partition before using indices to build strand flows.
pub fn valid_locks(locks: &[Lock], root_count: usize) -> bool {
    if locks.len() > MAX_LOCKS || root_count > MAX_ROOTS {
        return false;
    }
    let mut seen = vec![false; root_count];
    locks.iter().all(|lock| {
        lock.roots.contains(&lock.anchor)
            && lock.direction.length_squared() <= 1.001
            && lock.rebind_heading.length_squared() <= 1.001
            && valid_lock_points(&lock.points)
            && lock
                .roots
                .iter()
                .all(|&root| seen.get_mut(root as usize).is_some_and(|used| !std::mem::replace(used, true)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fur::Settings;

    #[test]
    fn a_lock_moves_only_its_members_and_survives_rebind() {
        let mesh = crate::primitives::plane(16, 2.0);
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        let initial = coat.transforms(&mesh);
        let hit = RayHit { t: 1.0, point: Vec3::ZERO, triangle: 0, normal: Vec3::Y };
        let index = coat.add_lock(&mesh, hit, 0.4).unwrap();
        assert!(coat.add_lock(&mesh, hit, 0.4).is_none());
        assert_eq!(coat.transforms(&mesh), initial);
        let members = coat.locks[index].roots.clone();
        assert!(coat.lay_lock(&mesh, index, Vec2::ZERO, Vec3::X, 0.4));
        let guide = coat.lock_guide(&mesh, index).unwrap();
        let (base, tip) = (guide[0], *guide.last().unwrap());
        assert!((tip - base).dot(Vec3::X) > 0.0);
        for (i, (before, after)) in initial.iter().zip(coat.transforms(&mesh)).enumerate() {
            assert_eq!(before.w_axis, after.w_axis);
            assert!((before.y_axis.length() - after.y_axis.length()).abs() < 1e-6);
            assert_eq!(before.y_axis != after.y_axis, members.contains(&(i as u32)));
        }
        coat.remember_surface(&mesh);
        let new = crate::primitives::plane(8, 2.0);
        let rebound = coat.rebind(&new).unwrap();
        assert_eq!(rebound.locks[index].roots.len(), members.len());
        let guide = rebound.lock_guide(&new, index).unwrap();
        let (new_base, new_tip) = (guide[0], *guide.last().unwrap());
        assert!(((tip - base) - (new_tip - new_base)).length() < 1e-5);
    }

    #[test]
    fn guide_edits_keep_roots_and_use_one_shared_profile_per_lock() {
        let mesh = crate::primitives::plane(16, 2.0);
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        let hit = RayHit { t: 1.0, point: Vec3::ZERO, triangle: 0, normal: Vec3::Y };
        let index = coat.add_lock(&mesh, hit, 0.4).unwrap();
        let before = coat.transforms(&mesh);
        let inserted = coat.insert_lock_point(index, 1).unwrap();
        assert_eq!(coat.lock_profile(index).unwrap().len(), 5);
        let midpoint = coat.lock_profile(index).unwrap()[inserted];
        assert!(coat.move_lock_point(index, inserted, midpoint + Vec2::Y * 0.35));
        let points = &coat.locks[index].points;
        let members = &coat.locks[index].roots;
        let guide = coat.lock_guide(&mesh, index).unwrap();
        for (root, (prior, strand)) in before.iter().zip(coat.strands(&mesh)).enumerate() {
            assert_eq!(prior.w_axis, strand.transform.w_axis);
            assert!((prior.y_axis.length() - strand.transform.y_axis.length()).abs() < 1e-6);
            if members.contains(&(root as u32)) {
                assert_eq!(strand.lock, Some(index));
                assert_eq!(strand.points, points);
                if root == coat.locks[index].anchor as usize {
                    let frame = coat.lock_frame(&mesh, index).unwrap();
                    let offset = super::super::guide_position(strand.transform, points[inserted]) - guide[0];
                    let scale = strand.transform.y_axis.length() / frame.y_axis.length();
                    assert!(offset.distance((guide[inserted] - guide[0]) * scale) < 1e-6);
                }
            } else {
                assert!(strand.lock.is_none());
                assert_eq!(*prior, strand.transform);
            }
        }
        assert!(!coat.remove_lock_point(index, 0));
        assert!(!coat.move_lock_point(index, inserted, Vec2::NAN));
        coat.remember_surface(&mesh);
        let rebound = coat.rebind(&crate::primitives::plane(8, 2.0)).unwrap();
        assert_eq!(rebound.locks[index].points, coat.locks[index].points);
        assert!(coat.remove_lock_point(index, inserted));
        assert_eq!(coat.lock_profile(index).unwrap().len(), 4);
    }
}
