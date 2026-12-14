use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::Context;

use crate::error::{Result, bail, ensure};
use crate::git::{extract_snapshot, git, git_bytes, resolve_commit};
use crate::upper::touched_paths;
use crate::workspace::{Workspace, write_atomic};

impl Workspace {
    /// Move the workspace onto a newer commit of the repository, keeping the agent's uncommitted changes, when no file
    /// changed between the two commits is one the agent touched (bench 0008: every task lands, a third fewer wasted
    /// attempts). Takes effect at the next `run`; a running command keeps the base it was mounted on.
    ///
    /// # Errors
    /// If Git fails or the workspace metadata cannot be updated.
    pub fn refresh(&self, repo: &Path, rev: &str, snapshot: &Path) -> Result<Refresh> {
        self.check()?;
        // A mounted workspace keeps its old base until remounted while its index would move: refused instead.
        let _lock = self.lock_exclusive()?;
        if self.dir.join(REFRESHING).is_file() {
            return self.finish_refresh();
        }
        let repo = fs::canonicalize(repo)?;
        let gitdir = self.dir.join("git");
        let old = self.base()?;
        let new = resolve_commit(&repo, rev)?;
        if new == old {
            return Ok(Refresh::UpToDate);
        }
        if git(&gitdir, &["rev-parse", "HEAD"])? != old {
            return Ok(Refresh::HasCommits);
        }
        let mut touched = Vec::new();
        touched_paths(&self.dir.join("u"), Path::new(""), &mut touched)?;
        // Paths are NUL-separated raw bytes: never quoted, whatever their characters.
        let diff = git_bytes(&repo, &["diff", "-z", "--name-only", "--no-renames", &old, &new])?;
        let changed: Vec<&[u8]> = diff.split(|&b| b == 0).filter(|p| !p.is_empty()).collect();
        let overlap: Vec<String> = changed
            .iter()
            .filter(|c| touched.iter().any(|t| Path::new(OsStr::from_bytes(c)).starts_with(t)))
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect();
        if !overlap.is_empty() {
            return Ok(Refresh::Overlap { paths: overlap });
        }
        if snapshot.exists() {
            // Marks the snapshot as just used, so that `State::gc` keeps it.
            let _ = fs::File::open(snapshot).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        } else {
            extract_snapshot(&repo, &new, snapshot)?;
        }
        // The agent did not touch these paths, so their index entries are still those of `old`: point them at `new`
        // (or drop them), and leave every other entry, the agent's staged work included, as it is. The whole tree is
        // listed and filtered here, so no command line has to hold every changed path.
        let wanted: std::collections::HashSet<&[u8]> = changed.iter().copied().collect();
        let tree = git_bytes(&repo, &["ls-tree", "-r", "-z", "--full-tree", &new])?;
        let mut info = Vec::new();
        let mut kept = std::collections::HashSet::new();
        for entry in tree.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            let tab = entry.iter().position(|&b| b == b'\t').context("ls-tree output")?;
            let (meta, path) = (&entry[..tab], &entry[tab + 1..]);
            if !wanted.contains(path) {
                continue;
            }
            let meta = std::str::from_utf8(meta)?;
            let mut f = meta.split(' ');
            let (mode, sha) = (f.next().unwrap_or_default(), f.nth(1).unwrap_or_default());
            info.extend_from_slice(format!("{mode} {sha}\t").as_bytes());
            info.extend_from_slice(path);
            info.push(0);
            kept.insert(path);
        }
        for path in changed.iter().filter(|p| !kept.contains(*p)) {
            info.extend_from_slice(b"0 0000000000000000000000000000000000000000\t");
            info.extend_from_slice(path);
            info.push(0);
        }
        // The new index is built aside; the intent is recorded; then `finish_refresh` moves the branch first, the
        // only step that can be refused, and the rest after. A crash at any point leaves either nothing changed or
        // a refresh that the next `refresh` completes (mounting refuses the workspace until then).
        let new_index = gitdir.join("index.refresh");
        if gitdir.join("index").is_file() {
            fs::copy(gitdir.join("index"), &new_index)?;
        }
        let mut child = Command::new("git")
            .env("GIT_DIR", &gitdir)
            .env("GIT_INDEX_FILE", &new_index)
            .args(["update-index", "-z", "--index-info"])
            .stdin(Stdio::piped())
            .spawn()?;
        std::io::Write::write_all(&mut child.stdin.take().context("update-index stdin")?, &info)?;
        ensure!(child.wait()?.success(), "git update-index --index-info failed");
        let snapshot = fs::canonicalize(snapshot)?;
        write_atomic(&self.dir.join(REFRESHING), &format!("{old}\n{new}\n{}\n", snapshot.display()))?;
        self.finish_refresh()
    }

    /// Complete a refresh recorded in `refreshing`: move the branch (or the detached head) from the old base to the
    /// new one, then install the new index, base and snapshot. If the branch moved elsewhere meanwhile, nothing
    /// changes and the record is dropped.
    fn finish_refresh(&self) -> Result<Refresh> {
        let gitdir = self.dir.join("git");
        let record = fs::read_to_string(self.dir.join(REFRESHING))?;
        let mut lines = record.lines();
        let (Some(old), Some(new), Some(snapshot)) = (lines.next(), lines.next(), lines.next()) else {
            bail!("{}: unreadable refresh record", self.dir.display());
        };
        let repo = self.repo()?;
        if !Path::new(snapshot).is_dir() {
            extract_snapshot(&repo, new, Path::new(snapshot))?;
        }
        let moved = if let Some(b) = self.branch()? {
            let full = format!("refs/heads/{b}");
            git(&repo, &["update-ref", &full, new, old]).is_ok() || git(&repo, &["rev-parse", &full])? == new
        } else {
            write_atomic(&gitdir.join("HEAD"), &format!("{new}\n"))?;
            true
        };
        if !moved {
            let _ = fs::remove_file(gitdir.join("index.refresh"));
            fs::remove_file(self.dir.join(REFRESHING))?;
            bail!(
                "the branch of {} could not be moved (it moved or its ref is locked): nothing was changed",
                self.dir.display()
            );
        }
        if gitdir.join("index.refresh").is_file() {
            fs::rename(gitdir.join("index.refresh"), gitdir.join("index"))?;
        }
        write_atomic(&self.dir.join("lower"), &format!("{snapshot}\n"))?;
        write_atomic(&self.dir.join("sha"), &format!("{new}\n"))?;
        fs::remove_file(self.dir.join(REFRESHING))?;
        Ok(Refresh::Moved { from: old.to_owned(), to: new.to_owned() })
    }
}

/// The record of a refresh in progress, in the workspace directory.
pub(crate) const REFRESHING: &str = "refreshing";

/// The result of [`Workspace::refresh`].
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refresh {
    /// The workspace now sits on `to`.
    Moved { from: String, to: String },
    /// Already on that commit.
    UpToDate,
    /// The agent has commits on its base: it should integrate (rebase) instead.
    HasCommits,
    /// These files changed on the new commit and the agent touched them: the base stays.
    Overlap { paths: Vec<String> },
}
