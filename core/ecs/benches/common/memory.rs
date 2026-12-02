//! Working set of the current process on the Windows reference host.

/// Ask the host for this process's current working set, outside timed operations.
#[cfg(windows)]
pub(crate) fn memory_mib() -> Option<f64> {
    let query = format!("(Get-Process -Id {}).WorkingSet64", std::process::id());
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &query])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        std::str::from_utf8(&output.stdout)
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()? as f64
            / 1_048_576.0,
    )
}

/// Working-set comparisons require the Windows reference measurement.
#[cfg(not(windows))]
pub(crate) fn memory_mib() -> Option<f64> {
    None
}
