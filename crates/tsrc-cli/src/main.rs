//! `tsrc`: workspaces for coding agents.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use tsrc_ws::{DEFAULT_WORK, Layer, Refresh, State, Summary, Workspace, check_name, is_name};

#[derive(Parser)]
#[command(name = "tsrc", version, about = "Source control for fleets of coding agents")]
struct Cli {
    /// Use this file instead of the repository's tsrc.toml, before the command: `tsrc --config f.toml ws ...`. Same as
    /// `TSRC_CONFIG`. Without either, a repository without tsrc.toml uses `~/.config/tsrc/<repo>.toml` if present.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Top,
}

#[derive(Subcommand)]
enum Top {
    /// Create, enter and delete agent workspaces.
    #[command(subcommand)]
    Ws(Ws),
    /// The last entries of the operation log: one JSON object per `tsrc integrate`, shared by every checkout.
    Log {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// How many entries.
        #[arg(short, default_value_t = 20)]
        n: usize,
    },
    /// Integrate the current work: lock, rebase on the target branch, verify (tsrc.toml), move the target forward.
    /// Exits 1 when the agent must act (conflict, failing verification), with what to do.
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
        /// CPU budget of the workspace, shared by the holder and every `exec` into it, as systemd's `CPUQuota`.
        #[arg(long)]
        cpu: Option<String>,
        /// Memory budget of the workspace, shared like `--cpu`, as systemd's `MemoryMax`: `4G`.
        #[arg(long)]
        memory: Option<String>,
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
    /// Clean the repository's state root: snapshots no workspace uses, leftovers of interrupted creations, files of
    /// dead holders. With a warm-build cache, clean it too: leftovers of interrupted warm builds, and all but the most
    /// recently used builds.
    Gc {
        /// A warm-build cache to clean as well.
        cache: Option<PathBuf>,
        #[command(flatten)]
        at: At,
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
            let ws = Workspace::open(dir, work());
            ws.check()?;
            return Ok((ws, Some((state, target.to_owned()))));
        }
        let ws = Workspace::open(target, work());
        ws.check()?;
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
    if is_name(target) {
        state.allocate_index(target)?;
    } else {
        state.register_path(&ws.dir)?;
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

fn summary_text(s: &Summary, details: bool) -> String {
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
    let mut text = format!("{name:<20} {branch:<28} {:>5} {:>7} {holder:>8} {layers}", s.ahead, s.changed.len());
    if details {
        for p in &s.changed {
            let _ = write!(text, "\n  {}", p.display());
        }
    }
    text
}

const LIST_HEADER: &str = "NAME                 BRANCH                       AHEAD CHANGED   HOLDER LAYERS";

fn hold(
    target: &str,
    at: &At,
    extra: &[String],
    detach: bool,
    cpu: Option<&str>,
    memory: Option<&str>,
) -> Result<ExitCode> {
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
    if (cpu.is_some() || memory.is_some()) && std::env::var_os("TSRC_SCOPED").is_none() {
        let slice = budget_slice(&ws, named.as_ref().map(|(_, n)| n.as_str()), cpu, memory)?;
        let args: Vec<OsString> = std::env::args_os().skip(1).collect();
        return in_scope(&slice, &args);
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

fn exec(holder: &str, at: &At, heavy: bool, cmd: &[OsString]) -> Result<ExitCode> {
    let pid = if let Ok(pid) = holder.parse::<u32>() {
        pid
    } else {
        check_name(holder)?;
        at.state()?
            .holder(holder)
            .with_context(|| format!("workspace {holder} is not held: start `tsrc ws hold {holder} --detach` first"))?
    };
    let work = work();
    let ws = tsrc_ws::holder_workspace(pid, &work)?;
    // This same command again, by pid, once admitted or inside the budget.
    let again: Vec<OsString> = ["ws".into(), "exec".into(), pid.to_string().into(), "--".into()]
        .into_iter()
        .chain(cmd.iter().cloned())
        .collect();
    if std::env::var_os("TSRC_ADMITTED").is_none() {
        let config = ws.config()?;
        let line = cmd.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ");
        if heavy || config.admission.is_heavy(&line) {
            let _slot = tsrc_ws::admission::admit(&config.admission)?;
            let status = Command::new(std::env::current_exe()?).args(&again).env("TSRC_ADMITTED", "1").status()?;
            return Ok(exit_code(status));
        }
    }
    if std::env::var_os("TSRC_SCOPED").is_none()
        && let Some(slice) = budget_of(pid)
    {
        return in_scope(&slice, &again);
    }
    let named = State::of_workspace(&ws).ok().and_then(|s| s.name_of(&ws));
    let env = ws.env(named.as_deref())?;
    match tsrc_ws::exec_env(pid, &work, cmd, &env)? {}
}

/// The systemd slice that carries a workspace's budget: every scope in it shares its limits. One per workspace
/// directory; `-` is escaped, since it separates nested slices in unit names.
fn budget_slice(ws: &Workspace, name: Option<&str>, cpu: Option<&str>, memory: Option<&str>) -> Result<String> {
    use std::hash::{Hash, Hasher};
    let dir = std::fs::canonicalize(&ws.dir)?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut h);
    let label = name.map_or_else(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned(), str::to_owned);
    let label: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' }).collect();
    let slice = format!("tsrc_{label}_{:08x}.slice", h.finish() & 0xffff_ffff);
    let mut set = Command::new("systemctl");
    set.args(["--user", "set-property", "--runtime", &slice]);
    if let Some(c) = cpu {
        set.arg(format!("CPUQuota={c}"));
    }
    if let Some(m) = memory {
        set.arg(format!("MemoryMax={m}")).arg("MemorySwapMax=0");
    }
    ensure!(set.status().context("systemctl --user")?.success(), "systemctl --user set-property {slice} failed");
    Ok(slice)
}

/// The budget slice of process `pid`, if it runs in one.
fn budget_of(pid: u32) -> Option<String> {
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    path.split('/')
        .find(|c| c.starts_with("tsrc_") && Path::new(c).extension().is_some_and(|e| e == "slice"))
        .map(str::to_owned)
}

/// Run `tsrc <args>` in a new systemd user scope inside `slice`, and exit with its code.
fn in_scope(slice: &str, args: &[OsString]) -> Result<ExitCode> {
    let status = Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect", &format!("--slice={slice}"), "--"])
        .arg(std::env::current_exe()?)
        .args(args)
        .env("TSRC_SCOPED", "1")
        .env("TSRC_ADMITTED", "1")
        .status()
        .context("systemd-run --user")?;
    Ok(exit_code(status))
}

fn exit_code(status: std::process::ExitStatus) -> ExitCode {
    ExitCode::from(u8::try_from(status.code().unwrap_or(1)).unwrap_or(1))
}

fn list(at: &At, json: bool) -> Result<ExitCode> {
    let state = at.state()?;
    let mut out = std::io::stdout().lock();
    let mut lines = Vec::new();
    if !json {
        lines.push(LIST_HEADER.to_owned());
    }
    for name in state.names()? {
        let ws = Workspace::open(state.workspace_dir(&name)?, work());
        let holder = state.holder(&name);
        let s = ws.summary(Some(name), holder)?;
        lines.push(if json { s.to_json() } else { summary_text(&s, false) });
    }
    for line in lines {
        // A reader that stops early (`| head`) is not an error.
        if writeln!(out, "{line}").is_err() {
            break;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Run this `tsrc` again without `--config`, with `TSRC_CONFIG` naming the file: every `tsrc` it starts sees it too.
fn with_config(file: &Path) -> Result<ExitCode> {
    let file = std::fs::canonicalize(file).with_context(|| format!("--config {}", file.display()))?;
    let mut args = std::env::args_os().skip(1);
    let first = args.next().unwrap_or_default();
    // `--config` comes before the command: as `--config FILE` or `--config=FILE`.
    if first == "--config" {
        args.next();
    }
    let err = Command::new(std::env::current_exe()?).args(args).env("TSRC_CONFIG", file).exec();
    Err(err).context("run tsrc again with TSRC_CONFIG")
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
    if let Some(file) = &cli.config {
        return with_config(file);
    }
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
    ws_command(ws)
}

fn ws_command(ws: Ws) -> Result<ExitCode> {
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
            let (ws, named) = at.open(&target)?;
            warn_stale(&ws, &all);
            let env = ws.env(named.as_ref().map(|(_, n)| n.as_str()))?;
            let code = ws.run_env(&all, &cmd, &fuse_binary()?, &env)?;
            Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
        }
        Ws::Refresh { target, rev, at, snapshot } => {
            let (ws, _) = at.open(&target)?;
            let state = State::of(&ws.repo()?)?;
            // Resolved once: the snapshot is named after the commit it holds, even if `rev` moves meanwhile.
            let sha = tsrc_ws::resolve(&state.repo, &rev)?;
            let snapshot = snapshot.unwrap_or_else(|| state.snapshot_dir(&sha));
            let r = ws.refresh(&state.repo, &sha, &snapshot)?;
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
        Ws::Gc { cache, at, keep } => {
            // Outside a repository, with only a cache to clean, there is no state root to clean.
            let state = if at.repo.is_none() && cache.is_some() { at.state().ok() } else { Some(at.state()?) };
            let mut removed = state.map(|s| s.gc()).transpose()?.unwrap_or_default();
            if let Some(cache) = cache {
                removed.extend(tsrc_ws::gc(&cache, keep)?);
            }
            for p in removed {
                println!("removed {}", p.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        Ws::Switch { target, at } => {
            at.open(&target)?.0.switch_to_fuse()?;
            Ok(ExitCode::SUCCESS)
        }
        Ws::Hold { target, at, layers, detach, cpu, memory } => {
            hold(&target, &at, &layers, detach, cpu.as_deref(), memory.as_deref())
        }
        Ws::Exec { holder, at, heavy, cmd } => exec(&holder, &at, heavy, &cmd),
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
                println!("{}", summary_text(&s, true));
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
