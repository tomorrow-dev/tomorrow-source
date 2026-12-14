use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Child, Command};

use anyhow::Context;
use nix::mount::{MsFlags, mount};

use crate::error::{Result, bail};

/// Start the FUSE server on `target` and wait until it is mounted.
pub(crate) fn mount_fuse(binary: &Path, lower: &Path, upper: &Path, target: &Path) -> Result<Child> {
    let parent_dev = fs::metadata(target.parent().unwrap_or(Path::new("/")))?.dev();
    let mut child = Command::new(binary)
        .arg(lower)
        .arg(upper)
        .arg(target)
        .spawn()
        .with_context(|| format!("start {}", binary.display()))?;
    for _ in 0..500 {
        if fs::metadata(target).is_ok_and(|m| m.dev() != parent_dev) {
            return Ok(child);
        }
        if let Some(status) = child.try_wait()? {
            bail!("{} exited before mounting: {status}", binary.display());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill()?;
    child.wait()?;
    bail!("{} did not mount {} within 5 s", binary.display(), target.display())
}

/// A running FUSE server: stopped and reaped when dropped, so no error path leaves one behind.
pub(crate) struct FuseServer(pub(crate) Child);

impl FuseServer {
    /// Wait for the server to exit, once its mount is gone.
    pub(crate) fn wait(mut self) -> Result<()> {
        self.0.wait()?;
        Ok(())
    }
}

impl Drop for FuseServer {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(crate) fn overlay(lower: &Path, upper: &Path, workdir: &Path, target: &Path) -> Result<()> {
    // With `volatile`, the kernel leaves a marker in workdir that forbids mounting again: workdir is disposable.
    if workdir.exists() {
        fs::remove_dir_all(workdir)?;
    }
    fs::create_dir_all(workdir)?;
    let data = format!(
        "lowerdir={},upperdir={},workdir={},userxattr,volatile",
        lower.display(),
        upper.display(),
        workdir.display()
    );
    mount(Some("tsrc"), target, Some("overlay"), MsFlags::empty(), Some(data.as_str()))
        .with_context(|| format!("mount overlay on {} ({data})", target.display()))?;
    Ok(())
}
