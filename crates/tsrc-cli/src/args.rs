//! The command line.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tsrc", version, about = "Source control for fleets of coding agents")]
#[command(after_help = "Exit codes: the command's own for `ws run` and `ws exec` (128 + N when killed by signal N, \
                        127 when it does not exist), 1 when the agent must act (integrate, refresh), 2 for a usage \
                        error, 125 when tsrc itself fails.")]
pub struct Cli {
    /// Use this file instead of the repository's tsrc.toml, before the command: `tsrc --config f.toml ws ...`. Same as
    /// `TSRC_CONFIG`. Without either, a repository without tsrc.toml uses `~/.config/tsrc/<repo>.toml` if present.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Top,
}

#[derive(Subcommand)]
pub enum Top {
    /// Create, enter and delete agent workspaces.
    #[command(subcommand)]
    Ws(Ws),
    /// Integrate the current work: lock, rebase on the target branch, verify (tsrc.toml), move the target forward.
    /// Exits 1 when the agent must act (conflict, failing verification, target moved), with what to do.
    Integrate {
        /// Any directory of the checkout.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// The last entries of the operation log: one JSON object per `tsrc integrate`, shared by every checkout.
    Log {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// How many entries.
        #[arg(short, default_value_t = 20)]
        n: usize,
    },
}

/// A workspace on the command line: a name (no `/`), under the state root of the repository, or a path.
const TARGET: &str = "NAME|PATH";

#[derive(Subcommand)]
pub enum Ws {
    /// Create a workspace on a commit, over a shared snapshot extracted on first use. Prints its directory.
    Create {
        /// A name (`agent-1`), kept under the repository's state root, or a path (`./agent-1`, `/tmp/agent-1`).
        #[arg(value_name = TARGET)]
        target: String,
        /// Commit, branch or tag; default: `HEAD`, or the branch given with `--branch` when it exists.
        rev: Option<String>,
        /// Check out this branch: created on the commit if missing, resumed if it exists.
        #[arg(long)]
        branch: Option<String>,
        #[command(flatten)]
        at: At,
        /// Read-only snapshot of the commit, shared by every workspace on it; default: under the state root.
        #[arg(long)]
        snapshot: Option<PathBuf>,
    },
    /// Run a command in a workspace, mounted at the shared work path, as the real user.
    Run {
        #[arg(value_name = TARGET)]
        target: String,
        #[command(flatten)]
        at: At,
        /// Build layers `dir=/warm/base`, space-separated (the output of `tsrc ws warm`); repeatable. Added to those
        /// in `TSRC_LAYERS`.
        #[arg(long = "layer", value_name = "DIR=BASE")]
        layers: Vec<String>,
        /// CPU limit for everything the command starts, as systemd's `CPUQuota`: `200%` is two cores.
        #[arg(long)]
        cpu: Option<String>,
        /// Memory limit, as systemd's `MemoryMax`: `2G`. Above it the agent's processes are reclaimed or killed, not the
        /// machine's.
        #[arg(long)]
        memory: Option<String>,
        #[arg(trailing_var_arg = true, required = true, allow_hyphen_values = true)]
        cmd: Vec<OsString>,
    },
    /// Keep a workspace mounted for processes outside it, until stopped: prints the holder's pid, then the host path
    /// of the workspace (`/proc/<pid>/root/...`). A named workspace records its holder, so `exec` finds it by name.
    Hold {
        #[arg(value_name = TARGET)]
        target: String,
        #[command(flatten)]
        at: At,
        /// Build layers, as for `run`.
        #[arg(long = "layer", value_name = "DIR=BASE")]
        layers: Vec<String>,
        /// Return once the workspace is mounted, leaving the holder in the background.
        #[arg(long)]
        detach: bool,
        /// CPU budget of the workspace, shared by the holder and every `exec` into it, as systemd's `CPUQuota`.
        #[arg(long)]
        cpu: Option<String>,
        /// Memory budget of the workspace, shared like `--cpu`, as systemd's `MemoryMax`: `4G`.
        #[arg(long)]
        memory: Option<String>,
    },
    /// Stop the holder of a named workspace, and wait until it is gone.
    Stop {
        /// The workspace's name.
        name: String,
        #[command(flatten)]
        at: At,
    },
    /// Run a command as the real user inside a workspace that `tsrc ws hold` keeps mounted, within the workspace's
    /// budget, with the `[env]` of its tsrc.toml. Heavy commands first wait for admission (`[admission]`).
    Exec {
        /// The workspace's name, or the pid printed by `tsrc ws hold`.
        #[arg(value_name = "NAME|PID")]
        holder: String,
        #[command(flatten)]
        at: At,
        /// Wait for a slot and for free memory first, as for the `[admission] heavy` commands of tsrc.toml.
        #[arg(long)]
        heavy: bool,
        #[arg(trailing_var_arg = true, required = true, allow_hyphen_values = true)]
        cmd: Vec<OsString>,
    },
    /// The named workspaces of the repository: branch, commits ahead of the base, changed files, holder, layers.
    List {
        #[command(flatten)]
        at: At,
        /// One JSON object per line, with every changed path.
        #[arg(long)]
        json: bool,
    },
    /// One workspace, with its changed paths.
    Status {
        #[arg(value_name = TARGET)]
        target: String,
        #[command(flatten)]
        at: At,
        /// One JSON object, as a line of `list --json`.
        #[arg(long)]
        json: bool,
    },
    /// Delete a workspace and everything it wrote. Refused while it is in use.
    Destroy {
        #[arg(value_name = TARGET)]
        target: String,
        #[command(flatten)]
        at: At,
    },
    /// Move a workspace onto a newer commit when it touched none of the files that changed; next run sees it.
    /// Exits 1 when the base stays (overlap, or the agent has commits and should integrate instead).
    Refresh {
        #[arg(value_name = TARGET)]
        target: String,
        /// The newer commit, branch or tag.
        rev: String,
        #[command(flatten)]
        at: At,
        /// Snapshot of the newer commit; default: under the state root.
        #[arg(long)]
        snapshot: Option<PathBuf>,
    },
    /// Warm the build layers of the repository's configuration at `rev` (default `HEAD`), reusing those whose key
    /// files did not change. Prints them in the `TSRC_LAYERS` format, for `run` and `hold`.
    Warm {
        /// Commit, branch or tag.
        rev: Option<String>,
        #[command(flatten)]
        at: At,
        /// Where warm builds are kept; default: `warm/` under the state root.
        #[arg(long)]
        cache: Option<PathBuf>,
        /// Snapshot of the commit; default: under the state root.
        #[arg(long)]
        snapshot: Option<PathBuf>,
    },
    /// Clean the repository's state root (snapshots no workspace uses, leftovers of interrupted creations, files of
    /// dead holders) and its warm builds: leftovers of interrupted warm builds, and all but the most recently used.
    Gc {
        #[command(flatten)]
        at: At,
        /// Another warm-build cache to clean the same way.
        #[arg(long)]
        cache: Option<PathBuf>,
        /// Warm builds to keep per cache.
        #[arg(long, default_value_t = 4)]
        keep: usize,
    },
    /// Move a workspace from overlayfs to FUSE (experimental), keeping its changes, so directories from the base can
    /// be renamed.
    Switch {
        #[arg(value_name = TARGET)]
        target: String,
        #[command(flatten)]
        at: At,
    },
}

/// Which repository a workspace name refers to.
#[derive(clap::Args)]
pub struct At {
    /// Git dir of the repository whose workspace names are used; default: the repository of the current directory.
    #[arg(long)]
    pub repo: Option<PathBuf>,
}
