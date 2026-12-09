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
use serde::Deserialize;

/// `tsrc.toml`, at the root of the repository.
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub integrate: IntegrateConfig,
    #[serde(default)]
    pub verify: Verify,
    #[serde(default)]
    pub merge: Merge,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IntegrateConfig {
    /// The branch agents integrate into.
    #[serde(default = "default_target")]
    pub target: String,
}

impl Default for IntegrateConfig {
    fn default() -> Self {
        Self { target: default_target() }
    }
}

fn default_target() -> String {
    "main".into()
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Verify {
    /// Shell command run at the repository root after the rebase; integration requires it to succeed.
    pub command: Option<String>,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Merge {
    /// Git patterns of files where both sides of a conflict are kept (Git's `merge=union`): changelogs, lists.
    /// Never source code: union merges duplicate or break it (bench 0012).
    #[serde(default)]
    pub union: Vec<String>,
    /// Git pattern -> merge driver command, with Git's placeholders (`%O` ancestor, `%A` ours and result, `%B`
    /// theirs, `%P` path...). For a syntax-aware merge of source code, for example
    /// `"*.rs" = "mergiraf merge --git %O %A %B -s %S -x %X -y %Y -p %P"`.
    #[serde(default)]
    pub drivers: std::collections::BTreeMap<String, String>,
}

impl Config {
    /// Parse the text of a `tsrc.toml`.
    ///
    /// # Errors
    /// If the text is not valid TOML or has unknown keys.
    pub fn parse(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    /// Load `tsrc.toml` from the repository root; defaults if there is none.
    ///
    /// # Errors
    /// If the file exists but cannot be read or parsed.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("tsrc.toml");
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("{}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("{}", path.display())),
        }
    }
}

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
    /// The verification failed after the rebase; the rebased work is left in place.
    VerifyFailed { command: String, output: String },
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
    let config = Config::load(&root)?;
    let target = config.integrate.target.as_str();

    let lock_file = File::create(common.join("tsrc-integrate.lock"))?;
    let _lock = Flock::lock(lock_file, FlockArg::LockExclusive).map_err(|(_, e)| e).context("take the lock")?;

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
    if let Some(command) = &config.verify.command {
        let out = Command::new("sh").arg("-c").arg(command).current_dir(&root).output()?;
        if !out.status.success() {
            let mut output = String::from_utf8_lossy(&out.stdout).into_owned();
            output.push_str(&String::from_utf8_lossy(&out.stderr));
            return Ok(Outcome::VerifyFailed { command: command.clone(), output: tail(&output, 40) });
        }
    }
    // Compare and swap: under the lock nobody else moves the target, but a human pushing to it still could.
    git(&root, &["update-ref", "-m", "tsrc integrate", &target_ref, &head, &before])?;
    Ok(Outcome::Integrated { target: target.to_owned(), commit: head })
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
    fn parses_config() {
        let c = Config::parse(
            "[integrate]\ntarget = \"trunk\"\n[verify]\ncommand = \"cargo test\"\n[merge]\nunion = [\"CHANGELOG.md\"]\n",
        )
        .unwrap();
        assert_eq!(c.integrate.target, "trunk");
        assert_eq!(c.verify.command.as_deref(), Some("cargo test"));
        assert_eq!(c.merge.union, ["CHANGELOG.md"]);
        assert_eq!(Config::parse("").unwrap(), Config::default());
        assert_eq!(Config::default().integrate.target, "main");
        assert!(Config::parse("[verify]\ncmd = \"x\"\n").is_err());
    }

    #[test]
    fn keeps_the_end_of_long_output() {
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }
}
