//! Pass a version and channel to run an update check.
//!
//!     cargo run -p oxy-update --features network --example check -- 4.2.1 beta
//!
//! Pass a release-list JSON file as the third argument to test offline.
use oxy_update::{CheckResult, InstallKind, ReleaseChannel, Version};

fn main() {
    let mut args = std::env::args().skip(1);
    let version = args.next().and_then(|s| Version::parse(&s)).unwrap_or_else(Version::current);
    let channel = match args.next().as_deref() {
        None => oxy_update::release::DEFAULT_CHANNEL,
        Some("stable") => ReleaseChannel::Stable,
        Some("beta") => ReleaseChannel::Beta,
        Some(_) => {
            eprintln!("Expected stable or beta as the second argument");
            return;
        }
    };
    let kind = InstallKind::detect();
    println!("as {version} ({kind:?}, {channel:?}):");
    let result = match args.next() {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|json| oxy_update::release::parse_releases(&json))
            .map(|r| oxy_update::release::pick_update(&r, &version, kind, channel)),
        None => oxy_update::net::check(&version, kind, channel),
    };
    match result {
        Ok(CheckResult::Available(u)) => println!(
            "update {} at {}\n  file: {:?}\n  downloadable: {}",
            u.release.version,
            u.release.page_url,
            u.file.as_ref().map(|f| &f.name),
            u.downloadable()
        ),
        Ok(CheckResult::NoNewerRelease) => println!("no newer release"),
        Ok(CheckResult::NoReleases) => println!("no published releases"),
        Err(e) => eprintln!("error: {e}"),
    }
}
