//! `tsrc ws`: the workspace commands.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, bail, ensure};
use tsrc_ws::admission::Wait;
use tsrc_ws::{DEFAULT_WORK, Layer, Refresh, State, Summary, Target, Workspace, check_name};

use crate::args::{At, Ws};
use crate::{budget, exit_code, explicit_config};

/// Run one `tsrc ws` command.
pub fn command(ws: Ws) -> Result<ExitCode> {
    match ws {
        Ws::Create { target, rev, branch, at, snapshot } => {
            create(&target, rev.as_deref(), branch.as_deref(), &at, snapshot.as_deref())
        }
        Ws::Run { target, at, layers, cpu, memory, cmd } => {
            if (cpu.is_some() || memory.is_some()) && !budget::scoped() {
                return budget::run_limited(cpu.as_deref(), memory.as_deref());
            }
            run(&target, &at, &layers, &cmd)
        }
        Ws::Hold { target, at, layers, detach, cpu, memory } => {
            hold(&target, &at, &layers, detach, cpu.as_deref(), memory.as_deref())
        }
        Ws::Stop { name, at } => stop(&name, &at),
        Ws::Exec { holder, at, heavy, cmd } => exec(&holder, &at, heavy, &cmd),
        Ws::List { at, json } => list(&at, json),
        Ws::Status { target, at, json } => status(&target, &at, json),
        Ws::Destroy { target, at } => {
            if is_name(&target) {
                // What a crash in `destroy` left: not a whole workspace any more, but still under the state root.
                let state = at.state()?;
                let dir = state.workspace_dir(&target)?;
                if dir.is_dir() && Workspace::open(&dir, work()).check().is_err() {
                    state.remove_broken(&target)?;
                    return Ok(ExitCode::SUCCESS);
                }
            }
            let (ws, named) = at.open(&target)?;
            if let Some((state, name)) = &named {
                state.forget_holder(name)?;
            }
            ws.destroy()?;
            Ok(ExitCode::SUCCESS)
        }
        Ws::Refresh { target, rev, at, snapshot } => refresh(&target, &rev, &at, snapshot),
        Ws::Warm { rev, at, cache, snapshot } => warm(rev.as_deref().unwrap_or("HEAD"), &at, cache, snapshot),
        Ws::Gc { at, cache, keep } => gc(&at, cache.as_deref(), keep),
        Ws::Switch { target, at } => {
            at.open(&target)?.0.switch_to_fuse()?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

impl At {
    /// The state root of the repository: `--repo`, else the repository of the current directory.
    fn state(&self) -> Result<State> {
        Ok(match &self.repo {
            Some(r) => State::of(r)?,
            None => State::discover(&std::env::current_dir()?)?,
        })
    }

    /// The workspace `target` designates, and its name and state root when it has one.
    fn open(&self, target: &str) -> Result<(Workspace, Option<(State, String)>)> {
        if is_name(target) {
            let state = self.state()?;
            let dir = state.workspace_dir(target)?;
            ensure!(dir.is_dir(), "no workspace {target} in {}", state.root().display());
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

/// Whether a command-line argument names a workspace rather than giving its path: a path has a `/`.
fn is_name(arg: &str) -> bool {
    !arg.contains('/')
}

/// Where workspaces are mounted: `TSRC_WORK`, else [`DEFAULT_WORK`].
fn work() -> PathBuf {
    std::env::var_os("TSRC_WORK").map_or_else(|| DEFAULT_WORK.into(), PathBuf::from)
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

fn create(target: &str, rev: Option<&str>, branch: Option<&str>, at: &At, snapshot: Option<&Path>) -> Result<ExitCode> {
    let state = at.state()?;
    let target = if is_name(target) { Target::Name(target.to_owned()) } else { Target::Path(target.into()) };
    let ws = state.create(&target, rev, branch, snapshot, &work())?;
    // Stat every file once inside the workspace, so `git status` starts from a clean, fast index.
    let refreshed = ws
        .command(&[], &["git", "update-index", "-q", "--refresh"], &fuse_binary()?, &[])
        .stdout(Stdio::null())
        .status()
        .context("refresh the index")?;
    if !refreshed.success() {
        // Leaves nothing behind: a retry must not trip on this workspace or its branch.
        let _ = ws.destroy_command().status();
        bail!("could not refresh the new workspace's index: {refreshed}");
    }
    println!("{}", ws.dir().display());
    Ok(ExitCode::SUCCESS)
}

fn run(target: &str, at: &At, extra: &[String], cmd: &[OsString]) -> Result<ExitCode> {
    let all = layers(extra)?;
    let (ws, named) = at.open(target)?;
    warn_stale(&ws, &all);
    let env = ws.env(named.as_ref().map(|(_, n)| n.as_str()), explicit_config().as_deref())?;
    let code = ws.run(&all, cmd, &fuse_binary()?, &env)?;
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(crate::TOOL_ERROR)))
}

/// Warn when a layer's warm build was made for other key files (lockfiles) than the workspace's base: the agent then
/// rebuilds what changed at its first build, silently.
fn warn_stale(ws: &Workspace, layers: &[Layer]) {
    let (Ok(repo), Ok(base)) = (ws.repo(), ws.base()) else { return };
    let Ok(fresh) = tsrc_ws::layer_freshness(&repo, &base, layers, explicit_config().as_deref()) else { return };
    for (l, f) in layers.iter().zip(fresh) {
        if f == Some(false) {
            eprintln!(
                "tsrc: warning: layer {} was warmed for other key files than {}: the first build rebuilds what \
                 changed; run `tsrc ws warm` on that commit for a fresh layer",
                l.dir().display(),
                &base[..base.len().min(12)]
            );
        }
    }
}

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
        && state.is_held(name)
    {
        bail!("workspace {name} is already held");
    }
    if detach {
        return hold_detached(&ws);
    }
    if (cpu.is_some() || memory.is_some()) && !budget::scoped() {
        let slice = budget::slice(&ws, named.as_ref().map(|(_, n)| n.as_str()), cpu, memory)?;
        let args: Vec<OsString> = std::env::args_os().skip(1).collect();
        return budget::in_slice(&slice, &args);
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
                    std::process::exit(i32::from(crate::TOOL_ERROR));
                }
            }
        }
        println!("{pid}\n/proc/{pid}/root{}", work.display());
        let _ = std::io::stdout().flush();
    })? {}
}

