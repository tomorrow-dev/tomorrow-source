//! `tsrc.toml`: what a repository declares to Tomorrow Source.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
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
    #[serde(default)]
    pub build: Build,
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

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Build {
    /// Build outputs shared warm between workspaces (bench 0006, 0012).
    #[serde(default)]
    pub layer: Vec<BuildLayer>,
}

/// A build output directory, warmed once and shared read-only under every workspace.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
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
    fn detects_layers() {
        let b = Build::detect(|f| ["pnpm-lock.yaml", "package-lock.json", "Cargo.lock"].contains(&f));
        let found: Vec<_> = b.layer.iter().map(|l| (l.dir.as_str(), l.key[0].as_str())).collect();
        assert_eq!(found, [("node_modules", "pnpm-lock.yaml"), ("target", "Cargo.lock")]);
        assert!(Build::detect(|_| false).layer.is_empty());
    }
}
