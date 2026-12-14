use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Context;
use nix::fcntl::{Flock, FlockArg};

use crate::DEFAULT_WORK;
use crate::error::{Error, Result, ensure};
use crate::git::{git, resolve_commit, show, unique};
use crate::layer::Layer;
use crate::state::remove;
use crate::workspace::Workspace;

/// The build layers of `rev`: those of its configuration ([`tsrc_config::resolve`]), or, without one, those guessed
/// from its lockfiles.
///
/// # Errors
/// If the chosen configuration does not parse.
pub fn build_layers(repo: &Path, rev: &str, explicit: Option<&Path>) -> Result<tsrc_config::Build> {
    let in_repo = show(repo, &format!("{rev}:tsrc.toml"));
    if let Some(config) = tsrc_config::resolve(explicit, in_repo.as_deref(), repo)? {
        return Ok(config.build);
    }
    Ok(tsrc_config::Build::detect(|f| {
        Command::new("git")
            .arg("--git-dir")
            .arg(repo)
            .args(["cat-file", "-e", &format!("{rev}:{f}")])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }))
}

/// For each of `layers`, whether its warm build is the one [`warm`] would make for commit `sha`: same layer
/// declaration, same key files. `None` for a layer the repository does not declare at `sha`.
///
/// # Errors
/// If Git fails or `tsrc.toml` does not parse.
pub fn layer_freshness(repo: &Path, sha: &str, layers: &[Layer], explicit: Option<&Path>) -> Result<Vec<Option<bool>>> {
    if layers.is_empty() {
        return Ok(Vec::new());
    }
    let declared = build_layers(repo, sha, explicit)?;
    layers
        .iter()
        .map(|l| {
            let Some(d) = declared.layer.iter().find(|d| Path::new(&d.dir) == l.dir) else {
                return Ok(None);
            };
            // Warm builds are named after their key, wherever the cache is.
            Ok(Some(warm_dir(repo, sha, d, Path::new(""))?.file_name() == l.base.file_name()))
        })
        .collect()
}

/// Where [`warm`] keeps the warm build of `layer` for commit `sha` in `cache`: keyed by the layer's declaration and
/// the content of its key files at `sha`.
pub(crate) fn warm_dir(repo: &Path, sha: &str, layer: &tsrc_config::BuildLayer, cache: &Path) -> Result<PathBuf> {
    let mut id = format!("{}\0{}\0", layer.dir, layer.warm);
    for k in &layer.key {
        let blob = git(repo, &["rev-parse", &format!("{sha}:{k}")]).unwrap_or_else(|_| "-".into());
        writeln!(id, "{k}\0{blob}")?;
    }
    let key = hash(&id)?;
    Ok(cache.join(format!("{}-{}", layer.dir.replace('/', "_"), &key[..16])))
}

