use super::{Coat, Frame, MAX_ROOTS, Mesh, Root, frame, guide_mask};
use crate::RayHit;
use glam::{Vec2, Vec3};
use std::sync::Arc;

pub const MAX_LOCKS: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub struct Lock {
    pub anchor: u32,
    pub roots: Arc<[u32]>,
    /// Direction and amount of lay in the anchor's tangent frame.
    pub direction: Vec2,
    /// Heading in the last compatible surface, for a paused coat.
    pub rebind_heading: Vec3,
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
        locks.push(Lock { anchor, roots: members.into(), direction: Vec2::ZERO, rebind_heading: Vec3::ZERO });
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

    pub fn lock_guide(&self, mesh: &Mesh, index: usize) -> Option<[Vec3; 2]> {
        let lock = self.locks.get(index)?;
        let root = &self.roots[lock.anchor as usize];
        if *mesh.hidden().get(root.triangle as usize)? {
            return None;
        }
        let pose = pose(root, mesh)?;
        let direction = pose.world(lock.direction);
        let axis = (pose.normal * (1.0 - 0.64 * direction.length()) + 0.64 * direction).normalize();
        Some([pose.point, pose.point + axis * self.settings.length])
    }

    /// Only allocate a root lookup when there is a directional lock.
    pub(super) fn lock_flows(&self, mesh: &Mesh) -> Vec<Option<Vec3>> {
        if self.locks.iter().all(|lock| lock.direction == Vec2::ZERO) {
            return Vec::new();
        }
        let mut flows = vec![None; self.roots.len()];
        for lock in self.locks.iter().filter(|lock| lock.direction != Vec2::ZERO) {
            if let Some(pose) = pose(&self.roots[lock.anchor as usize], mesh) {
                let flow = pose.world(lock.direction);
                for &root in &*lock.roots {
                    flows[root as usize] = Some(flow);
                }
            }
        }
        flows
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
                let (anchor, pose) = mapped[lock.anchor as usize]
                    .or_else(|| lock.roots.iter().find_map(|&root| mapped[root as usize]))?;
                Some(Lock {
                    anchor,
                    roots: members,
                    direction: pose.local(lock.rebind_heading).clamp_length_max(1.0),
                    rebind_heading: Vec3::ZERO,
                })
            })
            .collect::<Vec<_>>()
            .into()
    }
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
        let [base, tip] = coat.lock_guide(&mesh, index).unwrap();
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
        let [new_base, new_tip] = rebound.lock_guide(&new, index).unwrap();
        assert!(((tip - base) - (new_tip - new_base)).length() < 1e-5);
    }
}
