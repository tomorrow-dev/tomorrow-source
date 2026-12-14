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

use anyhow::{Context, Result, bail};
use nix::fcntl::{Flock, FlockArg};
use tsrc_config::Config;

/// What happened, for the agent.
#[derive(Debug, PartialEq, Eq)]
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
/// If Git fails in an unexpected way, or `tsrc.toml` is invalid.
pub fn integrate(dir: &Path) -> Result<Outcome> {
    let root = PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"])?);
    let common = absolute(&root, &git(&root, &["rev-parse", "--git-common-dir"])?);
    let in_repo = match fs::read_to_string(root.join("tsrc.toml")) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).context("read tsrc.toml"),
    };
    // The agent's checkout only names the target branch; what integrating into it requires (verification, merges) is
    // read from the target itself, so an agent cannot weaken the checks its own work must pass.
    let own = tsrc_config::resolve(in_repo.as_deref(), &common)?.unwrap_or_default();
    let target_ref = format!("refs/heads/{}", own.integrate.target);
    let at_target = Command::new("git")
        .current_dir(&root)
        .args(["show", &format!("{target_ref}:tsrc.toml")])
        .stderr(std::process::Stdio::null())
        .output()?;
    let at_target = at_target.status.success().then(|| String::from_utf8_lossy(&at_target.stdout).into_owned());
    let mut config = tsrc_config::resolve(at_target.as_deref(), &common)?.unwrap_or_default();
    config.integrate.target = own.integrate.target;

    let lock_file = File::create(common.join("tsrc-integrate.lock"))?;
    let _lock = Flock::lock(lock_file, FlockArg::LockExclusive).map_err(|(_, e)| e).context("take the lock")?;
    let outcome = integrate_locked(&root, &common, &config)?;
    // Still under the lock: entries are whole lines, in the order integrations happened.
    let head = git(&root, &["rev-parse", "HEAD"]).unwrap_or_default();
    let mut log = fs::OpenOptions::new().create(true).append(true).open(common.join(LOG))?;
    std::io::Write::write_all(&mut log, log_line(&root, &head, &outcome).as_bytes())?;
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
    let detail = match outcome {
        Outcome::Integrated { target, commit } => {
            format!(r#""outcome":"integrated","target":{},"commit":{}"#, json(target), json(commit))
        }
        Outcome::UpToDate => r#""outcome":"up_to_date""#.into(),
        Outcome::RebaseInProgress => r#""outcome":"rebase_in_progress""#.into(),
        Outcome::Conflict { files } => {
            let files: Vec<String> = files.iter().map(|f| json(f)).collect();
            format!(r#""outcome":"conflict","files":[{}]"#, files.join(","))
        }
        Outcome::VerifyFailed { command, .. } => format!(r#""outcome":"verify_failed","command":{}"#, json(command)),
        Outcome::TargetMoved { target } => format!(r#""outcome":"target_moved","target":{}"#, json(target)),
    };
    format!("{{\"time\":{time},\"checkout\":{},\"head\":{},{detail}}}\n", json(&root.display().to_string()), json(head))
}

/// A JSON string literal.
fn json(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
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

fn integrate_locked(root: &Path, common: &Path, config: &Config) -> Result<Outcome> {
    let (root, common) = (root.to_path_buf(), common.to_path_buf());
    let target = config.integrate.target.as_str();

    for state in ["rebase-merge", "rebase-apply"] {
        if absolute(&root, &git(&root, &["rev-parse", "--git-path", state])?).exists() {
            return Ok(Outcome::RebaseInProgress);
        }
    }

    let target_ref = format!("refs/heads/{target}");
    let before = git(&root, &["rev-parse", "--verify", &target_ref])?;
    let mut rebase = Command::new("git");
    rebase.current_dir(&root);
    let merge = &config.merge;
    if !merge.union.is_empty() || !merge.drivers.is_empty() {
        let mut text = merge.union.iter().map(|p| p.to_owned() + " merge=union\n").collect::<String>();
        for (i, (pattern, command)) in merge.drivers.iter().enumerate() {
            writeln!(text, "{pattern} merge=tsrc{i}")?;
            rebase.arg("-c").arg(format!("merge.tsrc{i}.driver={command}"));
        }
        let attributes = common.join("tsrc-attributes");
        fs::write(&attributes, text)?;
        rebase.arg("-c").arg(format!("core.attributesFile={}", attributes.display()));
    }
    let out = rebase.args(["rebase", "--quiet", &before]).output()?;
    if !out.status.success() {
        let files = git(&root, &["diff", "--name-only", "--diff-filter=U"])?;
        if files.is_empty() {
            bail!("git rebase failed: {}", String::from_utf8_lossy(&out.stderr).trim());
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
        .output()?;
    if !moved.status.success() {
        return Ok(Outcome::TargetMoved { target: target.to_owned() });
    }
    Ok(Outcome::Integrated { target: target.to_owned(), commit: head })
}

/// Run the verification `command` in `root`, in its own process group, killed with everything it started after
/// `timeout`. `None` when it passed, else its output.
fn verify(root: &Path, command: &str, timeout: std::time::Duration) -> Result<Option<String>> {
    use std::os::unix::process::CommandExt as _;
    let mut log = tempfile::tempfile()?;
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .process_group(0)
        .spawn()?;
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            let group = nix::unistd::Pid::from_raw(i32::try_from(child.id())?);
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
            child.wait()?;
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    let mut output = String::new();
    std::io::Seek::rewind(&mut log)?;
    std::io::Read::read_to_string(&mut log, &mut output)?;
    Ok(match status {
        Some(s) if s.success() => None,
        Some(_) => Some(output),
        None => Some(format!("{output}\ntimed out after {} s ([verify] timeout in tsrc.toml)", timeout.as_secs())),
    })
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").current_dir(dir).args(args).output()?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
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
