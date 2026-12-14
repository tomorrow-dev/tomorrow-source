//! `tsrc`: workspaces for coding agents.

use std::ffi::OsString;
use std::io::{BufRead as _, BufReader};
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use tsrc_ws::{DEFAULT_WORK, Layer, Refresh, State, Summary, Workspace, check_name, is_name};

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

/// A workspace on the command line: a name (no `/`), under the state root of the repository, or a path.
const TARGET: &str = "NAME|PATH";

#[derive(Subcommand)]
enum Ws {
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
        /// Git dir of the repository (bare, or the `.git` of a clone); default: the repository of the current
        /// directory.
        #[arg(long)]
        repo: Option<PathBuf>,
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
    /// Keep a workspace mounted for processes outside it, until killed: prints the holder's pid, then the host path of
    /// the workspace (`/proc/<pid>/root/...`). A named workspace records its holder, so `exec` finds it by name.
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
    },
    /// Run a command as the real user inside a workspace that `tsrc ws hold` keeps mounted.
    Exec {
        /// The workspace's name, or the pid printed by `tsrc ws hold`.
        #[arg(value_name = "NAME|PID")]
        holder: String,
        #[command(flatten)]
        at: At,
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
    /// Delete a workspace and everything it wrote. Refused while it is held.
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
    Switch {
        #[arg(value_name = TARGET)]
        target: String,
        #[command(flatten)]
        at: At,
    },
}

/// Which repository a workspace name refers to.
#[derive(clap::Args)]
struct At {
    /// Git dir of the repository whose workspace names are used; default: the repository of the current directory.
    #[arg(long)]
    repo: Option<PathBuf>,
}

impl At {
    fn state(&self) -> Result<State> {
        match &self.repo {
            Some(r) => State::of(r),
            None => State::discover(&std::env::current_dir()?),
        }
    }

