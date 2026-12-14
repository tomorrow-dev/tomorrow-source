//! An agent integrates its own work (ADR 0003): under a lock shared by every checkout of the repository, rebase on the
//! target branch, run the verification the project declares in `tsrc.toml`, and move the target branch forward.
//!
//! When something needs the agent (a rebase conflict, a failing verification), the lock is released and the agent
//! gets a clear message and the state to fix, in its own session. Only Git is needed: it works in a `tsrc ws`
//! workspace, a Git worktree or a plain clone.

use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

/// An error that stops an integration before it has an [`Outcome`]: the agent's situations (conflicts, failing
/// verification, a moved target) are outcomes, not errors.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// A Git command failed unexpectedly.
    #[error("git {args}: {stderr}")]
    Git { args: String, stderr: String },
    /// The configuration is invalid.
    #[error(transparent)]
    Config(#[from] tsrc_config::Error),
    /// A file, a lock or a process failed.
    #[error("{context}: {source}")]
    Io { context: String, source: std::io::Error },
}

/// A result of `tsrc-integrate`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Adds what was being done to an I/O error.
trait IoContext<T> {
    fn io(self, context: &str) -> Result<T>;
}

impl<T, E: Into<std::io::Error>> IoContext<T> for std::result::Result<T, E> {
    fn io(self, context: &str) -> Result<T> {
        self.map_err(|e| Error::Io { context: context.to_owned(), source: e.into() })
    }
}
use nix::fcntl::{Flock, FlockArg};
use tsrc_config::Config;

/// What happened, for the agent.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// The target branch now points at the agent's work.
    Integrated { target: String, commit: String },
    /// The agent has nothing that the target branch does not already have.
    UpToDate,
    /// A rebase is already in progress: the agent must finish it first.
    RebaseInProgress,
    /// The rebase stopped on conflicts, left in place for the agent to resolve.
    Conflict { files: Vec<String> },
    /// The verification failed (or timed out) after the rebase; the rebased work is left in place.
    VerifyFailed { command: String, output: String },
    /// The target branch moved outside tsrc during the integration (a push): nothing was changed; run it again.
    TargetMoved { target: String },
    /// The checkout has changes that are not committed, untracked files included: the verification would run on a
    /// tree the target would not get.
    Uncommitted { files: Vec<String> },
}

impl Outcome {
    /// Whether the agent's work is in the target branch.
    #[must_use]
    pub fn is_integrated(&self) -> bool {
        matches!(self, Self::Integrated { .. } | Self::UpToDate)
    }
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integrated { target, commit } => write!(f, "INTEGRATED: {target} is now {commit}"),
            Self::UpToDate => write!(f, "INTEGRATED: nothing new, the target branch already has this work"),
            Self::RebaseInProgress => {
                write!(f, "A rebase is in progress: resolve it, `git rebase --continue`, then run tsrc integrate again")
            }
            Self::Conflict { files } => write!(
                f,
                "REBASE CONFLICT in: {}\nResolve each file (keep both sides' intent), `git add` it, \
                 `git rebase --continue`, then run tsrc integrate again.",
                files.join(", ")
            ),
            Self::Uncommitted { files } => write!(
                f,
                "UNCOMMITTED CHANGES in: {}\nCommit them (or remove them), then run tsrc integrate again.",
                files.join(", ")
            ),
            Self::TargetMoved { target } => write!(
                f,
                "TARGET MOVED: {target} changed outside tsrc during the integration; run tsrc integrate again"
            ),
            Self::VerifyFailed { command, output } => write!(
                f,
                "VERIFY FAILED after the rebase: `{command}`\n{output}\nFix it, commit, then run tsrc integrate again."
            ),
        }
    }
}

