//! Opt-in update checks (design: `docs/rfcs/0002-updates.md`).
//!
//! Nothing here touches the network unless the user turned updates on
//! (Settings > Updates) or clicked "Check now". Checks and downloads run on
//! a worker thread and report back through a channel; `Updater::tick` is
//! called once per frame to collect results and to start the daily check.
//! Installing always waits for the user.

use crate::settings::{Choice, UpdateMode};
use oxy_update::release::Update;
use oxy_update::{CheckResult, InstallKind, ReleaseChannel, Version};
use std::path::PathBuf;
use std::sync::mpsc;

/// Where the updater is.
#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Idle,
    Checking,
    NoReleases,
    UpToDate,
    Available(Box<Update>),
    Downloading {
        update: Box<Update>,
        received: u64,
        total: u64,
    },
    /// Downloaded and verified, ready to install.
    Ready {
        update: Box<Update>,
        path: PathBuf,
    },
    Failed(String),
}

/// What the worker thread reports.
#[derive(Debug)]
pub enum Msg {
    Checked(Result<CheckResult, String>),
    Progress(u64, u64),
    Downloaded(Result<PathBuf, String>),
}

pub struct Updater {
    pub mode: UpdateMode,
    pub channel: ReleaseChannel,
    pub phase: Phase,
    /// Seconds since 1970 of the last check (automatic or manual).
    pub last_check: u64,
    /// The skipped version for each channel ("" for none).
    pub skip: String,
    pub beta_skip: String,
    pub kind: InstallKind,
    pub show_window: bool,
    rx: Option<mpsc::Receiver<Msg>>,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            mode: UpdateMode::Off,
            channel: oxy_update::release::DEFAULT_CHANNEL,
            phase: Phase::Idle,
            last_check: 0,
            skip: String::new(),
            beta_skip: String::new(),
            kind: InstallKind::detect(),
            show_window: false,
            rx: None,
        }
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Whether this build contains the network code.
pub const AVAILABLE: bool = cfg!(feature = "updater");

impl Updater {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Changing feeds invalidates any offer made by the previous feed.
    pub fn set_channel(&mut self, channel: ReleaseChannel) {
        if self.channel != channel && !self.busy() {
            self.channel = channel;
            self.phase = Phase::Idle;
            self.last_check = 0;
        }
    }

    fn skipped_version(&self) -> &str {
        match self.channel {
            ReleaseChannel::Stable => &self.skip,
            ReleaseChannel::Beta => &self.beta_skip,
        }
    }

    /// The update to point the user at, if any.
    pub fn offered(&self) -> Option<&Update> {
        let u = match &self.phase {
            Phase::Available(u) | Phase::Downloading { update: u, .. } | Phase::Ready { update: u, .. } => u,
            _ => return None,
        };
        Some(u)
    }

    /// Whether Flatpak (not the app) handles updates for this copy.
    pub fn managed_by_flatpak(&self) -> bool {
        self.kind == InstallKind::Flatpak
    }

