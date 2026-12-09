//! Agent workspaces.
//!
//! A workspace is an overlayfs mounted in a user namespace over a read-only snapshot of one commit. Every agent sees
//! its workspace at the same path ([`DEFAULT_WORK`]), so build caches keyed on paths are shared, and runs as the real
//! user. The workspace has a real `.git` that shares objects and refs with the repository, like a Git worktree.
//!
//! Build outputs can be layered too: `target=/warm/target` mounts an overlay on `<work>/target` whose lower layer is a
//! warm build shared by every agent, so each agent only writes what its change rebuilds.
//!
//! On-disk layout, compatible with the `bench/ws.sh` prototype:
//!
//! ```text
//! <ws>/u            upper layer: the agent's changes; u/.git points to <ws>/git
//! <ws>/w            overlay workdir, emptied before every mount
//! <ws>/git          the workspace's git dir: HEAD, index, commondir -> shared repository
//! <ws>/layers/<d>/  upper and workdir of each build layer
//! <ws>/sha, lower   the base commit and the snapshot path
//! ```

use std::ffi::OsStr;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use nix::mount::{MsFlags, mount};
use nix::sched::{CloneFlags, unshare};
use nix::unistd::{Gid, Uid, getgid, getuid};

/// Where every workspace is mounted, inside its own mount namespace.
pub const DEFAULT_WORK: &str = "/tmp/tsrc-work";

const ROOT: (Uid, Gid) = (Uid::from_raw(0), Gid::from_raw(0));

/// A build layer: `dir` (relative to the workspace root) is an overlay over the warm, read-only `base`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub dir: PathBuf,
    pub base: PathBuf,
}

impl Layer {
    /// Parse `dir=/path/to/base`.
    ///
    /// # Errors
    /// If the text has no `=`, or the directory is empty or not relative.
    pub fn parse(text: &str) -> Result<Self> {
        let (dir, base) = text.split_once('=').with_context(|| format!("layer `{text}`: expected dir=base"))?;
        ensure!(!dir.is_empty() && Path::new(dir).is_relative(), "layer `{text}`: dir must be relative");
        Ok(Self { dir: dir.into(), base: base.into() })
    }

    /// Parse a whitespace-separated list, as in `TSRC_LAYERS`.
    ///
    /// # Errors
    /// If one of the layers does not parse.
    pub fn parse_list(text: &str) -> Result<Vec<Self>> {
        text.split_whitespace().map(Self::parse).collect()
    }
}

/// A workspace directory.
#[derive(Clone, Debug)]
pub struct Workspace {
    pub dir: PathBuf,
    pub work: PathBuf,
}

