//! `tsrc.toml`: what a repository declares to Tomorrow Source.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// An error in a configuration: a file that cannot be read, or a value that is not valid.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The file cannot be read.
    #[error("read {}: {source}", path.display())]
    Read { path: PathBuf, source: std::io::Error },
    /// The text is not a valid configuration: TOML syntax, an unknown key, an invalid value.
    #[error("{origin}: {message}")]
    Invalid { origin: String, message: String },
    /// A value is not what its key expects.
    #[error("`{text}` is not {expected}")]
    Value { text: String, expected: &'static str },
    /// An `[env]` value cannot be expanded.
    #[error("[env] {key}: {message}")]
    Template { key: String, message: String },
}

/// A result of `tsrc-config`.
pub type Result<T, E = Error> = std::result::Result<T, E>;
use serde::Deserialize;

/// `tsrc.toml`, at the root of the repository.
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Config {
    #[serde(default)]
    pub integrate: IntegrateConfig,
    #[serde(default)]
    pub verify: Verify,
    #[serde(default)]
    pub merge: Merge,
    #[serde(default)]
    pub build: Build,
    /// Variables set in every command of a workspace, per workspace: `${ws}` and `${ws_index}` are replaced (see
    /// [`Config::env_for`]). Isolates test databases, Redis indexes, test caches.
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub admission: Admission,
}

/// Heavy commands wait for a machine-wide slot and for free memory before they start (`tsrc ws exec`).
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Admission {
    /// Commands that are heavy wherever they appear in the command line, at the start of a word: `cargo test`,
    /// `jest`. `tsrc ws exec --heavy` marks any command.
    #[serde(default)]
    pub heavy: Vec<String>,
    /// Heavy commands that may run at once on the machine; default: a quarter of the cores.
    pub slots: Option<usize>,
    /// Memory that must be available before a heavy command starts, as `512M` or `4G`; default: `4G`.
    pub min_available: Option<String>,
}

impl Admission {
    /// Whether `command` (its words joined by spaces) contains one of the heavy patterns at the start of a word.
    #[must_use]
    pub fn is_heavy(&self, command: &str) -> bool {
        self.heavy.iter().filter(|p| !p.is_empty()).any(|p| {
            command.match_indices(p.as_str()).any(|(i, _)| {
                let before = command[..i].chars().next_back();
                let after = command[i + p.len()..].chars().next();
                let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '-'));
                boundary(before) && boundary(after)
            })
        })
    }

    /// The memory threshold in bytes.
    ///
    /// # Errors
    /// If `min_available` is not a size.
    pub fn min_available_bytes(&self) -> Result<u64> {
        self.min_available.as_deref().map_or(Ok(4 << 30), parse_size)
    }
}

