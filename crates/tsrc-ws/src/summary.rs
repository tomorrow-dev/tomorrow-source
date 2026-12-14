use std::fmt::Write as _;
use std::path::PathBuf;

use crate::layer::Layer;
use crate::workspace::Backend;

/// A workspace as `tsrc ws list` and `status` show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Its name, if it lives under a state root.
    pub name: Option<String>,
    pub dir: PathBuf,
    /// The branch checked out, `None` on a detached head.
    pub branch: Option<String>,
    /// The commit it was created on (or refreshed to).
    pub base: String,
    pub head: String,
    /// Commits on `head` that are not on `base`.
    pub ahead: u32,
    /// Paths the agent wrote or deleted, not committed or not: the content of its layer.
    pub changed: Vec<PathBuf>,
    /// The pid of its live holder.
    pub holder: Option<u32>,
    pub backend: Backend,
    /// The build layers of its last mount.
    pub layers: Vec<LayerState>,
}

/// A build layer of a workspace, and whether its warm build matches the workspace's base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerState {
    pub layer: Layer,
    /// `Some(false)` when the base's key files (lockfiles) differ from those the warm build was made for: the agent
    /// rebuilds what changed on its first build. `None` when the repository does not declare that layer.
    pub fresh: Option<bool>,
}

impl Summary {
    /// One JSON object, on one line.
    #[must_use]
    pub fn to_json(&self) -> String {
        let opt = |v: Option<&str>| v.map_or_else(|| "null".to_owned(), json);
        let changed: Vec<String> = self.changed.iter().map(|p| json(&p.to_string_lossy())).collect();
        let layers: Vec<String> = self
            .layers
            .iter()
            .map(|l| {
                let fresh = l.fresh.map_or("null", |f| if f { "true" } else { "false" });
                format!(
                    r#"{{"dir":{},"base":{},"fresh":{fresh}}}"#,
                    json(&l.layer.dir.to_string_lossy()),
                    json(&l.layer.base.to_string_lossy())
                )
            })
            .collect();
        format!(
            r#"{{"name":{},"dir":{},"branch":{},"base":{},"head":{},"ahead":{},"changed":[{}],"holder":{},"backend":{},"layers":[{}]}}"#,
            opt(self.name.as_deref()),
            json(&self.dir.to_string_lossy()),
            opt(self.branch.as_deref()),
            json(&self.base),
            json(&self.head),
            self.ahead,
            changed.join(","),
            self.holder.map_or_else(|| "null".to_owned(), |p| p.to_string()),
            json(match self.backend {
                Backend::Overlay => "overlay",
                Backend::Fuse => "fuse",
            }),
            layers.join(","),
        )
    }
}

pub(crate) fn json(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