impl Workspace {
    /// Open an existing workspace, mounted at `work`.
    #[must_use]
    pub fn open(dir: impl Into<PathBuf>, work: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), work: work.into() }
    }

    /// Create a workspace on `rev` of the repository whose git dir is `repo`. The snapshot of `rev` is extracted to
    /// `snapshot` if it does not exist yet; snapshots are read-only and shared by every workspace on the same commit.
    ///
    /// # Errors
    /// If Git fails, or a file cannot be written.
    pub fn create(repo: &Path, rev: &str, snapshot: &Path, dir: &Path, work: &Path) -> Result<Self> {
        let repo = fs::canonicalize(repo).with_context(|| format!("repository {}", repo.display()))?;
        let sha = git(&repo, &["rev-parse", "--verify", &format!("{rev}^{{commit}}")])?;
        if !snapshot.exists() {
            extract_snapshot(&repo, &sha, snapshot)?;
        }
        let snapshot = fs::canonicalize(snapshot)?;
        ensure!(!dir.exists(), "{} already exists", dir.display());
        for d in ["u", "w", "git"] {
            fs::create_dir_all(dir.join(d))?;
        }
        let dir = fs::canonicalize(dir)?;
        let gitdir = dir.join("git");
        fs::write(gitdir.join("HEAD"), format!("{sha}\n"))?;
        fs::write(gitdir.join("commondir"), format!("{}\n", repo.display()))?;
        fs::write(gitdir.join("gitdir"), format!("{}\n", work.join(".git").display()))?;
        fs::write(dir.join("u/.git"), format!("gitdir: {}\n", gitdir.display()))?;
        fs::write(dir.join("sha"), format!("{sha}\n"))?;
        fs::write(dir.join("lower"), format!("{}\n", snapshot.display()))?;
        let status = Command::new("git").env("GIT_DIR", &gitdir).args(["read-tree", &sha]).status()?;
        ensure!(status.success(), "git read-tree {sha} failed");
        Ok(Self { dir, work: work.to_path_buf() })
    }

    /// The commit the workspace was created on.
    ///
    /// # Errors
    /// If the workspace metadata cannot be read.
    pub fn base(&self) -> Result<String> {
        read_line(&self.dir.join("sha"))
    }

    /// The snapshot the workspace sits on.
    ///
    /// # Errors
    /// If the workspace metadata cannot be read.
    pub fn lower(&self) -> Result<PathBuf> {
        read_line(&self.dir.join("lower")).map(PathBuf::from)
    }

    /// Mount the workspace and its layers in new namespaces, then replace the current process with `cmd`, run as the
    /// real user in the workspace root. Only returns on error.
    ///
    /// The calling process must be single-threaded: the kernel refuses to move a threaded process to a new user
    /// namespace.
    ///
    /// # Errors
    /// If a namespace or a mount cannot be set up, or `cmd` cannot be executed.
    pub fn exec<S: AsRef<OsStr>>(&self, layers: &[Layer], cmd: &[S]) -> Result<std::convert::Infallible> {
        let (program, args) = cmd.split_first().context("no command to run")?;
        self.enter(layers)?;
        let err = Command::new(program).args(args).exec();
        Err(err).with_context(|| format!("exec {}", program.as_ref().display()))
    }

    fn enter(&self, layers: &[Layer]) -> Result<()> {
        let (uid, gid) = (getuid(), getgid());
        let lower = self.lower()?;
        // Root in a new user namespace, with a private mount namespace.
        unshare(CloneFlags::CLONE_NEWUSER | CloneFlags::CLONE_NEWNS).context("unshare user and mount namespaces")?;
        map_ids((uid, gid), ROOT)?;
        mount(None::<&str>, "/", None::<&str>, MsFlags::MS_REC | MsFlags::MS_PRIVATE, None::<&str>)
            .context("make mounts private")?;
        fs::create_dir_all(&self.work)?;
        overlay(&lower, &self.dir.join("u"), &self.dir.join("w"), &self.work)?;
        for l in layers {
            let target = self.work.join(&l.dir);
            let state = self.dir.join("layers").join(&l.dir);
            fs::create_dir_all(&target)?;
            fs::create_dir_all(state.join("u"))?;
            overlay(&l.base, &state.join("u"), &state.join("w"), &target)?;
        }
        std::env::set_current_dir(&self.work)?;
        // Back to the real user, in a nested user namespace: files are created with the user's own ids.
        unshare(CloneFlags::CLONE_NEWUSER).context("unshare nested user namespace")?;
        map_ids(ROOT, (uid, gid))
    }

    /// Delete the workspace. The overlay workdir holds a mode-000 directory owned by the namespace's root, so the
    /// deletion runs in a user namespace where the real user is root.
    ///
    /// # Errors
    /// If the directory cannot be deleted.
    pub fn destroy(self) -> Result<()> {
        let (uid, gid) = (getuid(), getgid());
        unshare(CloneFlags::CLONE_NEWUSER).context("unshare user namespace")?;
        map_ids((uid, gid), ROOT)?;
        fs::remove_dir_all(&self.dir).with_context(|| format!("remove {}", self.dir.display()))
    }
}

/// Map `outside` (ids in the parent namespace) to `inside`, after an `unshare(CLONE_NEWUSER)`.
fn map_ids(outside: (Uid, Gid), inside: (Uid, Gid)) -> Result<()> {
    fs::write("/proc/self/setgroups", "deny").context("write setgroups")?;
    fs::write("/proc/self/uid_map", format!("{} {} 1", inside.0, outside.0)).context("write uid_map")?;
    fs::write("/proc/self/gid_map", format!("{} {} 1", inside.1, outside.1)).context("write gid_map")?;
    Ok(())
}

fn overlay(lower: &Path, upper: &Path, workdir: &Path, target: &Path) -> Result<()> {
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
        .with_context(|| format!("mount overlay on {} ({data})", target.display()))
}

fn extract_snapshot(repo: &Path, sha: &str, snapshot: &Path) -> Result<()> {
    let tmp = snapshot.with_extension(format!("tmp-{}", std::process::id()));
    fs::create_dir_all(&tmp)?;
    let mut archive =
        Command::new("git").arg("--git-dir").arg(repo).args(["archive", sha]).stdout(Stdio::piped()).spawn()?;
    let stdout = archive.stdout.take().context("git archive stdout")?;
    let tar = Command::new("tar").arg("-x").arg("-C").arg(&tmp).stdin(stdout).status()?;
    ensure!(archive.wait()?.success() && tar.success(), "extract {sha} to {}", tmp.display());
    // Another workspace may have extracted the same snapshot meanwhile: keep the first one.
    if fs::rename(&tmp, snapshot).is_err() {
        fs::remove_dir_all(&tmp)?;
        ensure!(snapshot.is_dir(), "snapshot {} could not be created", snapshot.display());
    }
    Ok(())
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").arg("--git-dir").arg(repo).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn read_line(path: &Path) -> Result<String> {
    Ok(fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_layers() {
        let l = Layer::parse_list(" target=/warm/t  node_modules=/warm/nm ").unwrap();
        assert_eq!(
            l,
            vec![
                Layer { dir: "target".into(), base: "/warm/t".into() },
                Layer { dir: "node_modules".into(), base: "/warm/nm".into() },
            ]
        );
        assert!(Layer::parse("target").is_err());
        assert!(Layer::parse("/abs=/x").is_err());
        assert!(Layer::parse("=/x").is_err());
    }
}
