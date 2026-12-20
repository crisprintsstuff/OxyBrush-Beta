use glam::Vec3;

use super::{MAX_SIZE, MIN_SIZE};

pub const MAX_SPLINE_CONTROLS: usize = 8;
pub const MAX_SPLINE_SAMPLES: usize = 128;

/// Control points of an open, interpolating cubic sweep, in shape space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplinePoints {
    points: [Vec3; MAX_SPLINE_CONTROLS],
    radii: [f32; MAX_SPLINE_CONTROLS],
    count: u8,
}

/// A point on the interpolated centerline and its local sweep radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineControl {
    pub point: Vec3,
    pub radius: f32,
}

impl SplinePoints {
    pub fn new(controls: &[Vec3]) -> Option<Self> {
        if !(2..=MAX_SPLINE_CONTROLS).contains(&controls.len()) {
            return None;
        }
        let mut points = [Vec3::ZERO; MAX_SPLINE_CONTROLS];
        points[..controls.len()].copy_from_slice(controls);
        let result = Self { points, radii: [0.0; MAX_SPLINE_CONTROLS], count: controls.len() as u8 };
        result.valid().then_some(result)
    }

    pub fn as_slice(&self) -> &[Vec3] {
        &self.points[..usize::from(self.count)]
    }

    pub fn as_mut_slice(&mut self) -> &mut [Vec3] {
        &mut self.points[..usize::from(self.count)]
    }

    /// Set one radius per point. A spline without a profile uses the shape's
    /// uniform radius. Each explicit radius must be in `MIN_SIZE..=MAX_SIZE`.
    pub fn with_radii(mut self, radii: &[f32]) -> Option<Self> {
        if radii.len() != self.as_slice().len() || !radii.iter().copied().all(valid_radius) {
            return None;
        }
        self.radii[..radii.len()].copy_from_slice(radii);
        Some(self)
    }

    /// Explicit radii in control order, when present.
    pub fn radii(&self) -> Option<&[f32]> {
        (self.radii[0] != 0.0).then(|| &self.radii[..self.as_slice().len()])
    }

    /// Effective radius at an existing control, including the uniform fallback.
    pub fn radius_at(&self, index: usize, uniform_radius: f32) -> Option<f32> {
        (index < self.as_slice().len()).then(|| self.radii().map_or(uniform_radius, |radii| radii[index]))
    }

    /// Edit one radius. The first edit initializes every other control from
    /// the shape's existing uniform radius.
    pub fn set_radius(&mut self, index: usize, radius: f32, uniform_radius: f32) -> bool {
        let count = self.as_slice().len();
        if index >= count || !valid_radius(radius) || (self.radii().is_none() && !valid_radius(uniform_radius)) {
            return false;
        }
        if self.radii().is_none() {
            self.radii[..count].fill(uniform_radius);
        }
        self.radii[index] = radius;
        true
    }

    /// Evaluate a control interval at a finite parameter in `0..=1`.
    /// Radius follows a monotone cubic with zero slope at each control.
    pub fn interpolate(&self, segment: usize, t: f32, uniform_radius: f32) -> Option<SplineControl> {
        if !(0.0..=1.0).contains(&t) || segment >= self.as_slice().len() - 1 {
            return None;
        }
        let a = self.radius_at(segment, uniform_radius)?;
        let b = self.radius_at(segment + 1, uniform_radius)?;
        if !valid_radius(a) || !valid_radius(b) {
            return None;
        }
        let ramp = t * t * (3.0 - 2.0 * t);
        let point = if t == 0.0 {
            self.points[segment]
        } else if t == 1.0 {
            self.points[segment + 1]
        } else {
            self.segment(segment).at(t)
        };
        let radius = (a * (1.0 - ramp) + b * ramp).clamp(a.min(b), a.max(b));
        Some(SplineControl { point, radius })
    }

    /// Insert a point and its radius as a pair. Appending uses the current
    /// number of controls as the index.
    pub fn insert_with_radius(&mut self, index: usize, control: SplineControl, uniform_radius: f32) -> bool {
        if !valid_radius(control.radius) || (self.radii().is_none() && !valid_radius(uniform_radius)) {
            return false;
        }
        self.insert(index, control.point) && self.set_radius(index, control.radius, uniform_radius)
    }

