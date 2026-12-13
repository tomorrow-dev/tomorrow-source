//! `tsrc`: workspaces for coding agents.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tsrc_ws::{DEFAULT_WORK, Layer, Refresh, Workspace};

#[derive(Parser)]
#[command(name = "tsrc", version, about = "Source control for fleets of coding agents")]
struct Cli {
    #[command(subcommand)]
    command: Top,
}

#[derive(Subcommand)]
enum Top {
    /// Create, enter and delete agent workspaces.
    #[command(subcommand)]
    Ws(Ws),
    /// Integrate the current work: lock, rebase on the target branch, verify (tsrc.toml), move the target forward.
    /// Exits 1 when the agent must act (conflict, failing verification), with what to do.
    /// The last entries of the operation log: one JSON object per `tsrc integrate`, shared by every checkout.
    Log {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// How many entries.
        #[arg(short, default_value_t = 20)]
        n: usize,
    },
    Integrate {
        /// Any directory of the checkout.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
}

#[derive(Subcommand)]
enum Ws {
    /// Create a workspace on a commit, over a shared snapshot extracted on first use.
    Create {
        /// Git dir of the repository (bare, or the `.git` of a clone).
        repo: PathBuf,
        /// Commit, branch or tag.
        rev: String,
        /// Read-only snapshot of the commit, shared by every workspace on it.
        snapshot: PathBuf,
        /// The new workspace directory.
        dir: PathBuf,
    },
    /// Run a command in a workspace, mounted at the shared work path, as the real user.
    Run {
        dir: PathBuf,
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
    /// Keep a workspace mounted for processes outside it, until killed: prints the holder's pid, then the host path of
    /// the workspace (`/proc/<pid>/root/...`). Run it in the background.
    Hold {
        dir: PathBuf,
        /// Build layers, as for `run`.
        #[arg(long = "layer", value_name = "DIR=BASE")]
        layers: Vec<String>,
    },
    /// Run a command as the real user inside a workspace that `tsrc ws hold` keeps mounted.
    Exec {
        /// The pid printed by `tsrc ws hold`.
        holder: u32,
        #[arg(trailing_var_arg = true, required = true, allow_hyphen_values = true)]
        cmd: Vec<OsString>,
    },
    /// Delete a workspace and everything it wrote.
    Destroy { dir: PathBuf },
    /// Move a workspace onto a newer commit when it touched none of the files that changed; next run sees it.
    /// Exits 1 when the base stays (overlap, or the agent has commits and should integrate instead).
    Refresh { dir: PathBuf, repo: PathBuf, rev: String, snapshot: PathBuf },
    /// Warm the build layers declared in the repository's tsrc.toml at `rev`, reusing those whose key files did not
    /// change. Prints them in the `TSRC_LAYERS` format, for `tsrc ws run`.
    Warm { repo: PathBuf, rev: String, snapshot: PathBuf, cache: PathBuf },
    /// Clean a warm-build cache: leftovers of interrupted warm builds, and all but the most recently used builds.
    Gc {
        cache: PathBuf,
        /// Warm builds to keep.
        #[arg(long, default_value_t = 4)]
        keep: usize,
    },
    /// Move a workspace from overlayfs to FUSE, keeping its changes, so directories from the base can be renamed.
    Switch { dir: PathBuf },
}

fn work() -> PathBuf {
    std::env::var_os("TSRC_WORK").map_or_else(|| DEFAULT_WORK.into(), PathBuf::from)
}

/// Run this same `tsrc` invocation again in its own cgroup, a transient systemd user scope with the limits: no root,
/// and the limits cover every process the agent starts.
fn limited(cpu: Option<&str>, memory: Option<&str>) -> Result<ExitCode> {
    let mut cmd = Command::new("systemd-run");
    cmd.args(["--user", "--scope", "--quiet", "--collect"]).env("TSRC_SCOPED", "1");
    if let Some(c) = cpu {
        cmd.arg("-p").arg(format!("CPUQuota={c}"));
    }
    if let Some(m) = memory {
        cmd.arg("-p").arg(format!("MemoryMax={m}")).arg("-p").arg("MemorySwapMax=0");
    }
    let status = cmd.arg("--").arg(std::env::current_exe()?).args(std::env::args_os().skip(1)).status()?;
    Ok(ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1)))
}

/// The FUSE server: `TSRC_FS`, or `tsrc-fs` next to the `tsrc` binary.
fn fuse_binary() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("TSRC_FS") {
        return Ok(p.into());
    }
    Ok(std::env::current_exe()?.with_file_name("tsrc-fs"))
}