    /// The workspace `target` designates, and its name and state root when it has one.
    fn open(&self, target: &str) -> Result<(Workspace, Option<(State, String)>)> {
        if is_name(target) {
            let state = self.state()?;
            let dir = state.workspace_dir(target)?;
            ensure!(dir.is_dir(), "no workspace {target} in {}", state.root.display());
            return Ok((Workspace::open(dir, work()), Some((state, target.to_owned()))));
        }
        let ws = Workspace::open(target, work());
        let named = State::of_workspace(&ws).ok().and_then(|s| s.name_of(&ws).map(|n| (s, n)));
        Ok((ws, named))
    }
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

/// The build layers of `TSRC_LAYERS` and of `--layer`.
fn layers(extra: &[String]) -> Result<Vec<Layer>> {
    let mut all = Layer::parse_list(&std::env::var("TSRC_LAYERS").unwrap_or_default())?;
    for l in extra {
        all.extend(Layer::parse_list(l)?);
    }
    Ok(all)
}

/// Warn when a layer's warm build was made for other key files (lockfiles) than the workspace's base: the agent then
/// rebuilds what changed at its first build, silently.
fn warn_stale(ws: &Workspace, layers: &[Layer]) {
    let (Ok(repo), Ok(base)) = (ws.repo(), ws.base()) else { return };
    let Ok(fresh) = tsrc_ws::layer_freshness(&repo, &base, layers) else { return };
    for (l, f) in layers.iter().zip(fresh) {
        if f == Some(false) {
            eprintln!(
                "tsrc: warning: layer {} was warmed for other key files than {}: the first build rebuilds what \
                 changed; run `tsrc ws warm` on that commit for a fresh layer",
                l.dir.display(),
                &base[..base.len().min(12)]
            );
        }
    }
}

/// Start `tsrc ws hold` again in the background, without `--detach`, and return once it printed its pid and path.
fn hold_detached() -> Result<ExitCode> {
    let args: Vec<OsString> = std::env::args_os().skip(1).filter(|a| a != "--detach").collect();
    let mut child = Command::new(std::env::current_exe()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .context("start the holder")?;
    let mut out = BufReader::new(child.stdout.take().context("holder stdout")?);
    let mut lines = Vec::new();
    for _ in 0..2 {
        let mut line = String::new();
        if out.read_line(&mut line)? == 0 {
            let status = child.wait()?;
            bail!("the holder exited before mounting the workspace: {status}");
        }
        lines.push(line);
    }
    print!("{}", lines.concat());
    Ok(ExitCode::SUCCESS)
}

fn create(target: &str, rev: Option<String>, branch: Option<&str>, at: &At, snapshot: Option<PathBuf>) -> Result<()> {
    let state = at.state()?;
    let dir = if is_name(target) { state.workspace_dir(target)? } else { PathBuf::from(target) };
    let rev = match branch {
        Some(b) => {
            if let Some(user) = state.branch_user(b)? {
                bail!("branch {b} is already checked out in {user}");
            }
            match tsrc_ws::resolve(&state.repo, &format!("refs/heads/{b}")) {
                Ok(tip) => {
                    if let Some(r) = &rev {
                        let asked = tsrc_ws::resolve(&state.repo, r)?;
                        ensure!(asked == tip, "branch {b} exists at {tip}, not at {r}: drop the revision to resume it");
                    }
                    tip
                }
                Err(_) => rev.unwrap_or_else(|| "HEAD".into()),
            }
        }
        None => rev.unwrap_or_else(|| "HEAD".into()),
    };
    let sha = tsrc_ws::resolve(&state.repo, &rev)?;
    let snapshot = snapshot.unwrap_or_else(|| state.snapshot_dir(&sha));
    let ws = Workspace::create(&state.repo, &sha, &snapshot, &dir, &work())?;
    if let Some(b) = branch
        && let Err(e) = ws.attach_branch(b)
    {
        let _ = Command::new(std::env::current_exe()?).args(["ws", "destroy"]).arg(&ws.dir).status();
        return Err(e);
    }
    // Stat every file once inside the workspace, so `git status` starts from a clean, fast index.
    Command::new(std::env::current_exe()?)
        .args(["ws", "run"])
        .arg(&ws.dir)
        .args(["git", "update-index", "-q", "--refresh"])
        .stdout(Stdio::null())
        .status()
        .context("refresh the index")?;
    println!("{}", ws.dir.display());
    Ok(())
}

fn print_summary(s: &Summary, details: bool) {
    let name = s.name.clone().unwrap_or_else(|| s.dir.display().to_string());
    let branch = s.branch.clone().unwrap_or_else(|| format!("({})", &s.head[..s.head.len().min(12)]));
    let holder = s.holder.map_or_else(|| "-".to_owned(), |p| p.to_string());
    let layers: Vec<String> = s
        .layers
        .iter()
        .map(|l| {
            let state = match l.fresh {
                Some(true) => "fresh",
                Some(false) => "stale",
                None => "undeclared",
            };
            format!("{}:{state}", l.layer.dir.display())
        })
        .collect();
    let layers = if layers.is_empty() { "-".to_owned() } else { layers.join(",") };
    println!("{name:<20} {branch:<28} {:>5} {:>7} {holder:>8} {layers}", s.ahead, s.changed.len());
    if details {
        for p in &s.changed {
            println!("  {}", p.display());
        }
    }
}

const LIST_HEADER: &str = "NAME                 BRANCH                       AHEAD CHANGED   HOLDER LAYERS";

fn hold(target: &str, at: &At, extra: &[String], detach: bool) -> Result<ExitCode> {
    let all = layers(extra)?;
    let (ws, named) = at.open(target)?;
    if let Some((state, name)) = &named
        && let Some(pid) = state.holder(name)
    {
        bail!("workspace {name} is already held by process {pid}");
    }
    if detach {
        return hold_detached();
    }
    warn_stale(&ws, &all);
    let work = work();
    // The holder's lock on its file lives as long as this process, which `hold` never leaves.
    let mut _held = None;
    match ws.hold(&all, &fuse_binary()?, |pid| {
        if let Some((state, name)) = &named {
            match state.record_holder(name) {
                Ok(lock) => _held = Some(lock),
                Err(e) => {
                    eprintln!("tsrc: {e:#}");
                    std::process::exit(2);
                }
            }
        }
        println!("{pid}\n/proc/{pid}/root{}", work.display());
        let _ = std::io::Write::flush(&mut std::io::stdout());
    })? {}
}

fn exec(holder: &str, at: &At, cmd: &[OsString]) -> Result<ExitCode> {
    let pid = if let Ok(pid) = holder.parse::<u32>() {
        pid
    } else {
        check_name(holder)?;
        at.state()?
            .holder(holder)
            .with_context(|| format!("workspace {holder} is not held: start `tsrc ws hold {holder} --detach` first"))?
    };
    match tsrc_ws::exec(pid, &work(), cmd)? {}
}

fn list(at: &At, json: bool) -> Result<ExitCode> {
    let state = at.state()?;
    if !json {
        println!("{LIST_HEADER}");
    }
    for name in state.names()? {
        let ws = Workspace::open(state.workspace_dir(&name)?, work());
        let holder = state.holder(&name);
        let s = ws.summary(Some(name), holder)?;
        if json {
            println!("{}", s.to_json());
        } else {
            print_summary(&s, false);
        }
    }
    Ok(ExitCode::SUCCESS)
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
        Ws::Create { target, rev, branch, repo, snapshot } => {
            create(&target, rev, branch.as_deref(), &At { repo }, snapshot)?;
            Ok(ExitCode::SUCCESS)
        }
        Ws::Run { target, at, layers: extra, cpu, memory, cmd } => {
            if (cpu.is_some() || memory.is_some()) && std::env::var_os("TSRC_SCOPED").is_none() {
                return limited(cpu.as_deref(), memory.as_deref());
            }
            let all = layers(&extra)?;
            let (ws, _) = at.open(&target)?;
            warn_stale(&ws, &all);
            let code = ws.run(&all, &cmd, &fuse_binary()?)?;
            Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
        }
        Ws::Refresh { target, rev, at, snapshot } => {
            let (ws, _) = at.open(&target)?;
            let state = State::of(&ws.repo()?)?;
            let snapshot = match snapshot {
                Some(s) => s,
                None => state.snapshot_dir(&tsrc_ws::resolve(&state.repo, &rev)?),
            };
            let r = ws.refresh(&state.repo, &rev, &snapshot)?;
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
            let build = tsrc_ws::build_layers(&repo, &rev)?;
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
        Ws::Switch { target, at } => {
            at.open(&target)?.0.switch_to_fuse()?;
            Ok(ExitCode::SUCCESS)
        }
        Ws::Hold { target, at, layers, detach } => hold(&target, &at, &layers, detach),
        Ws::Exec { holder, at, cmd } => exec(&holder, &at, &cmd),
        Ws::List { at, json } => list(&at, json),
        Ws::Status { target, at, json } => {
            let (ws, named) = at.open(&target)?;
            let (name, holder) = match named {
                Some((state, name)) => (Some(name.clone()), state.holder(&name)),
                None => (None, None),
            };
            let s = ws.summary(name, holder)?;
            if json {
                println!("{}", s.to_json());
            } else {
                println!("{LIST_HEADER}");
                print_summary(&s, true);
            }
            Ok(ExitCode::SUCCESS)
        }
        Ws::Destroy { target, at } => {
            let (ws, named) = at.open(&target)?;
            if let Some((state, name)) = &named {
                state.forget_holder(name)?;
            }
            ws.destroy()?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
