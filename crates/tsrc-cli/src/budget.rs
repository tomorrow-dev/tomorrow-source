//! Resource limits through systemd user units: a scope for `ws run`, a slice shared by a held workspace and every
//! `exec` into it. Each re-runs this `tsrc` inside the unit, with `TSRC_SCOPED` set so it does not loop.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, ensure};
use tsrc_ws::Workspace;

use crate::exit_code;

/// Whether this process already runs inside the unit that carries its limits.
pub fn scoped() -> bool {
    std::env::var_os("TSRC_SCOPED").is_some()
}

/// Run this same `tsrc` invocation again in its own transient systemd user scope with the limits: no root, and the
/// limits cover every process the agent starts.
pub fn run_limited(cpu: Option<&str>, memory: Option<&str>) -> Result<ExitCode> {
    // Checked here: past this point, a failure of systemd-run would come back as the command's exit code.
    check_limits(cpu, memory)?;
    let mut cmd = Command::new("systemd-run");
    cmd.args(["--user", "--scope", "--quiet", "--collect"]).env("TSRC_SCOPED", "1");
    if let Some(c) = cpu {
        cmd.arg("-p").arg(format!("CPUQuota={c}"));
    }
    if let Some(m) = memory {
        cmd.arg("-p").arg(format!("MemoryMax={m}")).arg("-p").arg("MemorySwapMax=0");
    }
    let status = cmd
        .arg("--")
        .arg(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .status()
        .context("run systemd-run --user (systemd's user manager is needed for --cpu and --memory)")?;
    Ok(exit_code(status))
}

/// The systemd slice that carries a workspace's budget, with the limits set: every scope in it shares them. One per
/// workspace directory, named after the workspace and a stable hash of its directory.
pub fn slice(ws: &Workspace, name: Option<&str>, cpu: Option<&str>, memory: Option<&str>) -> Result<String> {
    check_limits(cpu, memory)?;
    let dir = std::fs::canonicalize(ws.dir())?;
    let label = name.map_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned(), str::to_owned);
    // `-` separates nested slices in unit names: anything but letters, digits and `.` becomes `_`.
    let label: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' }).collect();
    let slice = format!("tsrc_{label}_{:08x}.slice", fnv1a(dir.as_os_str().as_encoded_bytes()) & 0xffff_ffff);
    let mut set = Command::new("systemctl");
    set.args(["--user", "set-property", "--runtime", &slice]);
    if let Some(c) = cpu {
        set.arg(format!("CPUQuota={c}"));
    }
    if let Some(m) = memory {
        set.arg(format!("MemoryMax={m}")).arg("MemorySwapMax=0");
    }
    let status = set.status().context("run systemctl --user (systemd's user manager is needed for a budget)")?;
    ensure!(status.success(), "systemctl --user set-property {slice} failed");
    Ok(slice)
}

/// Check the limits and that systemd's user manager answers, so that tsrc, not the command, reports what is wrong.
fn check_limits(cpu: Option<&str>, memory: Option<&str>) -> Result<()> {
    if let Some(c) = cpu {
        let ok = c.strip_suffix('%').is_some_and(|n| !n.is_empty() && n.parse::<f64>().is_ok_and(|v| v > 0.0));
        ensure!(ok, "--cpu {c}: a percentage of one core, such as 50% or 200%");
    }
    if let Some(m) = memory {
        let ok = m == "infinity"
            || m.strip_suffix('%').map_or_else(|| tsrc_config::parse_size(m).is_ok(), |n| n.parse::<f64>().is_ok());
        ensure!(ok, "--memory {m}: a size such as 512M or 4G, a percentage, or infinity");
    }
    let manager = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .context("run systemctl --user (systemd's user manager is needed for --cpu and --memory)")?;
    ensure!(manager.success(), "systemd's user manager does not answer: --cpu and --memory need it");
    Ok(())
}

/// The budget slice of process `pid`, if it runs in one.
pub fn slice_of(pid: u32) -> Option<String> {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    path.split('/')
        .find(|c| c.starts_with("tsrc_") && Path::new(c).extension().is_some_and(|e| e == "slice"))
        .map(str::to_owned)
}

/// Run `tsrc <args>` in a new systemd user scope inside `slice`, and exit with its code.
pub fn in_slice(slice: &str, args: &[OsString]) -> Result<ExitCode> {
    let status = Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect", &format!("--slice={slice}"), "--"])
        .arg(std::env::current_exe()?)
        .args(args)
        .env("TSRC_SCOPED", "1")
        .env("TSRC_ADMITTED", "1")
        .status()
        .context("run systemd-run --user (systemd's user manager is needed for a budget)")?;
    Ok(exit_code(status))
}

/// FNV-1a, 64 bits: a hash that stays the same across Rust releases, unlike `DefaultHasher`, so a workspace keeps its
/// slice name.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_names_are_stable() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
