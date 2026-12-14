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
//! <ws>/layer-bases  the build layers of the last mount, one `dir=base` per line
//! <ws>/index        a small integer, unique among the named workspaces of the repository (`${ws_index}`)
//! <ws>/name         the `${ws}` of a workspace that has no name of its own (`warm` for warm builds)
//! ```
//!
//! Named workspaces live under the repository's state root ([`State`], ADR 0005).

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use nix::fcntl::{FcntlArg, FdFlag, Flock, FlockArg, fcntl};
use nix::mount::{MntFlags, MsFlags, mount, umount2};
use nix::sched::{CloneFlags, setns, unshare};
use nix::unistd::{Gid, Uid, getgid, getuid};

pub mod admission;
mod state;
pub use state::{State, Target, check_name, is_name};

/// Where every workspace is mounted, inside its own mount namespace.
pub const DEFAULT_WORK: &str = "/tmp/tsrc-work";

/// Where package managers keep their global stores for workspaces, shared by all of the user's workspaces:
/// `TSRC_CACHE`, else `$XDG_CACHE_HOME/tsrc`, else `~/.cache/tsrc`. Per user: a store other users can write to would
/// let them choose the packages this user installs.
#[must_use]
pub fn cache_root() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    env("TSRC_CACHE")
        .or_else(|| env("XDG_CACHE_HOME").map(|d| d.join("tsrc")))
        .or_else(|| env("HOME").map(|h| h.join(".cache/tsrc")))
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/tsrc-cache-{}", getuid())))
}

/// Package managers whose global store must stay at one fixed path for every workspace and warm build, or an
/// install over a warm layer refetches everything (pnpm rejects a `node_modules` made with another store). Variable
/// -> directory under the cache. Set only when the user has not set it. Extend here.
const STORE_ENV: &[(&str, &str)] = &[
    ("pnpm_config_store_dir", "pnpm"),
    ("npm_config_store_dir", "pnpm"),
    ("BUN_INSTALL_CACHE_DIR", "bun"),
    ("UV_CACHE_DIR", "uv"),
];

