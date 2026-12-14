//! The per-repository state root (ADR 0005): named workspaces, shared snapshots and live holders.
//!
//! ```text
//! <git-common-dir>/tsrc/
//!   workspaces/<name>/     one workspace
//!   snapshots/<sha>/       read-only snapshots, shared by the workspaces on that commit
//!   holders/<name>         pid of the live holder of <name>, which keeps the file locked
//! ```

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;
use nix::fcntl::{Flock, FlockArg};

use crate::Workspace;
use crate::error::{Error, Result, bail};

/// The lock of a workspace's holder, released when dropped or when the process dies.
#[derive(Debug)]
pub struct HolderLock(#[allow(dead_code, reason = "held for its lock")] Flock<File>);

/// Where `State::create` puts a workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    /// Under the state root, by name.
    Name(String),
    /// At this path.
    Path(PathBuf),
}

/// The state root of one repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// The repository's common git dir.
    pub(crate) repo: PathBuf,
    /// `<repo>/tsrc`.
    pub(crate) root: PathBuf,
}

impl State {
    /// The repository's common git dir.
    #[must_use]
    pub fn repo(&self) -> &Path {
        &self.repo
    }

    /// The state root, `<repo>/tsrc`.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The state root of the repository whose git dir (or common git dir) is `repo`.
    ///
    /// # Errors
    /// If `repo` is not a Git directory.
    pub fn of(repo: &Path) -> Result<Self> {
        let common = rev_parse(Command::new("git").arg("--git-dir").arg(repo), repo)?;
        Ok(Self { root: common.join("tsrc"), repo: common })
    }

    /// The state root of the repository that contains `dir`, as Git finds it from there.
    ///
    /// # Errors
    /// If `dir` is not inside a Git repository.
    pub fn discover(dir: &Path) -> Result<Self> {
        let common = rev_parse(Command::new("git").current_dir(dir), dir)
            .with_context(|| format!("{} is not in a Git repository: pass --repo", dir.display()))?;
        Ok(Self { root: common.join("tsrc"), repo: common })
    }

    /// The state root a workspace belongs to, from its shared repository.
    ///
    /// # Errors
    /// If the workspace metadata cannot be read.
    pub fn of_workspace(ws: &Workspace) -> Result<Self> {
        let repo = crate::git::read_line(&ws.dir.join("git/commondir"))?;
        Self::of(Path::new(&repo))
    }

    /// The directory of workspace `name`.
    ///
    /// # Errors
    /// If `name` is not a valid workspace name.
    pub fn workspace_dir(&self, name: &str) -> Result<PathBuf> {
        check_name(name)?;
        Ok(self.root.join("workspaces").join(name))
    }

    /// Where `tsrc ws warm` keeps the repository's warm builds by default.
    #[must_use]
    pub fn warm_dir(&self) -> PathBuf {
        self.root.join("warm")
    }

    /// The snapshot of commit `sha`.
    #[must_use]
    pub fn snapshot_dir(&self, sha: &str) -> PathBuf {
        self.root.join("snapshots").join(sha)
    }

    /// The name of `ws` if it lives under this state root.
    #[must_use]
    pub fn name_of(&self, ws: &Workspace) -> Option<String> {
        let dir = fs::canonicalize(&ws.dir).ok()?;
        let parent = fs::canonicalize(self.root.join("workspaces")).ok()?;
        (dir.parent()? == parent).then(|| dir.file_name()?.to_str().map(str::to_owned)).flatten()
    }

