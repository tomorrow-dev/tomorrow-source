use std::ffi::OsStr;
use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;
use nix::sched::{CloneFlags, setns, unshare};
use nix::unistd::{Gid, Uid, getgid, getuid};

use crate::error::Result;
use crate::git::read_line;
use crate::workspace::Workspace;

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
pub(crate) const STORE_ENV: &[(&str, &str)] = &[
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
/// Whether `dir` exists (it is made, private, if missing) and belongs to this user.
pub(crate) fn owned(dir: &Path) -> bool {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
    std::fs::metadata(dir).is_ok_and(|m| m.uid() == getuid().as_raw())
}

pub(crate) fn with_stores(mut cmd: Command) -> Command {
    let root = cache_root();
    // Only a cache this user owns: one another user made first (a fallback under /tmp) would let them choose the
    // packages installed here. Without it, the package managers keep their own stores.
    if owned(&root) {
        for (var, dir) in STORE_ENV {
            if std::env::var_os(var).is_none() {
                cmd.env(var, root.join(dir));
            }
        }
    }
    if std::env::var_os("TSRC_KEEP_RUSTC_WRAPPER").is_none() {
        cmd.env("RUSTC_WRAPPER", "").env("CARGO_BUILD_RUSTC_WRAPPER", "");
    }
    // tsrc's own re-execution markers: a `tsrc` the agent runs must apply its limits and admission again.
    cmd.env_remove("TSRC_SCOPED").env_remove("TSRC_ADMITTED");
    cmd
}

pub(crate) const ROOT: (Uid, Gid) = (Uid::from_raw(0), Gid::from_raw(0));

/// Run `cmd` as the real user inside the workspace that process `holder` holds ([`Workspace::hold`]), in `work`.
/// Replaces the current process; only returns on error. The calling process must be single-threaded.
///
/// `env` is added to the command's environment (the `[env]` of `tsrc.toml`).
///
/// # Errors
/// If the holder's namespaces cannot be entered or `cmd` cannot be executed.
pub fn exec<S: AsRef<OsStr>>(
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
    Err(crate::error::exec_error(err, program.as_ref()))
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

/// The exit code of a command as a shell reports it: its own code, or 128 + the signal that killed it.
pub(crate) fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|s| 128 + s)).unwrap_or(128)
}

/// Map `outside` (ids in the parent namespace) to `inside`, after an `unshare(CLONE_NEWUSER)`.
pub(crate) fn map_ids(outside: (Uid, Gid), inside: (Uid, Gid)) -> Result<()> {
    fs::write("/proc/self/setgroups", "deny").context("write setgroups")?;
    fs::write("/proc/self/uid_map", format!("{} {} 1", inside.0, outside.0)).context("write uid_map")?;
    fs::write("/proc/self/gid_map", format!("{} {} 1", inside.1, outside.1)).context("write gid_map")?;
    Ok(())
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
}
