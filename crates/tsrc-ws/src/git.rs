use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Context;

use crate::error::{Result, bail, ensure};

/// The commit `rev` names in the repository whose git dir is `repo`.
///
/// # Errors
/// If `rev` does not name a commit.
pub fn resolve_commit(repo: &Path, rev: &str) -> Result<String> {
    git(repo, &["rev-parse", "--verify", &format!("{rev}^{{commit}}")])
}

/// The content of `object` (`rev:path`) in the repository whose git dir is `repo`, if it exists.
pub(crate) fn show(repo: &Path, object: &str) -> Option<String> {
    let out =
        Command::new("git").arg("--git-dir").arg(repo).args(["show", object]).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Write the tree of commit `sha` to `snapshot`, exactly as a checkout would: from a temporary index with
/// `checkout-index`, so `export-ignore` and `export-subst` (which `git archive` applies) change nothing.
pub(crate) fn extract_snapshot(repo: &Path, sha: &str, snapshot: &Path) -> Result<()> {
    fs::create_dir_all(snapshot.parent().context("snapshot path")?)?;
    let tmp = scratch_dir(snapshot)?;
    // Inside the directory being built, removed before it becomes the snapshot: a crash leaves nothing beside it.
    let index = tmp.join(".tsrc-index");
    let checkout = |args: &[&str]| {
        Command::new("git")
            .arg("--git-dir")
            .arg(repo)
            .arg("--work-tree")
            .arg(&tmp)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .status()
    };
    let ok = checkout(&["read-tree", sha])?.success() && checkout(&["checkout-index", "--all", "--force"])?.success();
    let _ = fs::remove_file(&index);
    ensure!(ok, "extract {sha} to {}", tmp.display());
    // Another workspace may have extracted the same snapshot meanwhile: keep the first one.
    if fs::rename(&tmp, snapshot).is_err() {
        fs::remove_dir_all(&tmp)?;
        ensure!(snapshot.is_dir(), "snapshot {} could not be created", snapshot.display());
    }
    Ok(())
}

/// A number no other call in this process gets, for names that threads of one process must not share.
pub(crate) fn unique() -> usize {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A new directory next to `path`, named `<path>.tmp-<pid>-<random>`: unique across processes and threads, and its
/// pid tells `State::gc` whether its maker is still alive.
pub(crate) fn scratch_dir(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("no parent directory")?;
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let dir = tempfile::Builder::new().prefix(&format!("{name}.tmp-{}-", std::process::id())).tempdir_in(parent)?;
    Ok(dir.keep())
}

pub(crate) fn git_bytes(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git").arg("--git-dir").arg(repo).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

pub(crate) fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").arg("--git-dir").arg(repo).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

pub(crate) fn read_line(path: &Path) -> Result<String> {
    Ok(fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?.trim().to_owned())
}