    pub fn insert(&mut self, index: usize, point: Vec3) -> bool {
        let count = self.as_slice().len();
        if count == MAX_SPLINE_CONTROLS || index > count || !valid_point(point) {
            return false;
        }
        if self.radii().is_some() {
            let radius = self.radii[index.saturating_sub(1)].midpoint(self.radii[index.min(count - 1)]);
            self.radii.copy_within(index..count, index + 1);
            self.radii[index] = radius;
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
        self.radii.copy_within(index + 1..count, index);
        self.radii[count - 1] = 0.0;
        self.count -= 1;
        true
    }

    /// Scale the centerline and all its radii together.
    pub fn resize(&mut self, radius: &mut f32, scale: f32) {
        let limit = Vec3::splat(MAX_SIZE);
        let largest = self.as_slice().iter().fold(*radius, |size, p| size.max(p.abs().max_element()));
        let radii = self.radii().unwrap_or(&[]);
        let largest = radii.iter().copied().fold(largest, f32::max);
        let smallest = radii.iter().copied().fold(*radius, f32::min);
        let scale = scale.clamp(MIN_SIZE / smallest, MAX_SIZE / largest);
        self.scale_by(scale);
        for point in self.as_mut_slice() {
            *point = point.clamp(-limit, limit);
        }
        let count = self.as_slice().len();
        if self.radii().is_some() {
            for r in &mut self.radii[..count] {
                *r = r.clamp(MIN_SIZE, MAX_SIZE);
            }
        }
        *radius = (*radius * scale).clamp(MIN_SIZE, MAX_SIZE);
    }

    pub(super) fn scale_by(&mut self, scale: f32) {
        for point in self.as_mut_slice() {
            *point *= scale;
        }
        for radius in &mut self.radii {
            *radius *= scale;
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.as_slice().iter().copied().all(valid_point)
            && self.radii().is_none_or(|radii| radii.iter().copied().all(valid_radius))
    }

    pub(super) fn max_radius(&self, uniform_radius: f32) -> f32 {
        self.radii().map_or(uniform_radius, |radii| radii.iter().copied().fold(0.0, f32::max))
    }

    pub(super) fn half_size(&self) -> Vec3 {
        self.segments().flat_map(|segment| segment.0).fold(self.points[0].abs(), |bound, point| bound.max(point.abs()))
    }

    fn segment(&self, i: usize) -> Bezier {
        let controls = self.as_slice();
        let tangent = |i: usize| {
            let current = controls[i];
            let before = controls[..i].iter().rev().find(|&&p| p != current).copied().unwrap_or(current);
            let after = controls[i + 1..].iter().find(|&&p| p != current).copied().unwrap_or(current);
            ((current - before).normalize_or_zero() + (after - current).normalize_or_zero()).normalize_or_zero()
        };
        let a = controls[i];
        let b = controls[i + 1];
        let reach = (b - a).length() / 3.0;
        Bezier([a, a + tangent(i) * reach, b - tangent(i + 1) * reach, b])
    }

    fn segments(&self) -> impl Iterator<Item = Bezier> + '_ {
        (0..self.as_slice().len() - 1)
            .filter(|&i| (self.points[i + 1] - self.points[i]).length_squared() > 0.0)
            .map(|i| self.segment(i))
    }

    /// Flatten the same spline for both evaluators. Split the least flat
    /// spans first so every control interval survives the sampling budget.
    pub fn samples(&self, radius: f32) -> Vec<Vec3> {
        let mut spans: Vec<_> = self.segments().map(|span| (span, span.error_squared())).collect();
        let tolerance = (radius * 0.002).max(1e-5).powi(2);
        subdivide(&mut spans, tolerance, Bezier::split, Bezier::error_squared);
        let mut points = vec![self.points[0]];
        points.extend(spans.into_iter().map(|(span, _)| span.0[3]));
        points
    }

    /// Flatten the sweep for evaluation. Explicit uniform profiles reuse
    /// the same subdivisions and distance as a legacy uniform spline. If
    /// the returned radii are absent, use `radius_at(0, uniform_radius)`.
    pub fn sweep_samples(&self, uniform_radius: f32) -> (Vec<Vec3>, Option<Vec<f32>>) {
        let Some(radii) = self.radii().filter(|rs| rs.iter().any(|&r| r != rs[0])) else {
            return (self.samples(self.radii().map_or(uniform_radius, |radii| radii[0])), None);
        };
        let spans = radii
            .windows(2)
            .enumerate()
            .map(|(i, r)| SweepSpan { center: self.segment(i), radius: [r[0], r[0], r[1], r[1]] });
        let tolerance = (radii.iter().copied().fold(f32::INFINITY, f32::min) * 0.002).max(1e-5).powi(2);
        let mut spans: Vec<_> = spans.map(|span| (span, span.error_squared())).collect();
        subdivide(&mut spans, tolerance, SweepSpan::split, SweepSpan::error_squared);
        let mut points = vec![self.points[0]];
        let mut radii = vec![radii[0]];
        for (span, _) in spans {
            points.push(span.center.0[3]);
            radii.push(span.radius[3]);
        }
        (points, Some(radii))
    }
}

fn subdivide<T: Copy>(
    spans: &mut Vec<(T, f32)>,
    tolerance: f32,
    split: impl Fn(T) -> (T, T),
    error_squared: impl Fn(T) -> f32,
) {
    while spans.len() + 1 < MAX_SPLINE_SAMPLES {
        let Some((i, &(span, error))) = spans.iter().enumerate().max_by(|(_, a), (_, b)| a.1.total_cmp(&b.1)) else {
            break;
        };
        if error <= tolerance {
            break;
        }
        let (left, right) = split(span);
        spans[i] = (left, error_squared(left));
        spans.insert(i + 1, (right, error_squared(right)));
    }
}

fn valid_radius(radius: f32) -> bool {
    (MIN_SIZE..=MAX_SIZE).contains(&radius)
}

fn valid_point(point: Vec3) -> bool {
    point.is_finite() && point.abs().max_element() <= MAX_SIZE
}

#[derive(Clone, Copy)]
struct Bezier([Vec3; 4]);

impl Bezier {
    fn at(self, t: f32) -> Vec3 {
        let [a, b, c, d] = self.0;
        if a == d {
            return a;
        }
        let ab = a.lerp(b, t);
        let bc = b.lerp(c, t);
        let cd = c.lerp(d, t);
        ab.lerp(bc, t).lerp(bc.lerp(cd, t), t)
    }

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

#[derive(Clone, Copy)]
struct SweepSpan {
    center: Bezier,
    radius: [f32; 4],
}

impl SweepSpan {
    fn split(self) -> (Self, Self) {
        let [a, b, c, d] = self.radius;
        let ab = a.midpoint(b);
        let bc = b.midpoint(c);
        let cd = c.midpoint(d);
        let left = ab.midpoint(bc);
        let right = bc.midpoint(cd);
        let middle = left.midpoint(right);
        let (first, second) = self.center.split();
        (Self { center: first, radius: [a, ab, left, middle] }, Self { center: second, radius: [middle, right, cd, d] })
    }