    /// Collect worker results and start the daily check when enabled.
    /// An empty poll leaves the viewport asleep.
    pub fn tick(&mut self, now: u64) -> bool {
        let mut changed = false;
        if let Some(rx) = self.rx.take() {
            let mut keep = true;
            loop {
                match rx.try_recv() {
                    Ok(msg) => {
                        let done = !matches!(msg, Msg::Progress(..));
                        self.apply(msg);
                        changed = true;
                        if done {
                            keep = false;
                            break;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        keep = false;
                        changed = true;
                        self.phase = Phase::Failed("the update check stopped unexpectedly".into());
                        break;
                    }
                }
            }
            if keep {
                self.rx = Some(rx);
            }
        }
        if self.due(now) {
            self.check(now);
            changed = true;
        }
        // Download automatically when asked to (installing still waits).
        if self.mode == UpdateMode::Download
            && !self.busy()
            && let Phase::Available(u) = &self.phase
            && u.downloadable()
        {
            self.download();
            changed = true;
        }
        changed
    }

    /// Whether an automatic check should start now.
    pub fn due(&self, now: u64) -> bool {
        AVAILABLE
            && !self.managed_by_flatpak()
            && self.mode != UpdateMode::Off
            && !self.busy()
            && !matches!(self.phase, Phase::Available(_) | Phase::Downloading { .. } | Phase::Ready { .. })
            && now.saturating_sub(self.last_check) >= oxy_update::CHECK_INTERVAL_SECS
    }

    /// Apply a worker result (separate from the thread so it can be tested).
    pub fn apply(&mut self, msg: Msg) {
        self.phase = match (msg, std::mem::replace(&mut self.phase, Phase::Idle)) {
            (Msg::Checked(Ok(CheckResult::Available(u))), _)
                if u.release.version.to_string() != self.skipped_version() =>
            {
                Phase::Available(u)
            }
            (Msg::Checked(Ok(CheckResult::NoReleases)), _) => Phase::NoReleases,
            (Msg::Checked(Ok(_)), _) => Phase::UpToDate,
            (Msg::Checked(Err(e)), _) => Phase::Failed(e),
            (Msg::Progress(received, total), Phase::Downloading { update, .. }) => {
                Phase::Downloading { update, received, total }
            }
            (Msg::Progress(..), other) => other,
            (Msg::Downloaded(Ok(path)), Phase::Downloading { update, .. }) => Phase::Ready { update, path },
            (Msg::Downloaded(Err(e)), _) => Phase::Failed(e),
            (Msg::Downloaded(Ok(_)), other) => other,
        };
    }

    /// Check now (also when updates are off: the user asked).
    pub fn check(&mut self, now: u64) {
        if self.busy() || self.managed_by_flatpak() {
            return;
        }
        self.last_check = now;
        if !AVAILABLE {
            self.phase = Phase::Failed("this build of OxyBrush was made without the updater".into());
            return;
        }
        self.phase = Phase::Checking;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        let (kind, channel) = (self.kind, self.channel);
        spawn("oxy-update-check", move || {
            let _ = tx.send(Msg::Checked(check(&Version::current(), kind, channel)));
        });
    }

    /// Download the offered update into the Downloads folder.
    pub fn download(&mut self) {
        let Phase::Available(update) = &self.phase else { return };
        if self.busy() || !update.downloadable() {
            return;
        }
        let update = update.clone();
        let dir = download_dir(self.channel);
        self.phase = Phase::Downloading { update: update.clone(), received: 0, total: 0 };
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        spawn("oxy-update-download", move || {
            let progress_tx = tx.clone();
            let result = download(&update, &dir, &mut |r, t| {
                let _ = progress_tx.send(Msg::Progress(r, t));
            });
            let _ = tx.send(Msg::Downloaded(result));
        });
    }

    /// Skip the offered version (no more notices for it).
    pub fn skip_offered(&mut self) {
        if !self.busy()
            && let Some(update) = self.offered()
        {
            let version = update.release.version.to_string();
            match self.channel {
                ReleaseChannel::Stable => self.skip = version,
                ReleaseChannel::Beta => self.beta_skip = version,
            }
            self.phase = Phase::Idle;
        }
    }

    /// One line for the status bar / window.
    pub fn summary(&self) -> String {
        match &self.phase {
            Phase::Idle => match self.mode {
                UpdateMode::Off => "Update checks are off".into(),
                _ => "Update checks are on".into(),
            },
            Phase::Checking => format!("Checking for {} updates…", self.channel.label()),
            Phase::NoReleases => format!("No {} releases have been published yet.", self.channel.label()),
            Phase::UpToDate => format!("No newer {} update to offer.", self.channel.label()),
            Phase::Available(u) => format!("OxyBrush {} is available", u.release.version),
            Phase::Downloading { update, received, total } => {
                let pct = if *total > 0 { *received as f64 / *total as f64 * 100.0 } else { 0.0 };
                format!("Downloading OxyBrush {}… {pct:.0}%", update.release.version)
            }
            Phase::Ready { update, .. } => format!("OxyBrush {} is downloaded and verified", update.release.version),
            Phase::Failed(e) => format!("Update check failed: {e}"),
        }
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        log::warn!("could not start {name}: {e}");
    }
}

/// Where downloads go: the user's Downloads folder, so they can find the file.
pub fn download_dir(channel: ReleaseChannel) -> PathBuf {
    let dir = dirs::download_dir()
        .or_else(|| dirs::data_local_dir().map(|d| d.join(if cfg!(windows) { "OxyBrush" } else { "oxybrush" })))
        .unwrap_or_else(std::env::temp_dir);
    match channel {
        ReleaseChannel::Stable => dir,
        ReleaseChannel::Beta => dir.join("OxyBrush Beta"),
    }
}

#[cfg(feature = "updater")]
fn check(current: &Version, kind: InstallKind, channel: ReleaseChannel) -> Result<CheckResult, String> {
    oxy_update::net::check(current, kind, channel)
}

#[cfg(not(feature = "updater"))]
fn check(_: &Version, _: InstallKind, _: ReleaseChannel) -> Result<CheckResult, String> {
    Err("this build of OxyBrush was made without the updater".into())
}

#[cfg(feature = "updater")]
fn download(update: &Update, dir: &std::path::Path, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    oxy_update::net::download(update, dir, progress)
}

#[cfg(not(feature = "updater"))]
fn download(_: &Update, _: &std::path::Path, _: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    Err("this build of OxyBrush was made without the updater".into())
}

/// What installing a downloaded update does on this system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallStep {
    /// Start the Windows installer, then quit so it can replace the app.
    RunInstaller(PathBuf),
    /// Show the file in its folder, with instructions.
    ShowFile { folder: PathBuf, how: &'static str },
}

pub fn install_step(kind: InstallKind, path: PathBuf) -> InstallStep {
    let folder = path.parent().map(PathBuf::from).unwrap_or_default();
    match kind {
        InstallKind::WindowsInstaller => InstallStep::RunInstaller(path),
        InstallKind::WindowsPortable => InstallStep::ShowFile {
            folder,
            how: "Close OxyBrush, unzip the new version and replace your old OxyBrush folder with it.",
        },
        InstallKind::MacDmg => InstallStep::ShowFile {
            folder,
            how: "Close OxyBrush, open the .dmg and drag OxyBrush onto Applications (replace the old copy).",
        },
        _ => InstallStep::ShowFile {
            folder,
            how: "Close OxyBrush, unpack the archive and replace your old oxybrush files with the new ones.",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_update::release::{Asset, Release};

    fn update(version: &str, downloadable: bool) -> Update {
        let asset = |n: &str| Asset { name: n.into(), url: format!("https://x/{n}"), size: 10 };
        Update {
            release: Release {
                version: Version::parse(version).unwrap(),
                tag: format!("v{version}"),
                page_url: "https://x".into(),
                prerelease: true,
                assets: Vec::new(),
            },
            file: downloadable.then(|| asset("OxyBrush.tar.gz")),
            checksums: downloadable.then(|| asset("SHA256SUMS.txt")),
            signature: None,
        }
    }

    #[test]
    fn idle_update_poll_requests_a_frame_only_on_change() {
        let (tx, rx) = mpsc::channel();
        let mut updater = Updater { mode: UpdateMode::Off, phase: Phase::Checking, rx: Some(rx), ..Default::default() };
        assert!(!updater.tick(0));
        tx.send(Msg::Checked(Ok(CheckResult::NoReleases))).unwrap();
        assert!(updater.tick(0));
        assert_eq!(updater.phase, Phase::NoReleases);
        assert!(!updater.tick(0));
    }

    #[test]
    fn off_means_no_automatic_checks() {
        let mut u = Updater::default();
        let day = oxy_update::CHECK_INTERVAL_SECS;
        assert!(!u.due(10 * day), "off by default: never checks on its own");
        u.mode = UpdateMode::Notify;
        assert_eq!(u.due(10 * day), AVAILABLE);
        u.last_check = 10 * day;
        assert!(!u.due(10 * day + 60), "at most once a day");
        assert_eq!(u.due(11 * day), AVAILABLE);
    }

    #[test]
    fn results_move_through_the_phases() {
        let mut u = Updater::default();
        u.apply(Msg::Checked(Ok(CheckResult::NoNewerRelease)));
        assert_eq!(u.phase, Phase::UpToDate);
        u.apply(Msg::Checked(Ok(CheckResult::Available(Box::new(update("9.0.0", true))))));
        assert!(matches!(u.phase, Phase::Available(_)));
        assert_eq!(u.offered().unwrap().release.version.to_string(), "9.0.0");
        assert!(!u.due(u64::MAX), "no new check while an update is on offer");
        // Download progress and completion.
        let Phase::Available(up) = u.phase.clone() else { unreachable!() };
        u.phase = Phase::Downloading { update: up, received: 0, total: 0 };
        u.apply(Msg::Progress(5, 10));
        assert!(u.summary().contains("50%"), "{}", u.summary());
        u.apply(Msg::Downloaded(Ok(PathBuf::from("/tmp/OxyBrush.tar.gz"))));
        assert!(matches!(u.phase, Phase::Ready { .. }));
        // Skipping hides the notice for that version only.
        u.skip_offered();
        assert!(u.offered().is_none());
        u.apply(Msg::Checked(Ok(CheckResult::Available(Box::new(update("9.0.1", false))))));
        assert!(u.offered().is_some());
        u.apply(Msg::Downloaded(Err("checksum mismatch".into())));
        assert!(u.summary().contains("checksum mismatch"));
    }

    #[test]
    fn switching_channel_clears_ready_updates_and_keeps_checks_opt_in() {
        let mut u = Updater { channel: ReleaseChannel::Stable, kind: InstallKind::LinuxTarball, ..Updater::default() };
        u.last_check = 123;
        u.phase = Phase::Ready { update: Box::new(update("9.0.0", true)), path: PathBuf::from("/tmp/stable.tar.gz") };

        // A result that is still in flight belongs to the current channel.
        let (_tx, rx) = mpsc::channel();
        u.rx = Some(rx);
        u.set_channel(ReleaseChannel::Beta);
        assert_eq!(u.channel, ReleaseChannel::Stable);
        u.rx = None;

        u.set_channel(ReleaseChannel::Beta);
        assert_eq!(u.channel, ReleaseChannel::Beta);
        assert_eq!(u.phase, Phase::Idle);
        assert_eq!(u.last_check, 0);
        assert!(!u.busy());
        assert!(!u.due(u64::MAX));
        assert!(u.offered().is_none());
        u.apply(Msg::Checked(Ok(CheckResult::NoReleases)));
        assert_eq!(u.summary(), "No Beta releases have been published yet.");
        u.mode = UpdateMode::Notify;
        assert_eq!(u.due(u64::MAX), AVAILABLE);
    }

    #[test]
    fn skips_are_scoped_to_the_selected_channel() {
        let mut u = Updater { channel: ReleaseChannel::Beta, kind: InstallKind::LinuxTarball, ..Updater::default() };
        let offer = || Msg::Checked(Ok(CheckResult::Available(Box::new(update("9.0.0", true)))));
        u.apply(offer());
        u.skip_offered();
        assert_eq!(u.beta_skip, "9.0.0");
        u.apply(offer());
        assert!(u.offered().is_none());
        u.set_channel(ReleaseChannel::Stable);
        u.apply(offer());
        assert!(u.offered().is_some());
    }

    #[test]
    fn flatpak_does_not_check_either_channel() {
        let mut u = Updater { kind: InstallKind::Flatpak, mode: UpdateMode::Notify, ..Updater::default() };
        for channel in [ReleaseChannel::Stable, ReleaseChannel::Beta] {
            u.set_channel(channel);
            assert!(!u.due(u64::MAX));
            u.check(123);
            assert!(!u.busy());
            assert_eq!(u.last_check, 0);
        }
    }

    #[test]
    fn install_steps_per_platform() {
        let p = PathBuf::from("/d/OxyBrush-setup.exe");
        assert_eq!(install_step(InstallKind::WindowsInstaller, p.clone()), InstallStep::RunInstaller(p));
        for kind in [InstallKind::WindowsPortable, InstallKind::MacDmg, InstallKind::LinuxTarball] {
            match install_step(kind, PathBuf::from("/d/file")) {
                InstallStep::ShowFile { folder, how } => {
                    assert_eq!(folder, PathBuf::from("/d"));
                    assert!(how.starts_with("Close OxyBrush"));
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
