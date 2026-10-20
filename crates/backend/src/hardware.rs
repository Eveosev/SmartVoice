//! Best-effort local hardware probe. Nothing here is uploaded.

use std::path::Path;

use crate::types::{HardwareInfo, HostInfo};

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

struct FixedHost {
    chip: String,
    mem_bytes: Option<u64>,
    accel: String,
    arch: String,
    os: String,
    apple_silicon: bool,
}

/// Chip, total memory, and accelerator do not change while the process lives.
fn fixed_host() -> &'static FixedHost {
    use std::sync::OnceLock;
    static HOST: OnceLock<FixedHost> = OnceLock::new();
    HOST.get_or_init(|| {
        let hw = detect_hardware();
        let accel = if hw.apple_silicon {
            "Metal".to_string()
        } else if Path::new("/dev/nvidia0").exists()
            || std::env::var("CUDA_VISIBLE_DEVICES")
                .ok()
                .is_some_and(|value| !value.trim().is_empty())
        {
            "CUDA".to_string()
        } else {
            "CPU".to_string()
        };
        FixedHost {
            chip: chip_name(),
            mem_bytes: hw.mem_bytes,
            accel,
            arch: hw.arch,
            os: hw.os,
            apple_silicon: hw.apple_silicon,
        }
    })
}

pub fn host_info(models_dir: &Path) -> HostInfo {
    let fixed = fixed_host();
    HostInfo {
        chip: fixed.chip.clone(),
        mem_bytes: fixed.mem_bytes,
        free_disk_bytes: free_disk_bytes(models_dir),
        accel: fixed.accel.clone(),
        models_dir: models_dir.display().to_string(),
        arch: fixed.arch.clone(),
        os: fixed.os.clone(),
        apple_silicon: fixed.apple_silicon,
    }
}

fn chip_name() -> String {
    if let Ok(text) = std::fs::read_to_string("/proc/cpuinfo") {
        if let Some(name) = parse_cpuinfo_model(&text) {
            return name;
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(name) = sysctl_brand() {
        return name;
    }
    std::env::consts::ARCH.to_string()
}

pub fn parse_cpuinfo_model(text: &str) -> Option<String> {
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("model name") else {
            continue;
        };
        let name = rest.split(':').nth(1)?.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

fn existing_ancestor(path: &Path) -> std::path::PathBuf {
    let mut target = path.to_path_buf();
    while !target.as_os_str().is_empty() && !target.exists() {
        if !target.pop() {
            break;
        }
    }
    if target.as_os_str().is_empty() {
        std::path::PathBuf::from(".")
    } else {
        target
    }
}

/// Available bytes via `statvfs`. This is one syscall, not a `df` process.
#[cfg(unix)]
fn free_disk_bytes(path: &Path) -> Option<u64> {
    let target = existing_ancestor(path);
    let text = target.to_string_lossy();
    let c_path = std::ffi::CString::new(text.as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let frsize = blocks_to_u64(stat.f_frsize)?;
    let avail = blocks_to_u64(stat.f_bavail)?;
    Some(avail.saturating_mul(frsize))
}

/// `statvfs` field widths differ by OS. Widen first so the conversion stays portable.
fn blocks_to_u64(value: impl Into<u128>) -> Option<u64> {
    u64::try_from(value.into()).ok()
}

#[cfg(not(unix))]
fn free_disk_bytes(_path: &Path) -> Option<u64> {
    None
}

/// `df -Pk` available column, converted from 1 KiB blocks to bytes.
#[cfg(test)]
pub fn parse_df_available_bytes(text: &str) -> Option<u64> {
    let line = text.lines().nth(1)?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    let blocks: u64 = cols.get(3)?.parse().ok()?;
    Some(blocks.saturating_mul(1024))
}

#[cfg(target_os = "macos")]
fn sysctl_brand() -> Option<String> {
    let output = std::process::Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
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
    fn parses_cpu_model_and_free_disk() {
        let text = "processor\t: 0\nmodel name\t: Apple Virtual\n";
        assert_eq!(parse_cpuinfo_model(text).as_deref(), Some("Apple Virtual"));
        assert_eq!(parse_cpuinfo_model("processor: 0\n"), None);
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/root 100 20 80 20% /\n";
        assert_eq!(parse_df_available_bytes(df), Some(80 * 1024));
        assert_eq!(parse_df_available_bytes("header only"), None);
    }

    #[test]
    fn host_info_matches_this_machine() {
        let info = host_info(std::path::Path::new("."));
        assert_eq!(info.os, std::env::consts::OS);
        assert!(!info.chip.is_empty());
        assert!(matches!(info.accel.as_str(), "CPU" | "CUDA" | "Metal"));
        if cfg!(target_os = "linux") {
            assert!(!info.apple_silicon);
        }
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
