use glam::Vec3;

use super::{MAX_SIZE, MIN_SIZE};

pub const MAX_SPLINE_CONTROLS: usize = 8;
pub const MAX_SPLINE_SAMPLES: usize = 128;

/// Control points of an open, interpolating cubic sweep, in shape space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplinePoints {
    points: [Vec3; MAX_SPLINE_CONTROLS],
    count: u8,
}

impl SplinePoints {
    pub fn new(controls: &[Vec3]) -> Option<Self> {
        if !(2..=MAX_SPLINE_CONTROLS).contains(&controls.len()) {
            return None;
        }
        let mut points = [Vec3::ZERO; MAX_SPLINE_CONTROLS];
        points[..controls.len()].copy_from_slice(controls);
        let result = Self { points, count: controls.len() as u8 };
        result.valid().then_some(result)
    }

    pub fn as_slice(&self) -> &[Vec3] {
        &self.points[..usize::from(self.count)]
    }

    pub fn as_mut_slice(&mut self) -> &mut [Vec3] {
        &mut self.points[..usize::from(self.count)]
    }

    pub fn insert(&mut self, index: usize, point: Vec3) -> bool {
        let count = self.as_slice().len();
        if count == MAX_SPLINE_CONTROLS || index > count || !valid_point(point) {
            return false;
        }
        self.points.copy_within(index..count, index + 1);
        self.points[index] = point;
        self.count += 1;
        true
    }

    pub fn remove(&mut self, index: usize) -> bool {
        let count = self.as_slice().len();
        if count <= 2 || index >= count {
            return false;
        }
        self.points.copy_within(index + 1..count, index);
        self.points[count - 1] = Vec3::ZERO;
        self.count -= 1;
        true
    }

    /// Scale the centerline and its radius together.
    pub fn resize(&mut self, radius: &mut f32, scale: f32) {
        let limit = Vec3::splat(MAX_SIZE);
        let largest = self.as_slice().iter().fold(*radius, |size, p| size.max(p.abs().max_element()));
        let scale = scale.clamp(MIN_SIZE / *radius, MAX_SIZE / largest);
        for point in self.as_mut_slice() {
            *point = (*point * scale).clamp(-limit, limit);
        }
        *radius = (*radius * scale).clamp(MIN_SIZE, MAX_SIZE);
    }

    pub(super) fn valid(&self) -> bool {
        self.as_slice().iter().copied().all(valid_point)
    }

    pub(super) fn half_size(&self) -> Vec3 {
        self.segments().flat_map(|segment| segment.0).fold(self.points[0].abs(), |bound, point| bound.max(point.abs()))
    }

    fn segments(&self) -> impl Iterator<Item = Bezier> + '_ {
        let controls = self.as_slice();
        let tangent = move |i: usize| {
            let current = controls[i];
            let before = controls[..i].iter().rev().find(|&&p| p != current).copied().unwrap_or(current);
            let after = controls[i + 1..].iter().find(|&&p| p != current).copied().unwrap_or(current);
            ((current - before).normalize_or_zero() + (after - current).normalize_or_zero()).normalize_or_zero()
        };
        controls.windows(2).enumerate().filter_map(move |(i, pair)| {
            let a = pair[0];
            let b = pair[1];
            let reach = (b - a).length() / 3.0;
            (reach > 0.0).then(|| Bezier([a, a + tangent(i) * reach, b - tangent(i + 1) * reach, b]))
        })
    }

    /// Flatten the same spline for both evaluators. Split the least flat
    /// spans first so every control interval survives the sampling budget.
    pub fn samples(&self, radius: f32) -> Vec<Vec3> {
        let mut spans: Vec<_> = self.segments().map(|span| (span, span.error_squared())).collect();
        let tolerance = (radius * 0.002).max(1e-5).powi(2);
        while spans.len() + 1 < MAX_SPLINE_SAMPLES {
            let Some((i, &(span, error))) = spans.iter().enumerate().max_by(|(_, a), (_, b)| a.1.total_cmp(&b.1))
            else {
                break;
            };
            if error <= tolerance {
                break;
            }
            let (left, right) = span.split();
            spans[i] = (left, left.error_squared());
            spans.insert(i + 1, (right, right.error_squared()));
        }
        let mut points = vec![self.points[0]];
        points.extend(spans.into_iter().map(|(span, _)| span.0[3]));
        points
    }
}

fn valid_point(point: Vec3) -> bool {
    point.is_finite() && point.abs().max_element() <= MAX_SIZE
}

#[derive(Clone, Copy)]
struct Bezier([Vec3; 4]);

impl Bezier {
    fn split(self) -> (Self, Self) {
        let [a, b, c, d] = self.0;
        let ab = a.midpoint(b);
        let bc = b.midpoint(c);
        let cd = c.midpoint(d);
        let left = ab.midpoint(bc);
        let right = bc.midpoint(cd);
        let middle = left.midpoint(right);
        (Self([a, ab, left, middle]), Self([middle, right, cd, d]))
    }

    fn error_squared(self) -> f32 {
        let [a, b, c, d] = self.0;
        segment_distance_squared(b, a, d).max(segment_distance_squared(c, a, d))
    }
}

fn segment_distance_squared(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let offset = p - a;
    let delta = b - a;
    let along = (offset.dot(delta) / delta.length_squared().max(1e-20)).clamp(0.0, 1.0);
    (offset - delta * along).length_squared()
}

/// Distance to a continuous tube around the shared sampled centerline.
pub fn spline_distance(p: Vec3, samples: &[Vec3], radius: f32) -> f32 {
    samples
        .windows(2)
        .map(|edge| segment_distance_squared(p, edge[0], edge[1]))
        .fold(p.distance_squared(samples[0]), f32::min)
        .sqrt()
        - radius
}