/// Make sure a warm build of `layer` exists for `rev`, and return its directory, to be mounted under workspaces with
/// [`Layer`]. Warm builds live in `cache`, keyed by the layer and the content of its key files at `rev`: while they do
/// not change, every base shares one warm build and each agent rebuilds only what differs, in its own layer.
///
/// The build runs in a throwaway workspace at the same path as the agents' ([`DEFAULT_WORK`]), so its outputs are
/// valid for them. It runs through [`Workspace::command`]: the calling binary must call [`crate::run_helper`] first in
/// `main`.
///
/// # Errors
/// If Git fails, or the warm command fails or does not produce the layer's directory.
pub fn warm(
    repo: &Path,
    rev: &str,
    snapshot: &Path,
    layer: &tsrc_config::BuildLayer,
    cache: &Path,
    explicit: Option<&Path>,
) -> Result<PathBuf> {
    let repo = fs::canonicalize(repo)?;
    let sha = resolve_commit(&repo, rev)?;
    fs::create_dir_all(cache)?;
    let cache = fs::canonicalize(cache)?;
    // Marks the directory as a warm-build cache: `gc_warm_cache` refuses any other.
    fs::write(cache.join(CACHE_MARKER), "")?;
    let out = warm_dir(&repo, &sha, layer, &cache)?;
    let key = out.file_name().and_then(OsStr::to_str).and_then(|n| n.rsplit('-').next()).unwrap_or_default().to_owned();
    if out.is_dir() {
        // The modification time records the last use, for `gc`.
        File::open(&out)?.set_modified(std::time::SystemTime::now())?;
        return Ok(out);
    }
    // Unique per thread too: `.seed-<pid>-<key>-<n>`, the pid for `gc`.
    let seed = cache.join(format!(".seed-{}-{key}-{}", std::process::id(), unique()));
    let ws = Workspace::create(&repo, &sha, snapshot, &seed, Path::new(DEFAULT_WORK))?;
    // Recorded like any workspace made by path: `State::gc` keeps its snapshot however long the build takes.
    crate::State::of(&repo)?.register_path(&seed)?;
    // `[env]` of a warm build: `${ws}` is `warm` and `${ws_index}` is 0, never a workspace's.
    fs::write(seed.join("name"), "warm\n")?;
    fs::write(seed.join("index"), "0\n")?;
    let env = ws.env(None, explicit)?;
    // A warm build is always on overlayfs: no FUSE server is started.
    let built = ws.command(&[], &["sh", "-c", &layer.warm], Path::new("tsrc-fs"), &env).status();
    let result = match built {
        Ok(s) if s.success() => {
            let produced = seed.join("u").join(&layer.dir);
            if produced.is_dir() {
                // Another process may have warmed the same key meanwhile: keep the first one.
                if fs::rename(&produced, &out).is_err() && !out.is_dir() {
                    Err(anyhow::anyhow!("could not move the warm build to {}", out.display()))
                } else {
                    Ok(out)
                }
            } else {
                Err(anyhow::anyhow!("`{}` did not produce {}", layer.warm, layer.dir))
            }
        }
        Ok(s) => Err(anyhow::anyhow!("`{}` failed: {s}", layer.warm)),
        Err(e) => Err(e.into()),
    };
    let _ = ws.destroy_command().status();
    Ok(result?)
}

/// Clean a warm-build cache after crashes and over time: remove the throwaway workspaces of warm builds whose
/// process is gone, and keep only the `keep` most recently used warm builds, plus those in `in_use` (mounted under a
/// live workspace). Returns what was removed.
///
/// Only a directory `warm` made is cleaned, and only its warm builds: anything else in it stays. It runs in the calling
/// process, which it leaves as it was.
///
/// # Errors
/// If the cache cannot be read or an entry cannot be removed.
pub fn gc_warm_cache(cache: &Path, keep: usize, in_use: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let cache = fs::canonicalize(cache)?;
    if !cache.join(CACHE_MARKER).is_file() {
        return Err(Error::NotAWarmCache { dir: cache });
    }
    let in_use: Vec<PathBuf> = in_use.iter().filter_map(|u| fs::canonicalize(u).ok()).collect();
    let mut removed = Vec::new();
    let mut warm = Vec::new();
    for entry in fs::read_dir(&cache)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if let Some(rest) = name.strip_prefix(".seed-") {
            let pid = rest.split('-').next().unwrap_or_default();
            if !Path::new("/proc").join(pid).exists() {
                remove(&path)?;
                removed.push(path);
            }
        } else if entry.file_type()?.is_dir() && is_warm_build(&name) && !in_use.contains(&path) {
            warm.push((entry.metadata()?.modified()?, path));
        }
    }
    warm.sort_by_key(|w| std::cmp::Reverse(w.0));
    for (_, path) in warm.into_iter().skip(keep) {
        // A mount holds a shared lock on each build it uses: a build that cannot be locked is in use, and stays.
        let Ok(_unused) =
            File::open(&path).map_err(drop).and_then(|d| Flock::lock(d, FlockArg::LockExclusiveNonblock).map_err(drop))
        else {
            continue;
        };
        remove(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

/// The file `warm` leaves in a warm-build cache.
const CACHE_MARKER: &str = ".tsrc-warm-cache";

/// Whether `name` is a warm build's: `<dir>-<16 hex digits of its key>`.
fn is_warm_build(name: &str) -> bool {
    name.rsplit_once('-')
        .is_some_and(|(dir, key)| !dir.is_empty() && key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) fn hash(text: &str) -> Result<String> {
    let mut child =
        Command::new("git").args(["hash-object", "--stdin"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    std::io::Write::write_all(&mut child.stdin.take().context("git stdin")?, text.as_bytes())?;
    let out = child.wait_with_output()?;
    ensure!(out.status.success(), "git hash-object failed");
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}