/// The build layers of `rev`: those of its `tsrc.toml`, or, without one, those guessed from its lockfiles.
fn build_layers(repo: &Path, rev: &str) -> Result<tsrc_config::Build> {
    let git = |args: &[&str]| Command::new("git").arg("--git-dir").arg(repo).args(args).stderr(Stdio::null()).output();
    let text = git(&["show", &format!("{rev}:tsrc.toml")]).context("read tsrc.toml")?;
    if text.status.success() {
        return Ok(tsrc_config::Config::parse(&String::from_utf8_lossy(&text.stdout))?.build);
    }
    Ok(tsrc_config::Build::detect(|f| {
        git(&["cat-file", "-e", &format!("{rev}:{f}")]).is_ok_and(|o| o.status.success())
    }))
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tsrc: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let ws = match cli.command {
        Top::Ws(ws) => ws,
        Top::Log { dir, n } => {
            for line in tsrc_integrate::read_log(&dir, n)? {
                println!("{line}");
            }
            return Ok(ExitCode::SUCCESS);
        }
        Top::Integrate { dir } => {
            let outcome = tsrc_integrate::integrate(&dir)?;
            println!("{outcome}");
            return Ok(if outcome.is_integrated() { ExitCode::SUCCESS } else { ExitCode::from(1) });
        }
    };
    match ws {
        Ws::Create { repo, rev, snapshot, dir } => {
            let ws = Workspace::create(&repo, &rev, &snapshot, &dir, &work())?;
            // Stat every file once inside the workspace, so `git status` starts from a clean, fast index.
            let exe = std::env::current_exe()?;
            Command::new(exe)
                .args(["ws", "run"])
                .arg(&ws.dir)
                .args(["git", "update-index", "-q", "--refresh"])
                .stdout(Stdio::null())
                .status()
                .context("refresh the index")?;
            println!("{}", ws.dir.display());
            Ok(ExitCode::SUCCESS)
        }
        Ws::Run { dir, layers, cpu, memory, cmd } => {
            if (cpu.is_some() || memory.is_some()) && std::env::var_os("TSRC_SCOPED").is_none() {
                return limited(cpu.as_deref(), memory.as_deref());
            }
            let mut all = Layer::parse_list(&std::env::var("TSRC_LAYERS").unwrap_or_default())?;
            for l in &layers {
                all.extend(Layer::parse_list(l)?);
            }
            let code = Workspace::open(dir, work()).run(&all, &cmd, &fuse_binary()?)?;
            Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
        }
        Ws::Refresh { dir, repo, rev, snapshot } => {
            let r = Workspace::open(dir, work()).refresh(&repo, &rev, &snapshot)?;
            let moved = matches!(r, Refresh::Moved { .. } | Refresh::UpToDate);
            match r {
                Refresh::Moved { from, to } => println!("MOVED {from} -> {to}"),
                Refresh::UpToDate => println!("UP TO DATE"),
                Refresh::HasCommits => println!("KEPT: the workspace has commits; integrate them instead"),
                Refresh::Overlap { paths } => println!("KEPT: changed on both sides: {}", paths.join(", ")),
            }
            Ok(if moved { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Ws::Warm { repo, rev, snapshot, cache } => {
            let build = build_layers(&repo, &rev)?;
            let exe = std::env::current_exe()?;
            let mut layers = Vec::new();
            for l in &build.layer {
                let dir = tsrc_ws::warm(&repo, &rev, &snapshot, l, &cache, &exe)?;
                layers.push(format!("{}={}", l.dir, dir.display()));
            }
            println!("{}", layers.join(" "));
            Ok(ExitCode::SUCCESS)
        }
        Ws::Gc { cache, keep } => {
            for p in tsrc_ws::gc(&cache, keep)? {
                println!("removed {}", p.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        Ws::Switch { dir } => {
            Workspace::open(dir, work()).switch_to_fuse()?;
            Ok(ExitCode::SUCCESS)
        }
        Ws::Hold { dir, layers } => {
            let mut all = Layer::parse_list(&std::env::var("TSRC_LAYERS").unwrap_or_default())?;
            for l in &layers {
                all.extend(Layer::parse_list(l)?);
            }
            let work = work();
            match Workspace::open(dir, work.clone()).hold(&all, &fuse_binary()?, |pid| {
                println!("{pid}\n/proc/{pid}/root{}", work.display());
                let _ = std::io::Write::flush(&mut std::io::stdout());
            })? {}
        }
        Ws::Exec { holder, cmd } => match tsrc_ws::exec(holder, &work(), &cmd)? {},
        Ws::Destroy { dir } => {
            Workspace::open(dir, work()).destroy()?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