/// `cmd` with the shared package stores of [`STORE_ENV`] in its environment, and without a rustc wrapper.
///
/// A wrapper such as sccache hands each compilation to a server started outside the workspace: that server does not
/// see the mount at the work path, and every rustc it runs fails with "No such file or directory". An empty
/// `RUSTC_WRAPPER` overrides `build.rustc-wrapper` from any Cargo config. `TSRC_KEEP_RUSTC_WRAPPER=1` keeps it, for a
/// wrapper that runs in-process.
fn with_stores(mut cmd: Command) -> Command {
    let root = cache_root();
    for (var, dir) in STORE_ENV {
        if std::env::var_os(var).is_none() {
            cmd.env(var, root.join(dir));
        }
    }
    if std::env::var_os("TSRC_KEEP_RUSTC_WRAPPER").is_none() {
        cmd.env("RUSTC_WRAPPER", "").env("CARGO_BUILD_RUSTC_WRAPPER", "");
    }
    // tsrc's own re-execution markers: a `tsrc` the agent runs must apply its limits and admission again.
    cmd.env_remove("TSRC_SCOPED").env_remove("TSRC_ADMITTED");
    cmd
}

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
        ensure!(
            !dir.is_empty() && Path::new(dir).components().all(|c| matches!(c, std::path::Component::Normal(_))),
            "layer `{text}`: dir must be a relative path inside the workspace, without `.` or `..`"
        );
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
        let sha = resolve(&repo, rev)?;
        ensure!(!dir.exists(), "{} already exists", dir.display());
        if snapshot.exists() {
            // Marks the snapshot as just used, so that `State::gc` keeps it while this workspace is being made.
            let _ = File::open(snapshot).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        } else {
            extract_snapshot(&repo, &sha, snapshot)?;
        }
        let snapshot = fs::canonicalize(snapshot)?;
        let name = dir.file_name().context("workspace directory has no name")?;
        let parent = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let dir = fs::canonicalize(parent)?.join(name);
        // Built aside, then renamed: an interrupted creation never leaves a half workspace at `dir`. Files inside
        // already name the final path. The name carries the pid, for `State::gc`, and a random part, for threads.
        let tmp = scratch_dir(&dir.with_file_name(format!(".{}", name.to_string_lossy())))?;
        for d in ["u", "w", "git"] {
            fs::create_dir_all(tmp.join(d))?;
        }
        let gitdir = dir.join("git");
        fs::write(tmp.join("git/HEAD"), format!("{sha}\n"))?;
        fs::write(tmp.join("git/commondir"), format!("{}\n", repo.display()))?;
        fs::write(tmp.join("git/gitdir"), format!("{}\n", work.join(".git").display()))?;
        fs::write(tmp.join("u/.git"), format!("gitdir: {}\n", gitdir.display()))?;
        fs::write(tmp.join("sha"), format!("{sha}\n"))?;
        fs::write(tmp.join("lower"), format!("{}\n", snapshot.display()))?;
        let status = Command::new("git").env("GIT_DIR", tmp.join("git")).args(["read-tree", &sha]).status()?;
        ensure!(status.success(), "git read-tree {sha} failed");
        fs::rename(&tmp, &dir).with_context(|| format!("move the new workspace to {}", dir.display()))?;
        Ok(Self { dir, work: work.to_path_buf() })
    }

    /// Check that the directory is a workspace (`tsrc ws create` made it), before anything acts on it: a mistyped path
    /// must never be deleted or rewritten.
    ///
    /// # Errors
    /// If one of the files every workspace has is missing.
    pub fn check(&self) -> Result<()> {
        for f in ["sha", "lower", "git/commondir", "git/HEAD", "u/.git"] {
            ensure!(self.dir.join(f).is_file(), "{} is not a tsrc workspace (no {f})", self.dir.display());
        }
        Ok(())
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

    /// The filesystem the workspace is mounted with.
    #[must_use]
    pub fn backend(&self) -> Backend {
        match fs::read_to_string(self.dir.join("backend")) {
            Ok(b) if b.trim() == "fuse" => Backend::Fuse,
            _ => Backend::Overlay,
        }
    }

    /// Whether a [`Workspace::switch_to_fuse`] was interrupted: the upper layer is half converted, and neither backend
    /// shows it right until the switch is run again.
    fn switching(&self) -> bool {
        fs::read_to_string(self.dir.join("backend")).is_ok_and(|b| b.trim() == "switching")
    }

    /// Take the workspace's lock, shared: what mounts the workspace (`run`, `hold`) keeps it while the mount lives, so
    /// nothing changes the workspace underneath.
    ///
    /// # Errors
    /// If the workspace is being changed (`destroy`, `switch`, `refresh`).
    fn lock_shared(&self) -> Result<Flock<File>> {
        let file = File::create(self.dir.join("lock"))?;
        Flock::lock(file, FlockArg::LockSharedNonblock).map_err(|_| {
            anyhow::anyhow!("workspace {} is being changed (destroy, switch or refresh)", self.dir.display())
        })
    }

    /// Take the workspace's lock, exclusive: for what changes the workspace underneath its mounts.
    ///
    /// # Errors
    /// If a `run`, `hold` or `exec` uses the workspace.
    fn lock_exclusive(&self) -> Result<Flock<File>> {
        let file = File::create(self.dir.join("lock"))?;
        Flock::lock(file, FlockArg::LockExclusiveNonblock).map_err(|_| {
            anyhow::anyhow!("workspace {} is in use (a run, hold or exec): stop it first", self.dir.display())
        })
    }

    /// Whether something has the workspace mounted.
    #[must_use]
    pub fn in_use(&self) -> bool {
        File::open(self.dir.join("lock")).is_ok_and(|f| Flock::lock(f, FlockArg::LockExclusiveNonblock).is_err())
    }

    /// Mount the workspace and its layers in new namespaces and run `cmd` as the real user in the workspace root.
    ///
    /// With overlayfs the current process is replaced by `cmd` and this only returns on error. With FUSE, `cmd` runs
    /// as a child, the filesystem is unmounted after it, and its exit code is returned.
    ///
    /// The calling process must be single-threaded: the kernel refuses to move a threaded process to a new user
    /// namespace.
    ///
    /// # Errors
    /// If a namespace or a mount cannot be set up, or `cmd` cannot be executed.
    pub fn run<S: AsRef<OsStr>>(&self, layers: &[Layer], cmd: &[S], fuse_binary: &Path) -> Result<i32> {
        self.run_env(layers, cmd, fuse_binary, &[])
    }

    /// [`Workspace::run`], with `env` added to the command's environment (the `[env]` of `tsrc.toml`).
    ///
    /// # Errors
    /// As [`Workspace::run`].
    pub fn run_env<S: AsRef<OsStr>>(
        &self,
        layers: &[Layer],
        cmd: &[S],
        fuse_binary: &Path,
        env: &[(String, String)],
    ) -> Result<i32> {
        let (program, args) = cmd.split_first().context("no command to run")?;
        let (uid, gid) = (getuid(), getgid());
        let (fuse, lock) = self.mount(layers, fuse_binary)?;
        let Some(fuse) = fuse else {
            // Back to the real user, in a nested user namespace: files are created with the user's own ids.
            unshare(CloneFlags::CLONE_NEWUSER).context("unshare nested user namespace")?;
            map_ids(ROOT, (uid, gid))?;
            // The command replaces this process: it inherits the workspace's lock, which lives as long as it does.
            fcntl(&*lock, FcntlArg::F_SETFD(FdFlag::empty())).context("keep the workspace lock across exec")?;
            let err = with_stores(Command::new(program)).envs(env.iter().cloned()).args(args).exec();
            return Err(err).with_context(|| format!("exec {}", program.as_ref().display()));
        };
        // The FUSE server must outlive the command: run it as a child, in a nested namespace as the real user.
        let status = with_stores(Command::new("unshare"))
            .envs(env.iter().cloned())
            .args(["-U", &format!("--map-user={uid}"), &format!("--map-group={gid}"), "--"])
            .arg(program)
            .args(args)
            .status()
            .with_context(|| format!("run {}", program.as_ref().display()))?;
        std::env::set_current_dir("/")?;
        for l in layers.iter().rev() {
            umount2(&self.work.join(&l.dir), MntFlags::MNT_DETACH)?;
        }
        umount2(&self.work, MntFlags::MNT_DETACH)?;
        fuse.wait()?;
        drop(lock);
        Ok(exit_code(status))
    }

    /// Move the workspace from overlayfs to FUSE, keeping its changes. Unprivileged overlayfs cannot rename a
    /// directory that comes from the base (`EXDEV`); the FUSE backend can. Converts the upper layer: a whiteout
    /// (character device 0/0) becomes a `.wh.<name>` marker, and an opaque directory gets a marker for each base
    /// entry it hides.
    ///
    /// # Errors
    /// If the upper layer cannot be converted.
    pub fn switch_to_fuse(&self) -> Result<()> {
        self.check()?;
        if self.backend() == Backend::Fuse {
            return Ok(());
        }
        let _lock = self.lock_exclusive()?;
        let (uid, gid) = (getuid(), getgid());
        let lower = self.lower()?;
        // Marked first: a crash halfway leaves a workspace that refuses to mount until the switch runs again. The
        // conversion is idempotent.
        fs::write(self.dir.join("backend"), "switching\n")?;
        // Whiteouts and opaque markers belong to the namespace's root: convert them as that root.
        unshare(CloneFlags::CLONE_NEWUSER).context("unshare user namespace")?;
        map_ids((uid, gid), ROOT)?;
        convert_upper(&self.dir.join("u"), &lower, Path::new(""))?;
        fs::write(self.dir.join("backend"), "fuse\n")?;
        Ok(())
    }

    /// Enter new user and mount namespaces as root and mount the workspace and its layers, at `self.work`.
    fn mount(&self, layers: &[Layer], fuse_binary: &Path) -> Result<(Option<FuseServer>, Flock<File>)> {
        self.check()?;
        ensure!(!self.switching(), "an interrupted `tsrc ws switch`: run it again before using the workspace");
        let lock = self.lock_shared()?;
        let (uid, gid) = (getuid(), getgid());
        let lower = self.lower()?;
        for l in layers {
            // The modification time of a warm build records its last use, for `gc`.
            let _ = File::open(&l.base).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        let mut record = String::new();
        for l in layers {
            writeln!(record, "{}={}", l.dir.display(), l.base.display())?;
        }
        fs::write(self.dir.join("layer-bases"), record).context("record the build layers")?;
        // Root in a new user namespace, with a private mount namespace.
        unshare(CloneFlags::CLONE_NEWUSER | CloneFlags::CLONE_NEWNS).context("unshare user and mount namespaces")?;
        map_ids((uid, gid), ROOT)?;
        mount(None::<&str>, "/", None::<&str>, MsFlags::MS_REC | MsFlags::MS_PRIVATE, None::<&str>)
            .context("make mounts private")?;
        fs::create_dir_all(&self.work)?;
        let fuse = match self.backend() {
            Backend::Overlay => {
                overlay(&lower, &self.dir.join("u"), &self.dir.join("w"), &self.work)?;
                None
            }
            // Stopped if anything below fails: a server must never outlive the mount it serves.
            Backend::Fuse => Some(FuseServer(mount_fuse(fuse_binary, &lower, &self.dir.join("u"), &self.work)?)),
        };
        for l in layers {
            let target = self.work.join(&l.dir);
            let state = self.dir.join("layers").join(&l.dir);
            fs::create_dir_all(&target)?;
            fs::create_dir_all(state.join("u"))?;
            overlay(&l.base, &state.join("u"), &state.join("w"), &target)?;
        }
        std::env::set_current_dir(&self.work)?;
        Ok((fuse, lock))
    }

    /// Mount the workspace and keep it mounted until this process is killed, for processes outside it: the host sees
    /// the workspace at `/proc/<pid>/root` + the work path, and [`exec`] runs commands inside. `ready` is called with
    /// the holder's pid once the workspace is mounted. Never returns on success.
    ///
    /// # Errors
    /// If the workspace cannot be mounted.
    pub fn hold(
        &self,
        layers: &[Layer],
        fuse_binary: &Path,
        ready: impl FnOnce(u32),
    ) -> Result<std::convert::Infallible> {
        let _mounted = self.mount(layers, fuse_binary)?;
        std::env::set_current_dir("/")?;
        ready(std::process::id());
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }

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
        let repo = fs::canonicalize(repo)?;
        let gitdir = self.dir.join("git");
        let old = self.base()?;
        let new = resolve(&repo, rev)?;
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
        if !snapshot.exists() {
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
        let mut child = Command::new("git")
            .env("GIT_DIR", &gitdir)
            .args(["update-index", "-z", "--index-info"])
            .stdin(Stdio::piped())
            .spawn()?;
        std::io::Write::write_all(&mut child.stdin.take().context("update-index stdin")?, &info)?;
        ensure!(child.wait()?.success(), "git update-index --index-info failed");
        // A workspace on a branch keeps it: the branch moves from the old base to the new one, as long as nobody else
        // moved it meanwhile. A detached workspace moves its head.
        match self.branch()? {
            Some(b) => {
                git(&repo, &["update-ref", &format!("refs/heads/{b}"), &new, &old])
                    .with_context(|| format!("move branch {b} from {old} to {new}"))?;
            }
            None => fs::write(gitdir.join("HEAD"), format!("{new}\n"))?,
        }
        fs::write(self.dir.join("lower"), format!("{}\n", fs::canonicalize(snapshot)?.display()))?;
        fs::write(self.dir.join("sha"), format!("{new}\n"))?;
        Ok(Refresh::Moved { from: old, to: new })
    }

    /// Delete the workspace. The overlay workdir holds a mode-000 directory owned by the namespace's root, so the
    /// deletion runs in a user namespace where the real user is root.
    ///
    /// # Errors
    /// If the directory is not a workspace or cannot be deleted.
    pub fn destroy(self) -> Result<()> {
        self.check()?;
        let _lock = self.lock_exclusive()?;
        let (uid, gid) = (getuid(), getgid());
        unshare(CloneFlags::CLONE_NEWUSER).context("unshare user namespace")?;
        map_ids((uid, gid), ROOT)?;
        fs::remove_dir_all(&self.dir).with_context(|| format!("remove {}", self.dir.display()))
    }

    /// The repository the workspace shares objects and refs with.
    ///
    /// # Errors
    /// If the workspace metadata cannot be read.
    pub fn repo(&self) -> Result<PathBuf> {
        read_line(&self.dir.join("git/commondir")).map(PathBuf::from)
    }

    /// The branch checked out in the workspace, or `None` on a detached head.
    ///
    /// # Errors
    /// If the workspace metadata cannot be read.
    pub fn branch(&self) -> Result<Option<String>> {
        let head = read_line(&self.dir.join("git/HEAD"))?;
        Ok(head.strip_prefix("ref: refs/heads/").map(str::to_owned))
    }

    /// Check out `branch` in the workspace instead of a detached head: the branch is created on the base commit if it
    /// does not exist, and must already point at the base commit if it does. Commits made in the workspace then move
    /// the branch, as in a Git worktree.
    ///
    /// # Errors
    /// If the name is not a valid branch name, the branch points elsewhere, or Git fails.
    pub fn attach_branch(&self, branch: &str) -> Result<()> {
        let repo = self.repo()?;
        let base = self.base()?;
        git(&repo, &["check-ref-format", "--branch", branch])?;
        let full = format!("refs/heads/{branch}");
        match git(&repo, &["rev-parse", "--verify", "--quiet", &full]) {
            Ok(at) => ensure!(at == base, "branch {branch} is at {at}, not at the workspace's base {base}"),
            // An empty old value: create the branch only if nobody did meanwhile.
            Err(_) => drop(git(&repo, &["update-ref", &full, &base, ""])?),
        }
        fs::write(self.dir.join("git/HEAD"), format!("ref: {full}\n"))?;
        Ok(())
    }

    /// The build layers the workspace was last mounted with.
    ///
    /// # Errors
    /// If the record exists but does not parse.
    pub fn last_layers(&self) -> Result<Vec<Layer>> {
        match fs::read_to_string(self.dir.join("layer-bases")) {
            Ok(text) => text.lines().filter(|l| !l.is_empty()).map(Layer::parse).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// The workspace's index (`${ws_index}`), if it has one: named workspaces get one at creation.
    #[must_use]
    pub fn index(&self) -> Option<u32> {
        read_line(&self.dir.join("index")).ok()?.parse().ok()
    }

    /// The `[env]` variables of the workspace: `${ws}` is its name (`name`, else the one recorded at creation, else its
    /// directory's), `${ws_index}` its index.
    ///
    /// # Errors
    /// If `tsrc.toml` does not parse or a template cannot be expanded.
    pub fn env(&self, name: Option<&str>) -> Result<Vec<(String, String)>> {
        let config = self.config()?;
        if config.env.is_empty() {
            return Ok(Vec::new());
        }
        let recorded = read_line(&self.dir.join("name")).ok();
        let base = self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = name.map(str::to_owned).or(recorded).unwrap_or(base);
        config.env_for(&name, self.index())
    }

    /// The configuration of the workspace's current commit ([`tsrc_config::resolve`]: `TSRC_CONFIG`, its
    /// `tsrc.toml`, the user's file for the repository); defaults if there is none.
    ///
    /// # Errors
    /// If the chosen file does not parse.
    pub fn config(&self) -> Result<tsrc_config::Config> {
        let in_repo = show(&self.dir.join("git"), "HEAD:tsrc.toml");
        Ok(tsrc_config::resolve(in_repo.as_deref(), &self.repo()?)?.unwrap_or_default())
    }

    /// What a host needs to know about the workspace, without mounting it.
    ///
    /// # Errors
    /// If the workspace metadata cannot be read or Git fails.
    pub fn summary(&self, name: Option<String>, holder: Option<u32>) -> Result<Summary> {
        let gitdir = self.dir.join("git");
        let base = self.base()?;
        let head = git(&gitdir, &["rev-parse", "HEAD"])?;
        let ahead = git(&gitdir, &["rev-list", "--count", &format!("{base}..{head}")])?.parse()?;
        let mut changed = Vec::new();
        touched_paths(&self.dir.join("u"), Path::new(""), &mut changed)?;
        changed.sort();
        let repo = self.repo()?;
        let layers = self.last_layers()?;
        let fresh = layer_freshness(&repo, &base, &layers)?;
        let layers = layers.into_iter().zip(fresh).map(|(layer, fresh)| LayerState { layer, fresh }).collect();
        Ok(Summary {
            name,
            dir: self.dir.clone(),
            branch: self.branch()?,
            base,
            head,
            ahead,
            changed,
            holder,
            backend: self.backend(),
            layers,
        })
    }
}

/// A workspace as `tsrc ws list` and `status` show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Its name, if it lives under a state root.
    pub name: Option<String>,
    pub dir: PathBuf,
    /// The branch checked out, `None` on a detached head.
    pub branch: Option<String>,
    /// The commit it was created on (or refreshed to).
    pub base: String,
    pub head: String,
    /// Commits on `head` that are not on `base`.
    pub ahead: u32,
    /// Paths the agent wrote or deleted, not committed or not: the content of its layer.
    pub changed: Vec<PathBuf>,
    /// The pid of its live holder.
    pub holder: Option<u32>,
    pub backend: Backend,
    /// The build layers of its last mount.
    pub layers: Vec<LayerState>,
}

/// A build layer of a workspace, and whether its warm build matches the workspace's base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerState {
    pub layer: Layer,
    /// `Some(false)` when the base's key files (lockfiles) differ from those the warm build was made for: the agent
    /// rebuilds what changed on its first build. `None` when the repository does not declare that layer.
    pub fresh: Option<bool>,
}

impl Summary {
    /// One JSON object, on one line.
    #[must_use]
    pub fn to_json(&self) -> String {
        let opt = |v: Option<&str>| v.map_or_else(|| "null".to_owned(), json);
        let changed: Vec<String> = self.changed.iter().map(|p| json(&p.to_string_lossy())).collect();
        let layers: Vec<String> = self
            .layers
            .iter()
            .map(|l| {
                let fresh = l.fresh.map_or("null", |f| if f { "true" } else { "false" });
                format!(
                    r#"{{"dir":{},"base":{},"fresh":{fresh}}}"#,
                    json(&l.layer.dir.to_string_lossy()),
                    json(&l.layer.base.to_string_lossy())
                )
            })
            .collect();
        format!(
            r#"{{"name":{},"dir":{},"branch":{},"base":{},"head":{},"ahead":{},"changed":[{}],"holder":{},"backend":{},"layers":[{}]}}"#,
            opt(self.name.as_deref()),
            json(&self.dir.to_string_lossy()),
            opt(self.branch.as_deref()),
            json(&self.base),
            json(&self.head),
            self.ahead,
            changed.join(","),
            self.holder.map_or_else(|| "null".to_owned(), |p| p.to_string()),
            json(match self.backend {
                Backend::Overlay => "overlay",
                Backend::Fuse => "fuse",
            }),
            layers.join(","),
        )
    }
}

fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The commit `rev` names in the repository whose git dir is `repo`.
///
/// # Errors
/// If `rev` does not name a commit.
pub fn resolve(repo: &Path, rev: &str) -> Result<String> {
    git(repo, &["rev-parse", "--verify", &format!("{rev}^{{commit}}")])
}

/// The build layers of `rev`: those of its configuration ([`tsrc_config::resolve`]), or, without one, those guessed
/// from its lockfiles.
///
/// # Errors
/// If the chosen configuration does not parse.
pub fn build_layers(repo: &Path, rev: &str) -> Result<tsrc_config::Build> {
    if let Some(config) = tsrc_config::resolve(show(repo, &format!("{rev}:tsrc.toml")).as_deref(), repo)? {
        return Ok(config.build);
    }
    Ok(tsrc_config::Build::detect(|f| {
        Command::new("git")
            .arg("--git-dir")
            .arg(repo)
            .args(["cat-file", "-e", &format!("{rev}:{f}")])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }))
}

/// The content of `object` (`rev:path`) in the repository whose git dir is `repo`, if it exists.
fn show(repo: &Path, object: &str) -> Option<String> {
    let out =
        Command::new("git").arg("--git-dir").arg(repo).args(["show", object]).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// For each of `layers`, whether its warm build is the one [`warm`] would make for commit `sha`: same layer
/// declaration, same key files. `None` for a layer the repository does not declare at `sha`.
///
/// # Errors
/// If Git fails or `tsrc.toml` does not parse.
pub fn layer_freshness(repo: &Path, sha: &str, layers: &[Layer]) -> Result<Vec<Option<bool>>> {
    if layers.is_empty() {
        return Ok(Vec::new());
    }
    let declared = build_layers(repo, sha)?;
    layers
        .iter()
        .map(|l| {
            let Some(d) = declared.layer.iter().find(|d| Path::new(&d.dir) == l.dir) else {
                return Ok(None);
            };
            // Warm builds are named after their key, wherever the cache is.
            Ok(Some(warm_dir(repo, sha, d, Path::new(""))?.file_name() == l.base.file_name()))
        })
        .collect()
}

/// Where [`warm`] keeps the warm build of `layer` for commit `sha` in `cache`: keyed by the layer's declaration and
/// the content of its key files at `sha`.
fn warm_dir(repo: &Path, sha: &str, layer: &tsrc_config::BuildLayer, cache: &Path) -> Result<PathBuf> {
    let mut id = format!("{}\0{}\0", layer.dir, layer.warm);
    for k in &layer.key {
        let blob = git(repo, &["rev-parse", &format!("{sha}:{k}")]).unwrap_or_else(|_| "-".into());
        writeln!(id, "{k}\0{blob}")?;
    }
    let key = hash(&id)?;
    Ok(cache.join(format!("{}-{}", layer.dir.replace('/', "_"), &key[..16])))
}

/// First argument of a re-execution of the host binary as the namespace helper ([`run_helper`]).
const HELPER: &str = "__tsrc-ws-helper";

impl Workspace {
    /// A command that runs `cmd` in the workspace, safe to spawn from a multi-threaded process: it re-executes the
    /// current binary (`/proc/self/exe`) as a helper, which enters the namespaces in a fresh single-threaded process
    /// and then behaves as [`Workspace::run`]. Nothing runs between fork and exec. The host binary must call
    /// [`run_helper`] at the top of `main`, before any thread starts. The helper exits with the command's code, or
    /// 127 after printing the error if the workspace cannot be set up.
    #[must_use]
    pub fn command<S: AsRef<OsStr>>(&self, layers: &[Layer], cmd: &[S], fuse_binary: &Path) -> Command {
        let mut c = helper_command("run", self);
        c.arg(fuse_binary).arg(layers.len().to_string());
        for l in layers {
            c.arg(&l.dir).arg(&l.base);
        }
        c.args(cmd);
        c
    }

    /// A command that deletes the workspace ([`Workspace::destroy`]) from a helper process, like
    /// [`Workspace::command`].
    #[must_use]
    pub fn destroy_command(&self) -> Command {
        helper_command("destroy", self)
    }
}

fn helper_command(action: &str, ws: &Workspace) -> Command {
    let mut c = Command::new("/proc/self/exe");
    c.arg(HELPER).arg(action).arg(&ws.dir).arg(&ws.work);
    c
}

/// What a helper process was asked to do.
#[derive(Debug, PartialEq, Eq)]
enum HelperCall {
    Run { ws: PathBuf, work: PathBuf, fuse: PathBuf, layers: Vec<Layer>, cmd: Vec<OsString> },
    Destroy { ws: PathBuf, work: PathBuf },
}

impl HelperCall {
    /// Parse the arguments after [`HELPER`]; `None` if the process is not a helper.
    fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Result<Self>> {
        if args.next().as_deref() != Some(OsStr::new(HELPER)) {
            return None;
        }
        Some((|| {
            let mut next = |what: &str| args.next().with_context(|| format!("helper: missing {what}"));
            let action = next("action")?;
            let (ws, work) = (PathBuf::from(next("workspace")?), PathBuf::from(next("work")?));
            if action == "destroy" {
                return Ok(Self::Destroy { ws, work });
            }
            ensure!(action == "run", "helper: unknown action {}", action.display());
            let fuse = PathBuf::from(next("fuse binary")?);
            let n: usize = next("layer count")?.to_str().context("helper: layer count")?.parse()?;
            let mut layers = Vec::with_capacity(n);
            for _ in 0..n {
                layers.push(Layer { dir: next("layer dir")?.into(), base: next("layer base")?.into() });
            }
            Ok(Self::Run { ws, work, fuse, layers, cmd: args.collect() })
        })())
    }

    fn execute(self) -> Result<i32> {
        match self {
            Self::Run { ws, work, fuse, layers, cmd } => Workspace::open(ws, work).run(&layers, &cmd, &fuse),
            Self::Destroy { ws, work } => Workspace::open(ws, work).destroy().map(|()| 0),
        }
    }
}

/// Serve a [`Workspace::command`] or [`Workspace::destroy_command`]: call first in `main`, before any thread starts.
/// Returns `None` if this process is not a helper, else the exit code to leave with.
#[must_use]
pub fn run_helper() -> Option<i32> {
    let call = HelperCall::parse(std::env::args_os().skip(1))?;
    Some(match call.and_then(HelperCall::execute) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tsrc-ws: {e:#}");
            127
        }
    })
}

/// Run `cmd` as the real user inside the workspace that process `holder` holds ([`Workspace::hold`]), in `work`.
/// Replaces the current process; only returns on error. The calling process must be single-threaded.
///
/// # Errors
/// If the holder's namespaces cannot be entered or `cmd` cannot be executed.
pub fn exec<S: AsRef<OsStr>>(holder: u32, work: &Path, cmd: &[S]) -> Result<std::convert::Infallible> {
    exec_env(holder, work, cmd, &[])
}

/// [`exec`], with `env` added to the command's environment (the `[env]` of `tsrc.toml`).
///
/// # Errors
/// As [`exec`].
pub fn exec_env<S: AsRef<OsStr>>(
    holder: u32,
    work: &Path,
    cmd: &[S],
    env: &[(String, String)],
) -> Result<std::convert::Infallible> {
    let (program, args) = cmd.split_first().context("no command to run")?;
    let (uid, gid) = (getuid(), getgid());
    let ns = |kind: &str| File::open(format!("/proc/{holder}/ns/{kind}")).with_context(|| format!("holder {holder}"));
    let (user, mnt) = (ns("user")?, ns("mnt")?);
    setns(user, CloneFlags::CLONE_NEWUSER).context("enter the holder's user namespace")?;
    setns(mnt, CloneFlags::CLONE_NEWNS).context("enter the holder's mount namespace")?;
    std::env::set_current_dir(work)?;
    unshare(CloneFlags::CLONE_NEWUSER).context("unshare nested user namespace")?;
    map_ids(ROOT, (uid, gid))?;
    let err = with_stores(Command::new(program)).envs(env.iter().cloned()).args(args).exec();
    Err(err).with_context(|| format!("exec {}", program.as_ref().display()))
}

/// The workspace that process `holder` holds at `work`, found from the host through its `.git` file.
///
/// # Errors
/// If the process does not hold a workspace there.
pub fn holder_workspace(holder: u32, work: &Path) -> Result<Workspace> {
    let dotgit = Path::new(&format!("/proc/{holder}/root")).join(work.strip_prefix("/").unwrap_or(work)).join(".git");
    let line = read_line(&dotgit).with_context(|| format!("process {holder} holds no workspace"))?;
    let gitdir = line.strip_prefix("gitdir: ").context("workspace .git file")?;
    let dir = Path::new(gitdir).parent().context("workspace git dir")?;
    Ok(Workspace::open(dir, work))
}

/// Make sure a warm build of `layer` exists for `rev`, and return its directory, to be mounted under workspaces with
/// [`Layer`]. Warm builds live in `cache`, keyed by the layer and the content of its key files at `rev`: while they do
/// not change, every base shares one warm build and each agent rebuilds only what differs, in its own layer.
///
/// The build runs in a throwaway workspace, through `tsrc` (`tsrc ws run`), so it sees the same path as the agents
/// and its outputs are valid for them.
///
/// # Errors
/// If Git fails, or the warm command fails or does not produce the layer's directory.
pub fn warm(
    repo: &Path,
    rev: &str,
    snapshot: &Path,
    layer: &tsrc_config::BuildLayer,
    cache: &Path,
    tsrc: &Path,
) -> Result<PathBuf> {
    let repo = fs::canonicalize(repo)?;
    let sha = resolve(&repo, rev)?;
    fs::create_dir_all(cache)?;
    let cache = fs::canonicalize(cache)?;
    let out = warm_dir(&repo, &sha, layer, &cache)?;
    let key = out.file_name().and_then(OsStr::to_str).and_then(|n| n.rsplit('-').next()).unwrap_or_default().to_owned();
    if out.is_dir() {
        // The modification time records the last use, for `gc`.
        File::open(&out)?.set_modified(std::time::SystemTime::now())?;
        return Ok(out);
    }
    // Unique per thread too: `.seed-<pid>-<key>-<n>`, the pid for `gc`.
    let seed = cache.join(format!(".seed-{}-{key}-{}", std::process::id(), unique()));
    Workspace::create(&repo, &sha, snapshot, &seed, Path::new(DEFAULT_WORK))?;
    // `[env]` of a warm build: `${ws}` is `warm` and `${ws_index}` is 0, never a workspace's.
    fs::write(seed.join("name"), "warm\n")?;
    fs::write(seed.join("index"), "0\n")?;
    let built = Command::new(tsrc).args(["ws", "run"]).arg(&seed).args(["sh", "-c", &layer.warm]).status();
    let result = match built {
        Ok(s) if s.success() => {
            let produced = seed.join("u").join(&layer.dir);
            if produced.is_dir() {
                // Another process may have warmed the same key meanwhile: keep the first one.
                if fs::rename(&produced, &out).is_err() && !out.is_dir() {
                    Err(anyhow::anyhow!("could not move the warm build to {}", out.display()))
                } else {
                    Ok(out)
                }
            } else {
                Err(anyhow::anyhow!("`{}` did not produce {}", layer.warm, layer.dir))
            }
        }
        Ok(s) => Err(anyhow::anyhow!("`{}` failed: {s}", layer.warm)),
        Err(e) => Err(e.into()),
    };
    let _ = Command::new(tsrc).args(["ws", "destroy"]).arg(&seed).status();
    result
}

/// Clean a warm-build cache after crashes and over time: remove the throwaway workspaces of warm builds whose
/// process is gone, and keep only the `keep` most recently used warm builds, plus those in `in_use` (mounted under a
/// live workspace). Returns what was removed.
///
/// Runs in a user namespace where the real user is root, like [`Workspace::destroy`].
///
/// # Errors
/// If the cache cannot be read or an entry cannot be removed.
pub fn gc(cache: &Path, keep: usize, in_use: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let (uid, gid) = (getuid(), getgid());
    unshare(CloneFlags::CLONE_NEWUSER).context("unshare user namespace")?;
    map_ids((uid, gid), ROOT)?;
    let mut removed = Vec::new();
    let mut warm = Vec::new();
    for entry in fs::read_dir(cache)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix(".seed-") {
            let pid = rest.split('-').next().unwrap_or_default();
            if !Path::new("/proc").join(pid).exists() {
                fs::remove_dir_all(entry.path())?;
                removed.push(entry.path());
            }
        } else if entry.file_type()?.is_dir() {
            let path = entry.path();
            if !in_use.iter().any(|u| fs::canonicalize(u).is_ok_and(|u| u == path)) {
                warm.push((entry.metadata()?.modified()?, path));
            }
        }
    }
    warm.sort_by_key(|w| std::cmp::Reverse(w.0));
    for (_, path) in warm.into_iter().skip(keep) {
        fs::remove_dir_all(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

fn hash(text: &str) -> Result<String> {
    let mut child =
        Command::new("git").args(["hash-object", "--stdin"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    std::io::Write::write_all(&mut child.stdin.take().context("git stdin")?, text.as_bytes())?;
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "git hash-object failed");
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

/// The result of [`Workspace::refresh`].
#[derive(Debug, PartialEq, Eq)]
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

/// Paths the agent wrote, deleted or replaced, relative to the workspace root: every non-directory entry of the
/// upper layer, whiteouts (overlayfs devices or tsrc-fs `.wh.` markers) as the path they hide, and opaque directories
/// as a whole. `.git` is the workspace's own and is skipped.
fn touched_paths(upper: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let dir = upper.join(rel);
    if rel.as_os_str().is_empty() {
        // The root is never opaque.
    } else if xattr::get(&dir, OPAQUE)?.as_deref() == Some(b"y") {
        out.push(rel.to_path_buf());
        return Ok(());
    }
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if rel.as_os_str().is_empty() && name == ".git" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            touched_paths(upper, &rel.join(&name), out)?;
        } else if let Some(hidden) = name.to_str().and_then(|n| n.strip_prefix(".wh.")) {
            out.push(rel.join(hidden));
        } else {
            out.push(rel.join(&name));
        }
    }
    Ok(())
}

/// The filesystem behind a workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// overlayfs: native speed; cannot rename a directory from the base.
    Overlay,
    /// tsrc-fs, a FUSE layered filesystem: slower, renames anything.
    Fuse,
}

fn convert_upper(upper: &Path, lower: &Path, rel: &Path) -> Result<()> {
    let dir = upper.join(rel);
    let mut present = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let name = entry.file_name();
        if meta.file_type().is_char_device() && meta.rdev() == 0 {
            fs::remove_file(entry.path())?;
            fs::write(dir.join(whiteout(&name)), "")?;
        } else if meta.is_dir() {
            convert_upper(upper, lower, &rel.join(&name))?;
        }
        present.push(name);
    }
    if xattr::get(&dir, OPAQUE)?.as_deref() == Some(b"y") {
        if let Ok(base) = fs::read_dir(lower.join(rel)) {
            for entry in base {
                let name = entry?.file_name();
                if !present.contains(&name) {
                    fs::write(dir.join(whiteout(&name)), "")?;
                }
            }
        }
        xattr::remove(&dir, OPAQUE)?;
    }
    Ok(())
}

const OPAQUE: &str = "user.overlay.opaque";

fn whiteout(name: &OsStr) -> OsString {
    let mut w = OsString::from(".wh.");
    w.push(name);
    w
}

/// Start the FUSE server on `target` and wait until it is mounted.
fn mount_fuse(binary: &Path, lower: &Path, upper: &Path, target: &Path) -> Result<Child> {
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
struct FuseServer(Child);

impl FuseServer {
    /// Wait for the server to exit, once its mount is gone.
    fn wait(mut self) -> Result<()> {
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

/// The exit code of a command as a shell reports it: its own code, or 128 + the signal that killed it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|s| 128 + s)).unwrap_or(128)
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

/// Write the tree of commit `sha` to `snapshot`, exactly as a checkout would: from a temporary index with
/// `checkout-index`, so `export-ignore` and `export-subst` (which `git archive` applies) change nothing.
fn extract_snapshot(repo: &Path, sha: &str, snapshot: &Path) -> Result<()> {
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
fn unique() -> usize {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// A new directory next to `path`, named `<path>.tmp-<pid>-<random>`: unique across processes and threads, and its
/// pid tells `State::gc` whether its maker is still alive.
fn scratch_dir(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().context("no parent directory")?;
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let dir = tempfile::Builder::new().prefix(&format!("{name}.tmp-{}-", std::process::id())).tempdir_in(parent)?;
    Ok(dir.keep())
}

fn git_bytes(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git").arg("--git-dir").arg(repo).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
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
    fn commands_run_without_a_host_rustc_wrapper() {
        let cmd = with_stores(Command::new("true"));
        let env: Vec<_> = cmd.get_envs().collect();
        for var in ["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"] {
            assert!(env.contains(&(OsStr::new(var), Some(OsStr::new("")))), "{var} not emptied");
        }
        for var in ["TSRC_SCOPED", "TSRC_ADMITTED"] {
            assert!(env.contains(&(OsStr::new(var), None)), "{var} reaches the agent's command");
        }
    }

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
        assert!(Layer::parse("../x=/x").is_err());
        assert!(Layer::parse("a/../../x=/x").is_err());
        assert!(Layer::parse("./x=/x").is_err());
    }

    #[test]
    fn helper_arguments_round_trip() {
        let ws = Workspace::open("/ws dir", "/tmp/w");
        let layers = [Layer { dir: "target".into(), base: "/warm/a b".into() }];
        let c = ws.command(&layers, &["sh", "-c", "echo hi"], Path::new("tsrc-fuse"));
        assert_eq!(c.get_program(), "/proc/self/exe");
        let call = HelperCall::parse(c.get_args().map(OsStr::to_os_string)).unwrap().unwrap();
        assert_eq!(
            call,
            HelperCall::Run {
                ws: "/ws dir".into(),
                work: "/tmp/w".into(),
                fuse: "tsrc-fuse".into(),
                layers: layers.to_vec(),
                cmd: vec!["sh".into(), "-c".into(), "echo hi".into()],
            }
        );
        let d = ws.destroy_command();
        let call = HelperCall::parse(d.get_args().map(OsStr::to_os_string)).unwrap().unwrap();
        assert_eq!(call, HelperCall::Destroy { ws: "/ws dir".into(), work: "/tmp/w".into() });
        assert!(HelperCall::parse(["ws".into()].into_iter()).is_none());
    }
}