    fn error_squared(self) -> f32 {
        let [a, b, c, d] = self.center.0;
        if a == d && a == b && a == c {
            return 0.0;
        }
        let [ra, rb, rc, rd] = self.radius;
        let error = |p: Vec3, radius: f32, t: f32| {
            // Bound the difference between both cubic curves and their
            // linear interpolation at the same parameter.
            (p.distance(a.lerp(d, t)) + (radius - (ra + (rd - ra) * t)).abs()).powi(2)
        };
        error(b, rb, 1.0 / 3.0).max(error(c, rc, 2.0 / 3.0))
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

/// Distance to the union of balls swept between the paired samples, with
/// linear radius on each sampled edge. Samples come from `sweep_samples`.
pub fn tapered_spline_distance(p: Vec3, samples: &[Vec3], radii: &[f32]) -> f32 {
    let mut best = p.distance(samples[0]) - radii[0];
    for (edge, radii) in samples.windows(2).zip(radii.windows(2)) {
        best = best.min(tapered_span_distance(p, edge[0], edge[1], radii[0], radii[1]));
    }
    best
}

fn tapered_span_distance(p: Vec3, a: Vec3, b: Vec3, ra: f32, rb: f32) -> f32 {
    let delta = b - a;
    let length = delta.length();
    let rise = rb - ra;
    // At a repeated point or a steep taper the larger ball contains the
    // whole span. This also avoids dividing by zero near unit slope.
    if length <= rise.abs() || length < 1e-10 {
        return if rise >= 0.0 { p.distance(b) - rb } else { p.distance(a) - ra };
    }
    let direction = delta / length;
    let offset = p - a;
    let axial = offset.dot(direction);
    let radial = (offset - direction * axial).length();
    // Minimize distance to the sphere center minus its linearly varying radius.
    let tangent = rise / ((length - rise.abs()) * (length + rise.abs())).sqrt();
    let along = (axial + radial * tangent).clamp(0.0, length);
    let t = along / length;
    (offset - direction * along).length() - (ra * (1.0 - t) + rb * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_keeps_each_radius_paired_with_its_control() {
        let mut controls = SplinePoints::new(&[Vec3::ZERO, Vec3::X, Vec3::X * 2.0]).unwrap();
        assert_eq!(controls.radii(), None);
        assert_eq!(controls.interpolate(0, 0.5, f32::NAN), None);
        assert!(controls.set_radius(1, 0.6, 0.2));
        assert_eq!(controls.radii(), Some([0.2, 0.6, 0.2].as_slice()));
        let interpolated = controls.interpolate(0, 0.25, 0.2).unwrap();
        assert!(interpolated.point.abs_diff_eq(Vec3::X * 0.25, 1e-6));
        assert!((interpolated.radius - 0.2625).abs() < 1e-6);
        assert!(controls.insert_with_radius(1, interpolated, 0.2));
        assert_eq!(controls.as_slice()[1], interpolated.point);
        assert_eq!(controls.radius_at(1, 0.2), Some(interpolated.radius));
        controls.as_mut_slice()[1] += Vec3::Y;
        assert_eq!(controls.radius_at(1, 0.2), Some(interpolated.radius));
        assert!(controls.remove(2));
        assert_eq!(controls.radii(), Some([0.2, interpolated.radius, 0.2].as_slice()));
        assert!(controls.insert(2, Vec3::ONE));
        assert_eq!(controls.radius_at(2, 0.2), Some(interpolated.radius.midpoint(0.2)));
        let before = controls;
        assert!(!controls.insert_with_radius(2, SplineControl { point: Vec3::X, radius: f32::NAN }, 0.2));
        assert!(!controls.set_radius(0, 0.0, 0.2));
        assert_eq!(before, controls);

        let mut radius = 0.2;
        controls.resize(&mut radius, 2.0);
        assert_eq!(controls.radius_at(1, radius), Some(2.0 * interpolated.radius));
        assert_eq!(controls.as_slice()[1], before.as_slice()[1] * 2.0);
        assert_eq!(radius, 0.4);
    }

    #[test]
    fn explicit_uniform_profile_uses_the_original_centerline_samples() {
        let points = [Vec3::ZERO, Vec3::ZERO, Vec3::X, Vec3::Y];
        let controls = SplinePoints::new(&points).unwrap();
        let explicit = controls.with_radii(&[0.35; 4]).unwrap();
        assert_eq!(controls.sweep_samples(0.35), (controls.samples(0.35), None));
        assert_eq!(explicit.sweep_samples(0.18), (controls.samples(0.35), None));
        assert!(controls.with_radii(&[0.35; 3]).is_none());
        assert!(controls.with_radii(&[0.35, 0.12, f32::INFINITY, 0.35]).is_none());
    }

    #[test]
    fn tapered_spans_handle_repeats_steep_slopes_and_interior_minima() {
        let a = Vec3::ZERO;
        let b = Vec3::X;
        let p = Vec3::new(0.3, 0.8, 0.0);
        for (ra, rb) in [(0.15, 0.45), (0.45, 0.15), (0.12, 1.11999)] {
            let analytic = tapered_span_distance(p, a, b, ra, rb);
            let reference = (0..=4096)
                .map(|i| {
                    let t = i as f32 / 4096.0;
                    p.distance(a.lerp(b, t)) - (ra * (1.0 - t) + rb * t)
                })
                .fold(f32::INFINITY, f32::min);
            assert!((analytic - reference).abs() < 1e-5);
        }
        assert_eq!(tapered_span_distance(p, a, b, 0.1, 1.3), p.distance(b) - 1.3);
        assert_eq!(tapered_span_distance(p, a, a, 0.9, 0.3), p.distance(a) - 0.9);

        let controls = SplinePoints::new(&[a, a, b]).unwrap().with_radii(&[0.14, 0.42, 0.7]).unwrap();
        let (points, radii) = controls.sweep_samples(0.1);
        let radii = radii.unwrap();
        assert_eq!(&points[..2], &[a, a]);
        assert_eq!(&radii[..2], &[0.14, 0.42]);
        assert_eq!(radii.last(), Some(&0.7));
        assert!(points.len() <= MAX_SPLINE_SAMPLES);
        assert!(radii.windows(2).all(|r| r[0] <= r[1]));
        assert!(tapered_spline_distance(p, &points, &radii).is_finite());
    }
}
