//! On-demand system memory counters for the benchmark and desktop report.

pub struct ProcessMemory {
    pub resident: u64,
    pub peak: Option<u64>,
    pub private_commit: Option<u64>,
}

#[cfg(target_os = "linux")]
pub fn process_memory() -> Option<ProcessMemory> {
    Some(ProcessMemory {
        resident: process_memory_kib("VmRSS:")? * 1024,
        peak: process_memory_kib("VmHWM:").map(|kib| kib * 1024),
        private_commit: None,
    })
}

#[cfg(target_os = "windows")]
pub fn process_memory() -> Option<ProcessMemory> {
    let query = format!(
        "$p = Get-Process -Id {}; '{{0}} {{1}} {{2}}' -f $p.WorkingSet64,$p.PeakWorkingSet64,$p.PrivateMemorySize64",
        std::process::id()
    );
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("powershell.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-Command", &query])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let mut values = text.split_whitespace().map(str::parse);
    Some(ProcessMemory {
        resident: values.next()?.ok()?,
        peak: values.next().and_then(std::result::Result::ok),
        private_commit: values.next().and_then(std::result::Result::ok),
    })
}

#[cfg(target_os = "macos")]
pub fn process_memory() -> Option<ProcessMemory> {
    let output =
        std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let kib: u64 = std::str::from_utf8(&output.stdout).ok()?.trim().parse().ok()?;
    Some(ProcessMemory { resident: kib * 1024, peak: None, private_commit: None })
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn process_memory() -> Option<ProcessMemory> {
    None
}

pub fn process_memory_kib(field: &str) -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix(field)?.split_whitespace().next()?.parse().ok())
}
