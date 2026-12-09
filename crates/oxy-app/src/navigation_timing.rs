//! Opt-in desktop measurements for returning from a dense close-up.

use oxy_render::Camera;
use std::fmt::Write;
use std::time::{Duration, Instant};

use crate::navigation_preview::{Revision, SETTLE};

#[derive(Clone, Copy)]
pub(crate) struct View {
    pub mesh: Revision,
    pub camera: Camera,
    pub rect: [f32; 4],
    pub preview_enabled: bool,
}

#[derive(Default)]
pub(crate) struct Stages {
    pub mesh_sync: Duration,
    pub upload_wait: Duration,
    pub acquire: Duration,
    pub submit_present: Duration,
    pub pages: Option<(usize, usize)>,
    pub coarse: bool,
}

#[derive(Default)]
pub(crate) struct Profiler {
    view: Option<View>,
    current: Option<Capture>,
    latest: [Option<Capture>; 2],
}

struct Capture {
    view: View,
    started: Instant,
    last_move: Instant,
    first_coarse: Option<Duration>,
    full_after_move: Option<Duration>,
    last_present: Option<Instant>,
    frame_count: usize,
    coarse_count: usize,
    frame_times: Vec<Duration>,
    frame_intervals: Vec<Duration>,
    stages: Stages,
}

const MAX_SAMPLES: usize = 512;

impl Profiler {
    // A tab switch, edit, resize or preference change establishes a new
    // starting view. None interrupts a capture for a view that cannot use paging.
    pub(crate) fn observe(&mut self, view: Option<View>, now: Instant) -> bool {
        let previous = std::mem::replace(&mut self.view, view);
        let (Some(old), Some(view)) = (previous, view) else {
            self.current = None;
            return false;
        };
        if old.mesh != view.mesh || old.rect != view.rect || old.preview_enabled != view.preview_enabled {
            self.current = None;
            return false;
        }
        if old.camera != view.camera {
            let capture = self.current.get_or_insert_with(|| Capture {
                view,
                started: now,
                last_move: now,
                first_coarse: None,
                full_after_move: None,
                last_present: None,
                frame_count: 0,
                coarse_count: 0,
                frame_times: Vec::new(),
                frame_intervals: Vec::new(),
                stages: Stages::default(),
            });
            capture.last_move = now;
            capture.full_after_move = None;
            capture.stages = Stages { pages: capture.stages.pages, ..Default::default() };
        }
        // Once full detail is drawn, an idle redraw can close the recording
        // without contributing extra frames and idle time to the comparison.
        self.current.as_ref().is_some_and(|capture| capture.full_after_move.is_none())
    }

    pub(crate) fn presented(
        &mut self,
        started: Instant,
        presented: Instant,
        idle: bool,
        stages: Stages,
    ) -> Option<Duration> {
        let capture = self.current.as_mut()?;
        if capture.full_after_move.is_none() {
            capture.record(started, presented, stages);
        }
        if idle && capture.full_after_move.is_some() {
            if started.duration_since(capture.last_move) < SETTLE {
                return Some(SETTLE.saturating_sub(presented.duration_since(capture.last_move)));
            }
            let capture = self.current.take().expect("completed capture");
            let mode = usize::from(capture.view.preview_enabled);
            self.latest[mode] = Some(capture);
        }
        None
    }

    pub(crate) fn write_report(&self, output: &mut String, mesh: Revision) {
        let mut found = false;
        for capture in self.latest.iter().flatten().filter(|c| c.view.mesh == mesh) {
            found = true;
            capture.write_report(output);
        }
        if !found {
            output.push_str("Desktop navigation timing: no completed capture for this mesh. Orbit or zoom, then wait for full detail.\n");
        }
    }
}

impl Capture {
    fn record(&mut self, started: Instant, presented: Instant, stages: Stages) {
        self.frame_count += 1;
        if stages.coarse {
            self.coarse_count += 1;
            self.first_coarse.get_or_insert(presented.duration_since(self.started));
        } else {
            self.full_after_move = Some(presented.duration_since(self.last_move));
        }
        let last_present = self.last_present.replace(presented);
        if self.frame_times.len() < MAX_SAMPLES {
            self.frame_times.push(presented.duration_since(started));
            if let Some(last) = last_present {
                self.frame_intervals.push(presented.duration_since(last));
            }
        }
        self.stages.mesh_sync += stages.mesh_sync;
        self.stages.upload_wait += stages.upload_wait;
        self.stages.acquire += stages.acquire;
        self.stages.submit_present += stages.submit_present;
        self.stages.pages = self.stages.pages.max(stages.pages);
    }