/// A size as systemd writes them: a number of bytes, or with a `K`, `M`, `G` or `T` suffix (powers of 1024).
///
/// # Errors
/// If the text is not a size.
pub fn parse_size(text: &str) -> Result<u64> {
    let t = text.trim();
    let (num, shift) = match t.chars().last() {
        Some('K' | 'k') => (&t[..t.len() - 1], 10),
        Some('M' | 'm') => (&t[..t.len() - 1], 20),
        Some('G' | 'g') => (&t[..t.len() - 1], 30),
        Some('T' | 't') => (&t[..t.len() - 1], 40),
        _ => (t, 0),
    };
    let value = || Error::Value { text: text.to_owned(), expected: "a size such as 512M or 4G" };
    let n: u64 = num.trim().parse().map_err(|_| value())?;
    n.checked_mul(1 << shift).ok_or_else(value)
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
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
#[non_exhaustive]
pub struct Verify {
    /// Shell command run at the repository root after the rebase; integration requires it to succeed.
    pub command: Option<String>,
    /// How long the command may run, as `90s`, `30m` or `2h`; default `30m`. It runs under the integration lock, so a
    /// hung test would otherwise stop every agent.
    pub timeout: Option<String>,
}

impl Verify {
    /// The timeout.
    ///
    /// # Errors
    /// If `timeout` is not a duration.
    pub fn timeout(&self) -> Result<std::time::Duration> {
        self.timeout.as_deref().map_or(Ok(std::time::Duration::from_secs(30 * 60)), parse_duration)
    }
}

/// A duration: a number of seconds, or with an `s`, `m` or `h` suffix.
///
/// # Errors
/// If the text is not a duration.
pub fn parse_duration(text: &str) -> Result<std::time::Duration> {
    let t = text.trim();
    let (num, unit) = match t.chars().last() {
        Some('s') => (&t[..t.len() - 1], 1),
        Some('m') => (&t[..t.len() - 1], 60),
        Some('h') => (&t[..t.len() - 1], 3600),
        _ => (t, 1),
    };
    let value = || Error::Value { text: text.to_owned(), expected: "a duration such as 90s, 30m or 2h" };
    let n: u64 = num.trim().parse().map_err(|_| value())?;
    Ok(std::time::Duration::from_secs(n.checked_mul(unit).ok_or_else(value)?))
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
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
        Self::parse_from(text, "tsrc.toml")
    }

    /// [`Config::parse`], naming the text's origin (a path) in errors.
    fn parse_from(text: &str, origin: &str) -> Result<Self> {
        let invalid = |message: String| Error::Invalid { origin: origin.to_owned(), message };
        let config: Self = toml::from_str(text).map_err(|e| invalid(e.message().to_owned()))?;
        for l in &config.build.layer {
            let ok = !l.dir.is_empty()
                && Path::new(&l.dir).components().all(|c| matches!(c, std::path::Component::Normal(_)));
            if !ok {
                return Err(invalid(format!(
                    "[[build.layer]] dir `{}`: a relative path inside the repository, without `.` or `..`",
                    l.dir
                )));
            }
        }
        Ok(config)
    }

    /// The `[env]` variables of workspace `ws`, whose index is `index`: `${ws}` becomes the name and `${ws_index}` the
    /// index. Any other `${...}` is an error, so a typo does not reach a database URL unnoticed.
    ///
    /// # Errors
    /// If a value uses an unknown template, or `${ws_index}` while the workspace has no index.
    pub fn env_for(&self, ws: &str, index: Option<u32>) -> Result<Vec<(String, String)>> {
        self.env
            .iter()
            .map(|(k, v)| {
                let mut out = String::new();
                let mut rest = v.as_str();
                while let Some(i) = rest.find("${") {
                    out.push_str(&rest[..i]);
                    let template = |message: String| Error::Template { key: k.clone(), message };
                    let end = rest[i..].find('}').ok_or_else(|| template("unclosed `${`".into()))?;
                    match &rest[i + 2..i + end] {
                        "ws" => out.push_str(ws),
                        "ws_index" => {
                            let n = index.ok_or_else(|| {
                                template("${ws_index} needs a named workspace (tsrc ws create <name>)".into())
                            })?;
                            out.push_str(&n.to_string());
                        }
                        other => {
                            return Err(template(format!(
                                "unknown template ${{{other}}}: only ${{ws}} and ${{ws_index}}"
                            )));
                        }
                    }
                    rest = &rest[i + end + 1..];
                }
                out.push_str(rest);
                Ok((k.clone(), out))
            })
            .collect()
    }
}

/// The configuration of the repository whose git dir is `repo`, from the first of: `explicit` (`tsrc --config`,
/// `TSRC_CONFIG`), the repository's own `tsrc.toml` (`in_repo`, its text), the user's file for that repository
/// ([`user_file`]). `None` when there is none: callers then use their defaults (guessed build layers, `main`).
///
/// # Errors
/// If the chosen file cannot be read or does not parse.
pub fn resolve(explicit: Option<&Path>, in_repo: Option<&str>, repo: &Path) -> Result<Option<Config>> {
    resolve_from(explicit, in_repo, user_file(repo).as_deref())
}

fn resolve_from(explicit: Option<&Path>, in_repo: Option<&str>, user: Option<&Path>) -> Result<Option<Config>> {
    let read = |p: &Path| -> Result<Config> {
        let text = fs::read_to_string(p).map_err(|source| Error::Read { path: p.to_path_buf(), source })?;
        Config::parse_from(&text, &p.display().to_string())
    };
    if let Some(p) = explicit {
        return read(p).map(Some);
    }
    if let Some(text) = in_repo {
        return Config::parse(text).map(Some);
    }
    match user {
        Some(p) if p.is_file() => read(p).map(Some),
        _ => Ok(None),
    }
}

/// `$XDG_CONFIG_HOME/tsrc/<name>.toml` (default `~/.config`), where `<name>` is the repository's: the last part of
/// its `origin` URL, else its directory, without `.git`. For repositories that do not commit a `tsrc.toml`.
#[must_use]
pub fn user_file(repo: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(home.join("tsrc").join(format!("{}.toml", repo_name(repo)?)))
}

