//! Best-effort local hardware probe. Nothing here is uploaded.

use crate::types::HardwareInfo;

pub fn detect_hardware() -> HardwareInfo {
    let arch = std::env::consts::ARCH.to_string();
    let os = std::env::consts::OS.to_string();
    HardwareInfo {
        apple_silicon: os == "macos" && arch == "aarch64",
        mem_bytes: read_mem_bytes(),
        arch,
        os,
    }
}

fn read_mem_bytes() -> Option<u64> {
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        if let Some(bytes) = parse_meminfo_bytes(&text) {
            return Some(bytes);
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(bytes) = sysctl_memsize() {
            return Some(bytes);
        }
    }
    None
}

pub fn parse_meminfo_bytes(text: &str) -> Option<u64> {
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("MemTotal:") else {
            continue;
        };
        let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
        return Some(kb.saturating_mul(1024));
    }
    None
}

/// `sysctl -n hw.memsize` prints a byte count. Used on macOS and in unit tests.
#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
pub fn parse_sysctl_memsize(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse().ok()
}

#[cfg(target_os = "macos")]
fn sysctl_memsize() -> Option<u64> {
    let output = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_sysctl_memsize(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_meminfo_and_sysctl() {
        let text = "MemTotal:       16384000 kB\nMemFree: 100 kB\n";
        assert_eq!(parse_meminfo_bytes(text), Some(16_384_000 * 1024));
        assert_eq!(parse_meminfo_bytes("nope"), None);
        assert_eq!(parse_sysctl_memsize("17179869184\n"), Some(17_179_869_184));
        assert_eq!(parse_sysctl_memsize("  "), None);
    }

    #[test]
    fn detect_reports_this_process_os() {
        let info = detect_hardware();
        assert_eq!(info.os, std::env::consts::OS);
        assert_eq!(info.arch, std::env::consts::ARCH);
        if cfg!(target_os = "linux") {
            assert!(!info.apple_silicon);
            assert!(info.mem_bytes.is_some());
        }
    }
}