/// Start `tsrc ws hold` again in the background, without `--detach`, and return once it printed its pid and path.
/// The holder keeps none of the caller's descriptors, so a caller that reads this command's output to the end (as
/// `Command::output` does) is not kept waiting by it; its messages go to `holder.log` in the workspace.
fn hold_detached(ws: &Workspace) -> Result<ExitCode> {
    let log_path = ws.dir().join("holder.log");
    let log = std::fs::File::create(&log_path).context("create holder.log")?;
    let args: Vec<OsString> = std::env::args_os().skip(1).filter(|a| a != "--detach").collect();
    let mut child = Command::new(std::env::current_exe()?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(log)
        .process_group(0)
        .spawn()
        .context("start the holder")?;
    let mut out = BufReader::new(child.stdout.take().context("holder stdout")?);
    let mut lines = Vec::new();
    for _ in 0..2 {
        let mut line = String::new();
        if out.read_line(&mut line)? == 0 {
            let status = child.wait()?;
            let said = std::fs::read_to_string(&log_path).unwrap_or_default();
            bail!("the holder exited before mounting the workspace ({status}): {}", said.trim());
        }
        lines.push(line);
    }
    // Warnings the holder printed before it was ready (a stale layer) belong to this command's caller.
    eprint!("{}", std::fs::read_to_string(&log_path).unwrap_or_default());
    print!("{}", lines.concat());
    Ok(ExitCode::SUCCESS)
}

fn stop(name: &str, at: &At) -> Result<ExitCode> {
    check_name(name)?;
    let state = at.state()?;
    let Some(pid) = state.holder(name) else {
        bail!("workspace {name} is not held");
    };
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid)?);
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).context("stop the holder")?;
    for _ in 0..100 {
        if !state.is_held(name) {
            return Ok(ExitCode::SUCCESS);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).context("kill the holder")?;
    for _ in 0..50 {
        if !state.is_held(name) {
            return Ok(ExitCode::SUCCESS);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    bail!("the holder of {name} did not stop")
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
    let explicit = explicit_config();
    // This same command again, by pid, once admitted or inside the budget.
    let again: Vec<OsString> = ["ws".into(), "exec".into(), pid.to_string().into(), "--".into()]
        .into_iter()
        .chain(cmd.iter().cloned())
        .collect();
    if std::env::var_os("TSRC_ADMITTED").is_none() {
        let config = ws.config(explicit.as_deref())?;
        let line = cmd.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ");
        if heavy || config.admission.is_heavy(&line) {
            let _slot = tsrc_ws::admission::admit(&config.admission, |wait| match wait {
                Wait::Slot { slots } => eprintln!("tsrc: heavy command waiting for one of {slots} slots"),
                Wait::Memory { bytes } => {
                    eprintln!("tsrc: heavy command waiting for {} MB of available memory", bytes >> 20);
                }
                _ => {}
            })?;
            let status = Command::new(std::env::current_exe()?).args(&again).env("TSRC_ADMITTED", "1").status()?;
            return Ok(exit_code(status));
        }
    }
    if !budget::scoped()
        && let Some(slice) = budget::slice_of(pid)
    {
        return budget::in_slice(&slice, &again);
    }
    let named = State::of_workspace(&ws).ok().and_then(|s| s.name_of(&ws));
    let env = ws.env(named.as_deref(), explicit.as_deref())?;
    match tsrc_ws::exec(pid, &work, cmd, &env)? {}
}

const LIST_HEADER: &str = "NAME                 BRANCH                       AHEAD CHANGED   HOLDER LAYERS";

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
            format!("{}:{state}", l.layer.dir().display())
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

fn list(at: &At, json: bool) -> Result<ExitCode> {
    let state = at.state()?;
    let explicit = explicit_config();
    let mut lines = Vec::new();
    if !json {
        lines.push(LIST_HEADER.to_owned());
    }
    for name in state.names()? {
        let ws = Workspace::open(state.workspace_dir(&name)?, work());
        let holder = state.holder(&name);
        // One broken entry (a crash in `destroy`, an invalid tsrc.toml) is reported, not fatal to the listing.
        match ws.summary(Some(name.clone()), holder, explicit.as_deref()) {
            Ok(s) => lines.push(if json { s.to_json() } else { summary_text(&s, false) }),
            Err(e) if json => lines.push(serde_json::json!({"name": name, "error": format!("{e:#}")}).to_string()),
            Err(e) => lines.push(format!("{name:<20} BROKEN: {e:#} (tsrc ws destroy {name})")),
        }
    }
    let mut out = std::io::stdout().lock();
    for line in lines {
        // A reader that stops early (`| head`) is not an error.
        if writeln!(out, "{line}").is_err() {
            break;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn status(target: &str, at: &At, json: bool) -> Result<ExitCode> {
    let (ws, named) = at.open(target)?;
    let (name, holder) = match named {
        Some((state, name)) => (Some(name.clone()), state.holder(&name)),
        None => (None, None),
    };
    let s = ws.summary(name, holder, explicit_config().as_deref())?;
    if json {
        println!("{}", s.to_json());
    } else {
        println!("{LIST_HEADER}\n{}", summary_text(&s, true));
    }
    Ok(ExitCode::SUCCESS)
}

fn refresh(target: &str, rev: &str, at: &At, snapshot: Option<PathBuf>) -> Result<ExitCode> {
    let (ws, _) = at.open(target)?;
    let state = State::of(&ws.repo()?)?;
    let r = match snapshot {
        Some(s) => ws.refresh(state.repo(), &tsrc_ws::resolve_commit(state.repo(), rev)?, &s)?,
        None => state.refresh(&ws, rev)?,
    };
    let moved = matches!(r, Refresh::Moved { .. } | Refresh::UpToDate);
    match r {
        Refresh::Moved { from, to } => println!("MOVED {from} -> {to}"),
        Refresh::UpToDate => println!("UP TO DATE"),
        Refresh::HasCommits => println!("KEPT: the workspace has commits; integrate them instead"),
        Refresh::Overlap { paths } => println!("KEPT: changed on both sides: {}", paths.join(", ")),
        _ => {}
    }
    Ok(if moved { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

fn warm(rev: &str, at: &At, cache: Option<PathBuf>, snapshot: Option<PathBuf>) -> Result<ExitCode> {
    let state = at.state()?;
    let repo = state.repo();
    let sha = tsrc_ws::resolve_commit(repo, rev)?;
    let snapshot = snapshot.unwrap_or_else(|| state.snapshot_dir(&sha));
    let cache = cache.unwrap_or_else(|| state.warm_dir());
    let explicit = explicit_config();
    let mut layers = Vec::new();
    for l in &tsrc_ws::build_layers(repo, &sha, explicit.as_deref())?.layer {
        let dir = tsrc_ws::warm(repo, &sha, &snapshot, l, &cache, explicit.as_deref())?;
        layers.push(format!("{}={}", l.dir, dir.display()));
    }
    println!("{}", layers.join(" "));
    Ok(ExitCode::SUCCESS)
}

fn gc(at: &At, cache: Option<&Path>, keep: usize) -> Result<ExitCode> {
    // Outside a repository, with only a cache to clean, there is no state root to clean.
    let state = if at.repo.is_none() && cache.is_some() { at.state().ok() } else { Some(at.state()?) };
    let mut caches: Vec<PathBuf> = cache.map(Path::to_path_buf).into_iter().collect();
    // Warm builds mounted under a live workspace stay, however old.
    let mut in_use = Vec::new();
    if let Some(s) = &state {
        caches.push(s.warm_dir());
        in_use = s.warm_builds_in_use()?;
    }
    let mut removed = state.map(|s| s.gc()).transpose()?.unwrap_or_default();
    for c in caches.iter().filter(|c| c.is_dir()) {
        removed.extend(tsrc_ws::gc_warm_cache(c, keep, &in_use)?);
    }
    for p in removed {
        println!("removed {}", p.display());
    }
    Ok(ExitCode::SUCCESS)
}
