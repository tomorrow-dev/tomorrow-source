use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;
use nix::fcntl::{FcntlArg, FdFlag, Flock, FlockArg, fcntl};
use nix::mount::{MntFlags, MsFlags, mount, umount2};
use nix::sched::{CloneFlags, unshare};
use nix::unistd::{getgid, getuid};

use crate::error::{Error, Result, ensure};
use crate::git::{extract_snapshot, git, read_line, resolve_commit, scratch_dir, show};
use crate::layer::Layer;
use crate::mount::{FuseServer, mount_fuse, overlay};
use crate::process::{ROOT, exit_code, map_ids, with_stores};
use crate::summary::{LayerState, Summary};
use crate::upper::{convert_upper, touched_paths};
use crate::warm::layer_freshness;

/// What one live mount of a workspace uses: its snapshot and its warm builds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Mount {
    pub lower: PathBuf,
    pub layers: Vec<PathBuf>,
}

/// Write `path` whole or not at all: a temporary file renamed over it, so a crash never leaves it half written.
pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension(format!("tmp-{}-{}", std::process::id(), crate::git::unique()));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// A workspace directory.
#[derive(Clone, Debug)]
pub struct Workspace {
    pub(crate) dir: PathBuf,
    pub(crate) work: PathBuf,
}

impl Workspace {
    /// The workspace's directory on the host.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the workspace is mounted, inside its mount namespace.
    #[must_use]
    pub fn work(&self) -> &Path {
        &self.work
    }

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
        let sha = resolve_commit(&repo, rev)?;
        if dir.exists() {
            return Err(Error::Exists { path: dir.to_path_buf() });
        }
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
            if !self.dir.join(f).is_file() {
                return Err(Error::NotAWorkspace { dir: self.dir.clone(), missing: f });
            }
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
    pub(crate) fn switching(&self) -> bool {
        fs::read_to_string(self.dir.join("backend")).is_ok_and(|b| b.trim() == "switching")
    }

    /// Take the workspace's lock, shared: what mounts the workspace (`run`, `hold`) keeps it while the mount lives, so
    /// nothing changes the workspace underneath.
    ///
    /// # Errors
    /// If the workspace is being changed (`destroy`, `switch`, `refresh`).
    pub(crate) fn lock_shared(&self) -> Result<Flock<File>> {
        let file = File::create(self.dir.join("lock"))?;
        Flock::lock(file, FlockArg::LockSharedNonblock).map_err(|_| Error::BeingChanged { dir: self.dir.clone() })
    }