/// The name of the repository whose git dir is `repo`, as [`user_file`] uses it.
#[must_use]
pub fn repo_name(repo: &Path) -> Option<String> {
    let origin = Command::new("git")
        .arg("--git-dir")
        .arg(repo)
        .args(["config", "--get", "remote.origin.url"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    let from_dir = || {
        let repo = fs::canonicalize(repo).ok()?;
        let dir = if repo.file_name()? == ".git" { repo.parent()? } else { &repo };
        Some(dir.file_name()?.to_string_lossy().into_owned())
    };
    let raw = origin.filter(|o| !o.is_empty()).or_else(from_dir)?;
    let last = raw.trim_end_matches('/').rsplit(['/', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then(|| name.to_owned())
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Build {
    /// Build outputs shared warm between workspaces (bench 0006, 0012).
    #[serde(default)]
    pub layer: Vec<BuildLayer>,
}

/// A build output directory, warmed once and shared read-only under every workspace.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct BuildLayer {
    /// The output directory, relative to the repository root: `target`, `node_modules`, `build`...
    pub dir: String,
    /// Shell command that fills `dir` from a clean checkout: `cargo test --no-run`, `npm ci`...
    pub warm: String,
    /// Files whose content decides when the warm build is redone: lockfiles, toolchain files. A change elsewhere is
    /// rebuilt by each agent in its own layer, on top of the warm one.
    #[serde(default)]
    pub key: Vec<String>,
}

/// What tsrc guesses when a repository has no `tsrc.toml`: the first file of each row present at the revision declares
/// that row's layer, keyed on that file. One layer per directory: rows sharing a directory are in order of preference.
/// Ecosystems without a repository-local output (Go: global module and build caches) have no row. Extend here.
const DETECTED: &[(&str, &str, &str)] = &[
    ("pnpm-lock.yaml", "node_modules", "pnpm install --frozen-lockfile"),
    ("bun.lock", "node_modules", "bun install --frozen-lockfile"),
    ("bun.lockb", "node_modules", "bun install --frozen-lockfile"),
    ("yarn.lock", "node_modules", "yarn install --frozen-lockfile"),
    ("package-lock.json", "node_modules", "npm ci --no-audit --no-fund"),
    ("Cargo.lock", "target", "cargo test --no-run --locked"),
    ("uv.lock", ".venv", "uv sync --frozen"),
    ("poetry.lock", ".venv", "POETRY_VIRTUALENVS_IN_PROJECT=true poetry install --no-root"),
    ("requirements.txt", ".venv", "python3 -m venv .venv && .venv/bin/pip install -q -r requirements.txt"),
    ("composer.lock", "vendor", "composer install --no-interaction"),
    ("CMakeLists.txt", "build", "cmake -S . -B build -G Ninja && cmake --build build"),
];

impl Build {
    /// The layers guessed from the files of a repository without `tsrc.toml`; `exists` tells whether a file is at its
    /// root. Empty for an unknown repository, which then runs without layers.
    pub fn detect(exists: impl Fn(&str) -> bool) -> Self {
        let mut layer: Vec<BuildLayer> = Vec::new();
        for &(file, dir, warm) in DETECTED {
            if !layer.iter().any(|l| l.dir == dir) && exists(file) {
                layer.push(BuildLayer { dir: dir.into(), warm: warm.into(), key: vec![file.into()] });
            }
        }
        Self { layer }
    }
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
        assert!(Config::parse("[[build.layer]]\ndir = \"../out\"\nwarm = \"x\"\n").is_err());
    }

    #[test]
    fn parses_build_layers() {
        let c = Config::parse(
            "[[build.layer]]\ndir = \"target\"\nwarm = \"cargo test --no-run\"\nkey = [\"Cargo.lock\"]\n",
        )
        .unwrap();
        assert_eq!(
            c.build.layer,
            [BuildLayer { dir: "target".into(), warm: "cargo test --no-run".into(), key: vec!["Cargo.lock".into()] }]
        );
    }

    #[test]
    fn expands_env() {
        let c = Config::parse(
            "[env]\nDATABASE_URL = \"postgres://localhost/test_${ws}\"\nREDIS_DB = \"${ws_index}\"\nPLAIN = \"x\"\n",
        )
        .unwrap();
        assert_eq!(
            c.env_for("agent-1", Some(3)).unwrap(),
            [
                ("DATABASE_URL".into(), "postgres://localhost/test_agent-1".into()),
                ("PLAIN".into(), "x".into()),
                ("REDIS_DB".into(), "3".into())
            ]
        );
        assert!(c.env_for("agent-1", None).is_err(), "no index, no ${{ws_index}}");
        let typo = Config::parse("[env]\nA = \"${wss}\"\n").unwrap();
        assert!(typo.env_for("w", Some(1)).is_err());
        assert!(Config::parse("[env]\nA = \"${ws\"\n").unwrap().env_for("w", None).is_err());
    }

    #[test]
    fn admission() {
        let a = Config::parse("[admission]\nheavy = [\"cargo test\", \"jest\"]\nslots = 2\nmin_available = \"512M\"\n")
            .unwrap()
            .admission;
        assert_eq!(a.slots, Some(2));
        assert_eq!(a.min_available_bytes().unwrap(), 512 << 20);
        assert!(a.is_heavy("cargo test -q"));
        assert!(a.is_heavy("bash -c cd app && npx jest --ci"));
        assert!(!a.is_heavy("cargo testify"));
        assert!(!a.is_heavy("git log --grep=jest-like"));
        assert!(!a.is_heavy("ls"));
        assert_eq!(Admission::default().min_available_bytes().unwrap(), 4 << 30);
        assert_eq!(parse_size("1024").unwrap(), 1024);
        assert_eq!(parse_duration("90s").unwrap().as_secs(), 90);
        assert_eq!(parse_duration("30m").unwrap().as_secs(), 1800);
        assert_eq!(parse_duration("2h").unwrap().as_secs(), 7200);
        assert!(parse_duration("soon").is_err());
        assert_eq!(Verify::default().timeout().unwrap().as_secs(), 1800);
        assert!(parse_size("4X").is_err());
    }

    #[test]
    fn resolves_in_order() {
        let t = tempfile::tempdir().unwrap();
        let (explicit, user) = (t.path().join("explicit.toml"), t.path().join("user.toml"));
        fs::write(&explicit, "[integrate]\ntarget = \"explicit\"\n").unwrap();
        fs::write(&user, "[integrate]\ntarget = \"user\"\n").unwrap();
        let repo = Some("[integrate]\ntarget = \"repo\"\n");
        let target = |c: Option<Config>| c.map(|c| c.integrate.target);
        assert_eq!(target(resolve_from(Some(&explicit), repo, Some(&user)).unwrap()).as_deref(), Some("explicit"));
        assert_eq!(target(resolve_from(None, repo, Some(&user)).unwrap()).as_deref(), Some("repo"));
        assert_eq!(target(resolve_from(None, None, Some(&user)).unwrap()).as_deref(), Some("user"));
        assert_eq!(resolve_from(None, None, Some(&t.path().join("missing.toml"))).unwrap(), None);
        assert!(resolve_from(Some(&t.path().join("missing.toml")), repo, None).is_err(), "an explicit file must exist");
    }

    #[test]
    fn names_repositories() {
        let t = tempfile::tempdir().unwrap();
        let clone = t.path().join("my-app");
        fs::create_dir_all(&clone).unwrap();
        let git =
            |args: &[&str]| assert!(Command::new("git").current_dir(&clone).args(args).status().unwrap().success());
        git(&["init", "-q"]);
        assert_eq!(repo_name(&clone.join(".git")).as_deref(), Some("my-app"));
        git(&["remote", "add", "origin", "git@github.com:org/upstream.git"]);
        assert_eq!(repo_name(&clone.join(".git")).as_deref(), Some("upstream"));
        git(&["remote", "set-url", "origin", "https://example.com/org/other/"]);
        assert_eq!(repo_name(&clone.join(".git")).as_deref(), Some("other"));
    }

    #[test]
    fn detects_layers() {
        let b = Build::detect(|f| ["pnpm-lock.yaml", "package-lock.json", "Cargo.lock"].contains(&f));
        let found: Vec<_> = b.layer.iter().map(|l| (l.dir.as_str(), l.key[0].as_str())).collect();
        assert_eq!(found, [("node_modules", "pnpm-lock.yaml"), ("target", "Cargo.lock")]);
        assert!(Build::detect(|_| false).layer.is_empty());
    }
}