/// Integrate the work checked out in `dir`.
///
/// # Errors
/// If Git fails in an unexpected way, or the configuration is invalid. `explicit` is a configuration file that
/// replaces the repository's (`tsrc --config`).
pub fn integrate(dir: &Path, explicit: Option<&Path>) -> Result<Outcome> {
    let root = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?);
    let common = absolute(&root, &git(&root, &["rev-parse", "--git-common-dir"])?);
    let in_repo = match fs::read_to_string(root.join("tsrc.toml")) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).io("read tsrc.toml"),
    };
    // The agent's checkout only names the target branch; what integrating into it requires (verification, merges) is
    // read from the target itself, so an agent's commits cannot weaken the checks its work must pass. Only an explicit
    // configuration (`--config`, chosen by whoever runs tsrc) overrides it.
    let own = tsrc_config::resolve(explicit, in_repo.as_deref(), &common)?.unwrap_or_default();
    let target_ref = format!("refs/heads/{}", own.integrate.target);
    let at_target = Command::new("git")
        .current_dir(&root)
        .args(["show", &format!("{target_ref}:tsrc.toml")])
        .stderr(std::process::Stdio::null())
        .output()
        .io("git show tsrc.toml")?;
    let at_target = at_target.status.success().then(|| String::from_utf8_lossy(&at_target.stdout).into_owned());
    let mut config = tsrc_config::resolve(explicit, at_target.as_deref(), &common)?.unwrap_or_default();
    config.integrate.target = own.integrate.target;

    let lock_file = File::create(common.join("tsrc-integrate.lock")).io("create the integration lock")?;
    let _lock = Flock::lock(lock_file, FlockArg::LockExclusive).map_err(|(_, e)| e).io("take the integration lock")?;
    let outcome = integrate_locked(&root, &common, &config)?;
    // Still under the lock: entries are whole lines, in the order integrations happened.
    let head = git(&root, &["rev-parse", "HEAD"]).unwrap_or_default();
    let mut log =
        fs::OpenOptions::new().create(true).append(true).open(common.join(LOG)).io("open the operation log")?;
    std::io::Write::write_all(&mut log, log_line(&root, &head, &outcome).as_bytes()).io("write the operation log")?;
    Ok(outcome)
}

/// The operation log, in the repository's common git dir: one JSON object per `tsrc integrate`, shared by every
/// checkout. Read it with [`read_log`].
pub const LOG: &str = "tsrc-log.jsonl";

/// The last `n` entries of the operation log of the repository checked out in `dir`.
///
/// # Errors
/// If `dir` is not in a Git checkout.
pub fn read_log(dir: &Path, n: usize) -> Result<Vec<String>> {
    let root = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?);
    let common = absolute(&root, &git(&root, &["rev-parse", "--git-common-dir"])?);
    let text = fs::read_to_string(common.join(LOG)).unwrap_or_default();
    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
    Ok(lines[lines.len().saturating_sub(n)..].to_vec())
}

fn log_line(root: &Path, head: &str, outcome: &Outcome) -> String {
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut line = serde_json::json!({"time": time, "checkout": root.to_string_lossy(), "head": head});
    let detail = match outcome {
        Outcome::Integrated { target, commit } => {
            serde_json::json!({"outcome": "integrated", "target": target, "commit": commit})
        }
        Outcome::UpToDate => serde_json::json!({"outcome": "up_to_date"}),
        Outcome::RebaseInProgress => serde_json::json!({"outcome": "rebase_in_progress"}),
        Outcome::Conflict { files } => serde_json::json!({"outcome": "conflict", "files": files}),
        Outcome::VerifyFailed { command, .. } => serde_json::json!({"outcome": "verify_failed", "command": command}),
        Outcome::TargetMoved { target } => serde_json::json!({"outcome": "target_moved", "target": target}),
        Outcome::Uncommitted { files } => serde_json::json!({"outcome": "uncommitted", "files": files}),
    };
    if let (Some(line), serde_json::Value::Object(detail)) = (line.as_object_mut(), detail) {
        line.extend(detail);
    }
    format!("{line}\n")
}

