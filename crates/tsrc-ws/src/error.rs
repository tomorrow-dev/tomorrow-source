//! The errors of `tsrc-ws`: the conditions a host acts on have their own variant; anything else (a failing system
//! call, Git, a file) is [`Error::Other`], with its context chain.

use std::path::PathBuf;

/// An error of `tsrc-ws`.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The directory is not a warm-build cache made by `warm`: `gc` never cleans anything else.
    #[error("{} is not a tsrc warm-build cache (no .tsrc-warm-cache)", dir.display())]
    NotAWarmCache { dir: PathBuf },
    /// The directory is not a workspace: a mistyped path is never acted on.
    #[error("{} is not a tsrc workspace (no {missing})", dir.display())]
    NotAWorkspace { dir: PathBuf, missing: &'static str },
    /// A `run`, `hold` or `exec` uses the workspace, so it cannot be changed underneath.
    #[error("workspace {} is in use (a run, hold or exec): stop it first", dir.display())]
    InUse { dir: PathBuf },
    /// `destroy`, `switch` or `refresh` is changing the workspace.
    #[error("workspace {} is being changed (destroy, switch or refresh)", dir.display())]
    BeingChanged { dir: PathBuf },
    /// A `switch` was interrupted: it must run again before the workspace is mounted.
    #[error("workspace {}: an interrupted `tsrc ws switch`, run it again", dir.display())]
    InterruptedSwitch { dir: PathBuf },
    /// A `refresh` was interrupted: it must run again before the workspace is mounted.
    #[error("workspace {}: an interrupted `tsrc ws refresh`, run it again", dir.display())]
    InterruptedRefresh { dir: PathBuf },
    /// A live process holds the workspace.
    #[error("workspace {name} is already held")]
    Held { name: String },
    /// The branch is checked out in another workspace or worktree.
    #[error("branch {branch} is already checked out in {by}")]
    BranchCheckedOut { branch: String, by: String },
    /// The branch exists at another commit than the one asked for.
    #[error("branch {branch} is at {at}, not at {wanted}")]
    BranchElsewhere { branch: String, at: String, wanted: String },
    /// The workspace directory already exists.
    #[error("{} already exists", path.display())]
    Exists { path: PathBuf },
    /// Not a workspace name.
    #[error(
        "`{name}` is not a workspace name: lowercase letters, digits, `.`, `_` and `-`, starting with a letter or digit"
    )]
    InvalidName { name: String },
    /// Not a build layer (`dir=base`, `dir` relative inside the workspace).
    #[error("layer `{text}`: {reason}")]
    InvalidLayer { text: String, reason: &'static str },
    /// The command to run in the workspace does not exist there.
    #[error("{}: command not found in the workspace", program.display())]
    CommandNotFound { program: std::ffi::OsString },
    /// The configuration (`tsrc.toml`, `--config`, the user's file) is invalid.
    #[error(transparent)]
    Config(#[from] tsrc_config::Error),
    /// Anything else, with its context.
    #[error("{0:#}")]
    Other(anyhow::Error),
}

/// The error of an `exec` that failed: [`Error::CommandNotFound`] when there is no such program.
pub(crate) fn exec_error(err: std::io::Error, program: &std::ffi::OsStr) -> Error {
    if err.kind() == std::io::ErrorKind::NotFound {
        Error::CommandNotFound { program: program.to_owned() }
    } else {
        Error::Other(anyhow::Error::from(err).context(format!("exec {}", program.display())))
    }
}

/// A result of `tsrc-ws`.
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<anyhow::Error> for Error {
    /// Keeps a typed error that went through `anyhow` (with or without context) as its variant.
    fn from(e: anyhow::Error) -> Self {
        match e.downcast::<Self>() {
            Ok(typed) => typed,
            Err(e) => Self::Other(e),
        }
    }
}

macro_rules! from_std {
    ($($t:ty),*) => {$(
        impl From<$t> for Error {
            fn from(e: $t) -> Self {
                Self::Other(e.into())
            }
        }
    )*};
}

from_std!(
    std::io::Error,
    nix::Error,
    std::string::FromUtf8Error,
    std::str::Utf8Error,
    std::num::ParseIntError,
    std::num::TryFromIntError,
    std::fmt::Error
);

/// Return an [`Error::Other`] made of a message, as `anyhow::bail!` does.
macro_rules! bail {
    ($($t:tt)*) => {
        return Err($crate::error::Error::Other(anyhow::anyhow!($($t)*)))
    };
}

/// [`bail!`] unless the condition holds, as `anyhow::ensure!` does.
macro_rules! ensure {
    ($cond:expr, $($t:tt)*) => {
        if !$cond {
            $crate::error::bail!($($t)*);
        }
    };
}

pub(crate) use {bail, ensure};
