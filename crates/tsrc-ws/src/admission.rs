//! Admission of heavy commands: a machine-wide slot, then enough free memory, before a build or a test suite starts.
//!
//! Slots are files locked with `flock` in a directory shared by every workspace of the user: the kernel releases a
//! slot when its holder dies, so a crashed command never keeps one.

use std::fs::{self, File};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use nix::fcntl::{Flock, FlockArg};
use tsrc_config::Admission;

use crate::error::Result;

/// A slot, held until dropped.
#[derive(Debug)]
pub struct Slot(#[allow(dead_code, reason = "held for its lock")] Flock<File>);

/// How long to wait between two looks at the slots and the memory.
const POLL: Duration = Duration::from_secs(1);

/// What [`admit`] is waiting for, told once each to its `on_wait`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Wait {
    /// All `slots` slots are taken.
    Slot { slots: usize },
    /// The slot is taken; `bytes` of memory must be available first.
    Memory { bytes: u64 },
}

/// Wait for a free slot, then for `MemAvailable` to reach the threshold, and return the slot. `on_wait` is told once
/// for each thing it waits for.
///
/// # Errors
/// If the slot directory cannot be used or the configuration is invalid.
pub fn admit(admission: &Admission, mut on_wait: impl FnMut(Wait)) -> Result<Slot> {
    let slots = admission.slots.unwrap_or_else(default_slots).max(1);
    // Never more than half the machine's memory: a threshold above what can ever be free would wait forever.
    let min = admission.min_available_bytes()?.min(meminfo("MemTotal:")? / 2);
    let dir = slot_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    crate::error::ensure!(crate::process::owned(&dir), "{} belongs to another user", dir.display());
    let mut said = false;
    let slot = loop {
        if let Some(slot) = try_slot(&dir, slots)? {
            break slot;
        }
        if !said {
            on_wait(Wait::Slot { slots });
            said = true;
        }
        std::thread::sleep(POLL);
    };
    let mut said = false;
    while mem_available()? < min {
        if !said {
            on_wait(Wait::Memory { bytes: min });
            said = true;
        }
        std::thread::sleep(POLL);
    }
    Ok(slot)
}

fn try_slot(dir: &std::path::Path, slots: usize) -> Result<Option<Slot>> {
    for i in 0..slots {
        let file = File::create(dir.join(format!("slot-{i}")))?;
        if let Ok(slot) = Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            return Ok(Some(Slot(slot)));
        }
    }
    Ok(None)
}

/// A quarter of the cores, at least one.
fn default_slots() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 4).max(1))
}

/// Shared by every workspace of the user, and only by them: `$XDG_RUNTIME_DIR/tsrc/slots`, else under the user's
/// cache ([`crate::cache_root`]). Never a fixed name in `/tmp`, which another user could create first.
fn slot_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| crate::cache_root().join("slots"), |d| PathBuf::from(d).join("tsrc/slots"))
}

/// `MemAvailable` from `/proc/meminfo`, in bytes.
fn mem_available() -> Result<u64> {
    meminfo("MemAvailable:")
}

/// A field of `/proc/meminfo`, in bytes.
fn meminfo(field: &str) -> Result<u64> {
    let info = fs::read_to_string("/proc/meminfo")?;
    let kb = info
        .lines()
        .find_map(|l| l.strip_prefix(field))
        .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        .with_context(|| format!("no {field} in /proc/meminfo"))?;
    Ok(kb * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_exclusive() {
        let t = tempfile::tempdir().unwrap();
        let a = try_slot(t.path(), 2).unwrap().unwrap();
        let b = try_slot(t.path(), 2).unwrap().unwrap();
        assert!(try_slot(t.path(), 2).unwrap().is_none(), "two slots, two holders");
        drop(a);
        assert!(try_slot(t.path(), 2).unwrap().is_some(), "a dropped slot is free again");
        drop(b);
    }

    #[test]
    fn reads_available_memory() {
        assert!(mem_available().unwrap() > 0);
    }
}