    /// Take the workspace's lock, exclusive: for what changes the workspace underneath its mounts.
    ///
    /// # Errors
    /// If a `run`, `hold` or `exec` uses the workspace.
    pub(crate) fn lock_exclusive(&self) -> Result<Flock<File>> {
        let file = File::create(self.dir.join("lock"))?;
        Flock::lock(file, FlockArg::LockExclusiveNonblock).map_err(|_| Error::InUse { dir: self.dir.clone() })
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
    /// `env` is added to the command's environment (the `[env]` of `tsrc.toml`, [`Workspace::env`]).
    ///
    /// # Errors
    /// If a namespace or a mount cannot be set up, or `cmd` cannot be executed.
    pub fn run<S: AsRef<OsStr>>(
        &self,
        layers: &[Layer],
        cmd: &[S],
        fuse_binary: &Path,
        env: &[(String, String)],
    ) -> Result<i32> {
        let (program, args) = cmd.split_first().context("no command to run")?;
        let (uid, gid) = (getuid(), getgid());
        let (fuse, locks) = self.mount(layers, fuse_binary)?;
        let Some(fuse) = fuse else {
            // Back to the real user, in a nested user namespace: files are created with the user's own ids.
            unshare(CloneFlags::CLONE_NEWUSER).context("unshare nested user namespace")?;
            map_ids(ROOT, (uid, gid))?;
            // The command replaces this process: it inherits the workspace's lock, which lives as long as it does.
            for lock in &locks {
                fcntl(&**lock, FcntlArg::F_SETFD(FdFlag::empty())).context("keep the mount's locks across exec")?;
            }
            let err = with_stores(Command::new(program)).envs(env.iter().cloned()).args(args).exec();
            return Err(crate::error::exec_error(err, program.as_ref()));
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
        drop(locks);
        Ok(exit_code(status))
    }

    /// Move the workspace from overlayfs to FUSE, keeping its changes. Unprivileged overlayfs cannot rename a
    /// directory that comes from the base (`EXDEV`); the FUSE backend can. Converts the upper layer: a whiteout
    /// (character device 0/0) becomes a `.wh.<name>` marker, and an opaque directory gets a marker for each base
    /// entry it hides.
    ///
    /// It moves the calling process into a new user namespace, for good, which the kernel refuses to a multi-threaded
    /// process: a threaded host uses [`Workspace::switch_command`] instead.
    ///
    /// # Errors
    /// If the workspace is in use, or the upper layer cannot be converted.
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
        write_atomic(&self.dir.join("backend"), "switching\n")?;
        // Whiteouts and opaque markers belong to the namespace's root: convert them as that root.
        unshare(CloneFlags::CLONE_NEWUSER).context("unshare user namespace")?;
        map_ids((uid, gid), ROOT)?;
        convert_upper(&self.dir.join("u"), &lower, Path::new(""))?;
        write_atomic(&self.dir.join("backend"), "fuse\n")?;
        Ok(())
    }

    /// Enter new user and mount namespaces as root and mount the workspace and its layers, at `self.work`.
    pub(crate) fn mount(&self, layers: &[Layer], fuse_binary: &Path) -> Result<(Option<FuseServer>, Vec<Flock<File>>)> {
        self.check()?;
        if self.switching() {
            return Err(Error::InterruptedSwitch { dir: self.dir.clone() });
        }
        if self.dir.join(crate::refresh::REFRESHING).is_file() {
            return Err(Error::InterruptedRefresh { dir: self.dir.clone() });
        }
        let mut locks = vec![self.lock_shared()?];
        // A shared lock on each warm build for as long as the mount lives: `gc_warm_cache` removes only a build it
        // can lock exclusively, whichever repository or cache directory it is run for.
        for l in layers {
            let dir = File::open(&l.base).with_context(|| format!("open the warm build {}", l.base.display()))?;
            locks.push(Flock::lock(dir, FlockArg::LockShared).map_err(|(_, e)| e)?);
        }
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
        write_atomic(&self.dir.join("layer-bases"), &record)?;
        // What this mount uses, under this process's pid, which the mount outlives only by an exec (same pid):
        // `gc` keeps it while the process lives, whatever other mounts record meanwhile.
        let mut mount_record = format!("lower {}\n", lower.display());
        for l in layers {
            writeln!(mount_record, "layer {}", l.base.display())?;
        }
        fs::create_dir_all(self.dir.join("mounts"))?;
        write_atomic(&self.dir.join("mounts").join(std::process::id().to_string()), &mount_record)?;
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
        Ok((fuse, locks))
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

    /// Delete the workspace. The overlay workdir holds a mode-000 directory owned by the namespace's root, so the
    /// deletion runs in a user namespace where the real user is root.
    ///
    /// # Errors
    /// If the directory is not a workspace or cannot be deleted.
    pub fn destroy(self) -> Result<()> {
        self.check()?;
        let _lock = self.lock_exclusive()?;
        let (uid, gid) = (getuid(), getgid());
        // Renamed first: an interrupted removal leaves a leftover that `gc` removes, never a half workspace that
        // `list` and `create --branch` would trip on.
        let doomed = crate::git::scratch_dir(&self.dir.with_file_name(format!(
            ".{}",
            self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        )))?;
        fs::rename(&self.dir, doomed.join("ws")).with_context(|| format!("move {} aside", self.dir.display()))?;
        unshare(CloneFlags::CLONE_NEWUSER).context("unshare user namespace")?;
        map_ids((uid, gid), ROOT)?;
        fs::remove_dir_all(&doomed).with_context(|| format!("remove {}", self.dir.display()))?;
        Ok(())
    }

    /// The mounts of this workspace whose process still lives: what each one has mounted.
    #[must_use]
    pub fn live_mounts(&self) -> Vec<Mount> {
        let Ok(entries) = fs::read_dir(self.dir.join("mounts")) else { return Vec::new() };
        let mut live = Vec::new();
        for e in entries.flatten() {
            let pid = e.file_name().to_string_lossy().into_owned();
            if !Path::new("/proc").join(&pid).exists() {
                let _ = fs::remove_file(e.path());
                continue;
            }
            let text = fs::read_to_string(e.path()).unwrap_or_default();
            let mut m = Mount { lower: PathBuf::new(), layers: Vec::new() };
            for line in text.lines() {
                if let Some(l) = line.strip_prefix("lower ") {
                    m.lower = l.into();
                } else if let Some(l) = line.strip_prefix("layer ") {
                    m.layers.push(l.into());
                }
            }
            live.push(m);
        }
        live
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
            Ok(at) if at != base => {
                return Err(Error::BranchElsewhere { branch: branch.to_owned(), at, wanted: base });
            }
            Ok(_) => {}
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
    pub fn env(&self, name: Option<&str>, explicit: Option<&Path>) -> Result<Vec<(String, String)>> {
        let config = self.config(explicit)?;
        if config.env.is_empty() {
            return Ok(Vec::new());
        }
        let recorded = read_line(&self.dir.join("name")).ok();
        let base = self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = name.map(str::to_owned).or(recorded).unwrap_or(base);
        Ok(config.env_for(&name, self.index())?)
    }

    /// The configuration of the workspace's current commit ([`tsrc_config::resolve`]: `explicit`, its
    /// `tsrc.toml`, the user's file for the repository); defaults if there is none.
    ///
    /// # Errors
    /// If the chosen file does not parse.
    pub fn config(&self, explicit: Option<&Path>) -> Result<tsrc_config::Config> {
        let in_repo = show(&self.dir.join("git"), "HEAD:tsrc.toml");
        Ok(tsrc_config::resolve(explicit, in_repo.as_deref(), &self.repo()?)?.unwrap_or_default())
    }

    /// What a host needs to know about the workspace, without mounting it.
    ///
    /// # Errors
    /// If the workspace metadata cannot be read or Git fails.
    pub fn summary(&self, name: Option<String>, holder: Option<u32>, explicit: Option<&Path>) -> Result<Summary> {
        let gitdir = self.dir.join("git");
        let base = self.base()?;
        let head = git(&gitdir, &["rev-parse", "HEAD"])?;
        let ahead = git(&gitdir, &["rev-list", "--count", &format!("{base}..{head}")])?.parse()?;
        let mut changed = Vec::new();
        touched_paths(&self.dir.join("u"), Path::new(""), &mut changed)?;
        changed.sort();
        let repo = self.repo()?;
        let layers = self.last_layers()?;
        let fresh = layer_freshness(&repo, &base, &layers, explicit)?;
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

/// The filesystem behind a workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backend {
    /// overlayfs: native speed; cannot rename a directory from the base.
    Overlay,
    /// tsrc-fs, a FUSE layered filesystem: slower, renames anything.
    Fuse,
}