    fn write_report(&self, output: &mut String) {
        let mode = if self.view.preview_enabled { "on" } else { "off" };
        let _ = writeln!(
            output,
            "Desktop navigation timing (progressive preview {mode}, {:.0} × {:.0} px)",
            self.view.rect[2], self.view.rect[3],
        );
        let _ = writeln!(output, "  Presented frames: {} ({} coarse)", self.frame_count, self.coarse_count);
        if let Some(first) = self.first_coarse {
            let _ = writeln!(output, "  First coarse present after first camera change: {:.2} ms", ms(first));
        }
        if let Some(full) = self.full_after_move {
            let _ = writeln!(output, "  Full-detail present after final camera change: {:.2} ms", ms(full));
        }
        if let Some(p95) = p95(&self.frame_times) {
            let _ = writeln!(
                output,
                "  CPU redraw through present p95: {:.2} ms ({} frames)",
                ms(p95),
                self.frame_times.len()
            );
        }
        if let Some(p95) = p95(&self.frame_intervals) {
            let _ = writeln!(output, "  Present interval p95, including input/redraw gaps: {:.2} ms", ms(p95));
        }
        let _ = writeln!(
            output,
            "  Active mesh sync since final camera change: {:.2} ms (including {:.2} ms submitting page uploads and waiting for batches)",
            ms(self.stages.mesh_sync),
            ms(self.stages.upload_wait),
        );
        let _ = writeln!(
            output,
            "  Since final camera change, surface acquisition: {:.2} ms; frame submit and present: {:.2} ms",
            ms(self.stages.acquire),
            ms(self.stages.submit_present),
        );
        if let Some((peak, tracked)) = self.stages.pages {
            let _ = writeln!(output, "  Peak resident detail pages: {peak} of {tracked}");
        }
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn p95(samples: &[Duration]) -> Option<Duration> {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let rank = (95 * sorted.len()).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_revision(document: u64) -> Revision {
        let piece = oxy_doc::Piece::new("timed mesh", oxy_mesh::primitives::cube(1, 1.0));
        Revision::of(document, &piece)
    }

    fn view(preview_enabled: bool) -> View {
        View { mesh: test_revision(1), camera: Camera::default(), rect: [0.0, 0.0, 1280.0, 720.0], preview_enabled }
    }

    #[test]
    fn eager_timing_uses_the_last_camera_change_and_excludes_the_quiet_redraw() {
        let mut profile = Profiler::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut view = view(false);
        assert!(!profile.observe(Some(view), start));
        view.camera.distance *= 2.0;
        assert!(profile.observe(Some(view), at(10)));
        assert_eq!(profile.presented(at(10), at(30), true, Stages::default()), Some(Duration::from_millis(100)));
        view.camera.distance *= 2.0;
        assert!(profile.observe(Some(view), at(40)));
        profile.presented(at(40), at(75), true, Stages::default());
        assert!(!profile.observe(Some(view), at(160)));
        profile.presented(at(160), at(165), true, Stages::default());

        let mut report = String::new();
        profile.write_report(&mut report, view.mesh);
        assert!(report.contains("progressive preview off"));
        assert!(report.contains("Presented frames: 2 (0 coarse)"));
        assert!(report.contains("after final camera change: 35.00 ms"));
        assert!(report.contains("p95: 35.00 ms (2 frames)"));
    }

    #[test]
    fn progressive_timing_keeps_coarse_and_reload_frames_until_full_detail() {
        let mut profile = Profiler::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut view = view(true);
        profile.observe(Some(view), start);
        view.camera.distance *= 2.0;
        assert!(profile.observe(Some(view), at(10)));
        profile.presented(at(10), at(22), true, Stages { coarse: true, ..Default::default() });
        assert!(profile.observe(Some(view), at(130)));
        profile.presented(
            at(130),
            at(150),
            true,
            Stages {
                coarse: true,
                mesh_sync: Duration::from_millis(15),
                upload_wait: Duration::from_millis(4),
                ..Default::default()
            },
        );
        assert!(profile.observe(Some(view), at(151)));
        profile.presented(at(151), at(180), true, Stages { pages: Some((160, 166)), ..Default::default() });

        let mut report = String::new();
        profile.write_report(&mut report, view.mesh);
        assert!(report.contains("progressive preview on"));
        assert!(report.contains("Presented frames: 3 (2 coarse)"));
        assert!(report.contains("after first camera change: 12.00 ms"));
        assert!(report.contains("after final camera change: 170.00 ms"));
        assert!(report.contains("15.00 ms (including 4.00 ms"));
        assert!(report.contains("Peak resident detail pages: 160 of 166"));

        view.preview_enabled = false;
        assert!(!profile.observe(Some(view), at(200)));
        view.camera.distance *= 2.0;
        assert!(profile.observe(Some(view), at(210)));
        profile.presented(at(210), at(240), true, Stages::default());
        assert!(!profile.observe(Some(view), at(330)));
        profile.presented(at(330), at(335), true, Stages::default());
        report.clear();
        profile.write_report(&mut report, view.mesh);
        assert!(report.contains("progressive preview on"));
        assert!(report.contains("progressive preview off"));

        report.clear();
        profile.write_report(&mut report, test_revision(2));
        assert!(report.contains("no completed capture"));
    }

    #[test]
    fn editing_or_changing_mesh_discards_an_unfinished_capture() {
        let mut profile = Profiler::default();
        let start = Instant::now();
        let mut view = view(true);
        profile.observe(Some(view), start);
        view.camera.distance *= 2.0;
        assert!(profile.observe(Some(view), start));
        profile.presented(start, start, false, Stages { coarse: true, ..Default::default() });
        profile.observe(None, start);
        view.mesh = test_revision(2);
        assert!(!profile.observe(Some(view), start));
        assert!(profile.current.is_none());
        assert!(profile.latest.iter().all(Option::is_none));
    }
}