    /// The names of the workspaces under this state root, sorted.
    ///
    /// # Errors
    /// If the state root cannot be read.
    pub fn names(&self) -> Result<Vec<String>> {
        let dir = self.root.join("workspaces");
        let mut names = Vec::new();
        match fs::read_dir(&dir) {
            Ok(entries) => {
                for e in entries {
                    let name = e?.file_name().to_string_lossy().into_owned();
                    // `create` builds a workspace aside, as `.<name>.tmp-<pid>`, before renaming it.
                    if check_name(&name).is_ok() {
                        names.push(name);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow::Error::from(e).context(format!("read {}", dir.display())).into()),
        }
        names.sort();
        Ok(names)
    }

    /// Whether a live process holds workspace `name`. The holder keeps an exclusive `flock` on its file, which the
    /// kernel releases when it dies.
    #[must_use]
    pub fn is_held(&self, name: &str) -> bool {
        File::open(self.holder_file(name)).is_ok_and(|file| Flock::lock(file, FlockArg::LockSharedNonblock).is_err())
    }

    /// The pid of the live holder of workspace `name`, if any. A holder writes its pid just after taking its lock:
    /// this waits a moment for it rather than report a live holder as gone.
    #[must_use]
    pub fn holder(&self, name: &str) -> Option<u32> {
        for _ in 0..100 {
            if !self.is_held(name) {
                return None;
            }
            let text = fs::read_to_string(self.holder_file(name)).unwrap_or_default();
            if let Ok(pid) = text.trim().parse() {
                return Some(pid);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    /// Record the calling process as the holder of workspace `name`, for as long as it keeps the returned lock.
    ///
    /// # Errors
    /// If another live process holds it, or the file cannot be written.
    pub fn record_holder(&self, name: &str) -> Result<HolderLock> {
        let path = self.holder_file(name);
        fs::create_dir_all(path.parent().context("holder file")?)?;
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path)?;
        let Ok(mut lock) = Flock::lock(file, FlockArg::LockExclusiveNonblock) else {
            return Err(Error::Held { name: name.to_owned() });
        };
        lock.set_len(0)?;
        writeln!(lock, "{}", std::process::id())?;
        Ok(HolderLock(lock))
    }

    /// Remove the holder file of workspace `name`, unless a live holder has it.
    ///
    /// # Errors
    /// If the workspace is held, or the file exists but cannot be removed.
    pub fn forget_holder(&self, name: &str) -> Result<()> {
        if self.is_held(name) {
            return Err(Error::Held { name: name.to_owned() });
        }
        match fs::remove_file(self.holder_file(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Who has `branch` checked out: a workspace of this state root or a Git worktree of the repository. Two checkouts
    /// of one branch would each move it under the other.
    ///
    /// # Errors
    /// If a workspace cannot be read or Git fails.
    pub fn branch_user(&self, branch: &str) -> Result<Option<String>> {
        for name in self.names()? {
            let ws = Workspace::open(self.workspace_dir(&name)?, crate::DEFAULT_WORK);
            if ws.branch()?.as_deref() == Some(branch) {
                return Ok(Some(format!("workspace {name}")));
            }
        }
        let list = crate::git::git(&self.repo, &["worktree", "list", "--porcelain"])?;
        let mut path = "";
        for line in list.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = p;
            } else if line.strip_prefix("branch refs/heads/") == Some(branch) {
                return Ok(Some(format!("worktree {path}")));
            }
        }
        Ok(None)
    }

    /// Give workspace `name` the smallest index no other workspace of this state root has, starting at 1 (0 is for
    /// warm builds), and record it in the workspace: `${ws_index}` in `[env]`.
    ///
    /// # Errors
    /// If the workspace does not exist or the index cannot be written.
    pub fn allocate_index(&self, name: &str) -> Result<u32> {
        let _lock = self.lock()?;
        self.allocate_index_locked(name)
    }

    fn allocate_index_locked(&self, name: &str) -> Result<u32> {
        let mut used = Vec::new();
        for other in self.names()? {
            if other != name
                && let Some(i) = Workspace::open(self.workspace_dir(&other)?, crate::DEFAULT_WORK).index()
            {
                used.push(i);
            }
        }
        let index = (1..=u32::MAX).find(|i| !used.contains(i)).context("no free index")?;
        fs::write(self.workspace_dir(name)?.join("index"), format!("{index}\n"))?;
        Ok(index)
    }

    /// Remember a workspace created by path over a snapshot of this state root, so that [`State::gc`] keeps its
    /// snapshot.
    ///
    /// # Errors
    /// If the list cannot be written.
    pub fn register_path(&self, dir: &Path) -> Result<()> {
        let _lock = self.lock()?;
        self.register_path_locked(dir)
    }

    fn register_path_locked(&self, dir: &Path) -> Result<()> {
        let mut list = OpenOptions::new().create(true).append(true).open(self.root.join("paths"))?;
        writeln!(list, "{}", fs::canonicalize(dir)?.display())?;
        Ok(())
    }

    /// Remove what no workspace uses any more: snapshots that are no workspace's base (and older than a few minutes,
    /// so that one a `create` just extracted is kept), leftovers of interrupted creations and extractions, and the
    /// files of dead holders. Returns what was removed.
    ///
    /// # Errors
    /// If the state root cannot be read or an entry cannot be removed.
    pub fn gc(&self) -> Result<Vec<PathBuf>> {
        let _lock = self.lock()?;
        let mut removed = Vec::new();
        let mut used = Vec::new();
        for name in self.names()? {
            if let Ok(lower) = Workspace::open(self.workspace_dir(&name)?, crate::DEFAULT_WORK).lower() {
                used.push(lower);
            }
        }
        // Workspaces made by path: keep those that still exist, and their snapshots.
        let paths = self.root.join("paths");
        let listed = fs::read_to_string(&paths).unwrap_or_default();
        let alive: Vec<&str> = listed.lines().filter(|l| Path::new(l).join("lower").is_file()).collect();
        for dir in &alive {
            if let Ok(lower) = Workspace::open(dir, crate::DEFAULT_WORK).lower() {
                used.push(lower);
            }
        }
        if alive.len() != listed.lines().count() {
            let mut text = String::new();
            for l in &alive {
                text.push_str(l);
                text.push('\n');
            }
            fs::write(&paths, text)?;
        }
        let recent = std::time::SystemTime::now() - SNAPSHOT_GRACE;
        for entry in read_dir(&self.root.join("snapshots"))? {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let leftover = name.split_once(".tmp-").is_some_and(|(_, pid)| dead(pid));
            let unused = !name.contains(".tmp-")
                && !used.iter().any(|u| fs::canonicalize(&path).is_ok_and(|p| &p == u))
                && entry.metadata()?.modified()? < recent;
            if leftover || unused {
                if entry.file_type()?.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) }
                    .with_context(|| format!("remove {}", path.display()))?;
                removed.push(path);
            }
        }
        for entry in read_dir(&self.root.join("workspaces"))? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && name.rsplit_once(".tmp-").is_some_and(|(_, pid)| dead(pid)) {
                fs::remove_dir_all(entry.path())?;
                removed.push(entry.path());
            }
        }
        for entry in read_dir(&self.root.join("holders"))? {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !self.is_held(&name) {
                fs::remove_file(entry.path())?;
                removed.push(entry.path());
            }
        }
        Ok(removed)
    }

    /// Create a workspace: named, under this state root, or at a path. On `rev` (default `HEAD`, or `branch` when that
    /// branch exists), over the snapshot of that commit (default: under this state root), checked out on `branch` if
    /// given. Under the state root's lock, so two creations cannot take the same branch or index. A named workspace
    /// gets its index (`${ws_index}`); one made by path over a snapshot of this root is recorded, so [`State::gc`]
    /// keeps its snapshot.
    ///
    /// # Errors
    /// If the branch is checked out elsewhere or exists at another commit, the target exists, or Git fails.
    pub fn create(
        &self,
        target: &Target,
        rev: Option<&str>,
        branch: Option<&str>,
        snapshot: Option<&Path>,
        work: &Path,
    ) -> Result<Workspace> {
        let _lock = self.lock()?;
        let dir = match target {
            Target::Name(name) => self.workspace_dir(name)?,
            Target::Path(path) => path.clone(),
        };
        let rev = match branch {
            Some(b) => {
                if let Some(user) = self.branch_user(b)? {
                    return Err(Error::BranchCheckedOut { branch: b.to_owned(), by: user });
                }
                match crate::resolve_commit(&self.repo, &format!("refs/heads/{b}")) {
                    Ok(tip) => {
                        if let Some(r) = rev {
                            let wanted = crate::resolve_commit(&self.repo, r)?;
                            if wanted != tip {
                                return Err(Error::BranchElsewhere { branch: b.to_owned(), at: tip, wanted });
                            }
                        }
                        tip
                    }
                    Err(_) => rev.unwrap_or("HEAD").to_owned(),
                }
            }
            None => rev.unwrap_or("HEAD").to_owned(),
        };
        let sha = crate::resolve_commit(&self.repo, &rev)?;
        let snapshot = snapshot.map_or_else(|| self.snapshot_dir(&sha), Path::to_path_buf);
        let ws = Workspace::create(&self.repo, &sha, &snapshot, &dir, work)?;
        let finish = || -> Result<()> {
            if let Some(b) = branch {
                ws.attach_branch(b)?;
            }
            match target {
                Target::Name(name) => drop(self.allocate_index_locked(name)?),
                Target::Path(_) => self.register_path_locked(&ws.dir)?,
            }
            Ok(())
        };
        if let Err(e) = finish() {
            let _ = fs::remove_dir_all(&ws.dir);
            return Err(e);
        }
        Ok(ws)
    }

    /// Take the state root's lock: creations, index allocation and `gc` run one at a time.
    fn lock(&self) -> Result<Flock<File>> {
        fs::create_dir_all(&self.root)?;
        let file = File::create(self.root.join("state.lock"))?;
        Ok(Flock::lock(file, FlockArg::LockExclusive).map_err(|(_, e)| e).context("lock the state root")?)
    }

    fn holder_file(&self, name: &str) -> PathBuf {
        self.root.join("holders").join(name)
    }
}

/// How old an unused snapshot must be before [`State::gc`] removes it: a `create` extracts its snapshot a moment
/// before the workspace that uses it appears.
const SNAPSHOT_GRACE: std::time::Duration = std::time::Duration::from_secs(600);

/// The entries of `dir`; none if it does not exist.
fn read_dir(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    match fs::read_dir(dir) {
        Ok(entries) => entries.collect::<std::io::Result<_>>().map_err(Into::into),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(anyhow::Error::from(e).context(format!("read {}", dir.display())).into()),
    }
}

/// Whether the process whose pid is `pid` (as text) is gone.
fn dead(pid: &str) -> bool {
    // `<pid>` or `<pid>-<random>`.
    let pid = pid.split('-').next().unwrap_or_default();
    pid.parse::<u32>().is_ok_and(|p| !Path::new(&format!("/proc/{p}")).exists())
}

/// A workspace name: `[a-z0-9][a-z0-9._-]*`, at most 64 bytes.
///
/// # Errors
/// If `name` is not one.
pub fn check_name(name: &str) -> Result<()> {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
    if first_ok && rest_ok && name.len() <= 64 { Ok(()) } else { Err(Error::InvalidName { name: name.to_owned() }) }
}

fn rev_parse(cmd: &mut Command, at: &Path) -> Result<PathBuf> {
    let out = cmd.args(["rev-parse", "--path-format=absolute", "--git-common-dir"]).output()?;
    if !out.status.success() {
        bail!("{}: {}", at.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    let dir = PathBuf::from(String::from_utf8(out.stdout)?.trim());
    Ok(fs::canonicalize(&dir).unwrap_or(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["a", "agent-1", "fix_login.2", "0"] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-a", ".a", "A", "a/b", "a b", &"a".repeat(65)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn holders() {
        let t = tempfile::tempdir().unwrap();
        let s = State { repo: t.path().into(), root: t.path().join("tsrc") };
        assert_eq!(s.holder("w"), None);
        let lock = s.record_holder("w").unwrap();
        // flock locks belong to open files: another open of the same file, as another process would do, conflicts.
        assert_eq!(s.holder("w"), Some(std::process::id()));
        assert!(s.record_holder("w").is_err(), "a live holder blocks a second one");
        assert!(s.forget_holder("w").is_err(), "a live holder is not forgotten");
        drop(lock);
        assert_eq!(s.holder("w"), None, "the lock goes with its holder");
        s.forget_holder("w").unwrap();
        s.forget_holder("w").unwrap();
    }

    #[test]
    fn indexes_are_the_smallest_free_ones() {
        let t = tempfile::tempdir().unwrap();
        let s = State { repo: t.path().into(), root: t.path().join("tsrc") };
        for n in ["a", "b", "c"] {
            fs::create_dir_all(s.workspace_dir(n).unwrap()).unwrap();
        }
        assert_eq!(s.allocate_index("a").unwrap(), 1);
        assert_eq!(s.allocate_index("b").unwrap(), 2);
        fs::remove_dir_all(s.workspace_dir("a").unwrap()).unwrap();
        assert_eq!(s.allocate_index("c").unwrap(), 1);
        assert_eq!(s.allocate_index("b").unwrap(), 2, "a workspace keeps its own index");
    }
}