fn integrate_locked(root: &Path, common: &Path, config: &Config) -> Result<Outcome> {
    let (root, common) = (root.to_path_buf(), common.to_path_buf());
    let target = config.integrate.target.as_str();

    for state in ["rebase-merge", "rebase-apply"] {
        if absolute(&root, &git(&root, &["rev-parse", "--git-path", state])?).exists() {
            return Ok(Outcome::RebaseInProgress);
        }
    }

    let status = git(&root, &["status", "--porcelain", "--untracked-files=normal"])?;
    if !status.is_empty() {
        let files = status.lines().map(|l| l.get(3..).unwrap_or(l).to_owned()).collect();
        return Ok(Outcome::Uncommitted { files });
    }

    let target_ref = format!("refs/heads/{target}");
    let before = git(&root, &["rev-parse", "--verify", &target_ref])?;
    let mut rebase = Command::new("git");
    rebase.current_dir(&root);
    let merge = &config.merge;
    if !merge.union.is_empty() || !merge.drivers.is_empty() {
        let mut text = merge.union.iter().map(|p| p.to_owned() + " merge=union\n").collect::<String>();
        for (i, (pattern, command)) in merge.drivers.iter().enumerate() {
            let _ = writeln!(text, "{pattern} merge=tsrc{i}");
            rebase.arg("-c").arg(format!("merge.tsrc{i}.driver={command}"));
        }
        let attributes = common.join("tsrc-attributes");
        fs::write(&attributes, text).io("write the merge attributes")?;
        rebase.arg("-c").arg(format!("core.attributesFile={}", attributes.display()));
    }
    let out = rebase.args(["rebase", "--quiet", &before]).output().io("run git rebase")?;
    if !out.status.success() {
        let files = git(&root, &["diff", "--name-only", "--diff-filter=U"])?;
        if files.is_empty() {
            return Err(Error::Git {
                args: "rebase".into(),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            });
        }
        return Ok(Outcome::Conflict { files: files.lines().map(str::to_owned).collect() });
    }

    let head = git(&root, &["rev-parse", "HEAD"])?;
    if head == before {
        return Ok(Outcome::UpToDate);
    }
    if let Some(command) = &config.verify.command
        && let Some(output) = verify(&root, command, config.verify.timeout()?)?
    {
        return Ok(Outcome::VerifyFailed { command: command.clone(), output: tail(&output, 40) });
    }
    // Compare and swap: under the lock nobody else moves the target, but a human pushing to it still could.
    let moved = Command::new("git")
        .current_dir(&root)
        .args(["update-ref", "-m", "tsrc integrate", &target_ref, &head, &before])
        .output()
        .io("run git update-ref")?;
    if !moved.status.success() {
        return Ok(Outcome::TargetMoved { target: target.to_owned() });
    }
    Ok(Outcome::Integrated { target: target.to_owned(), commit: head })
}

/// Run the verification `command` in `root`, in its own process group, killed with everything it started after
/// `timeout`. `None` when it passed, else its output.
fn verify(root: &Path, command: &str, timeout: std::time::Duration) -> Result<Option<String>> {
    use std::os::unix::process::CommandExt as _;
    let io = |e: std::io::Error| Error::Io { context: format!("run `{command}`"), source: e };
    let mut log = tempfile::tempfile().map_err(io)?;
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(io)?)
        .stderr(log.try_clone().map_err(io)?)
        .process_group(0)
        .spawn()
        .map_err(io)?;
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(io)? {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            if let Ok(pid) = i32::try_from(child.id()) {
                let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL);
            }
            child.wait().map_err(io)?;
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    let mut output = String::new();
    std::io::Seek::rewind(&mut log).map_err(io)?;
    std::io::Read::read_to_string(&mut log, &mut output).map_err(io)?;
    Ok(match status {
        Some(s) if s.success() => None,
        Some(_) => Some(output),
        None => Some(format!("{output}\ntimed out after {} s ([verify] timeout in tsrc.toml)", timeout.as_secs())),
    })
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").current_dir(dir).args(args).output().io("run git")?;
    if !out.status.success() {
        return Err(Error::Git {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn absolute(root: &Path, path: &str) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() { p.to_path_buf() } else { root.join(p) }
}

fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.trim_end().lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_end_of_long_output() {
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }
}
