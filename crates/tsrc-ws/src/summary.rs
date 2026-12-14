use std::path::PathBuf;

use crate::layer::Layer;
use crate::workspace::Backend;

/// A workspace as `tsrc ws list` and `status` show it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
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
#[non_exhaustive]
pub struct LayerState {
    pub layer: Layer,
    /// `Some(false)` when the base's key files (lockfiles) differ from those the warm build was made for: the agent
    /// rebuilds what changed on its first build. `None` when the repository does not declare that layer.
    pub fresh: Option<bool>,
}

impl Summary {
    /// One JSON object, on one line. Paths that are not UTF-8 are written lossily.
    #[must_use]
    pub fn to_json(&self) -> String {
        let lossy = |p: &std::path::Path| p.to_string_lossy().into_owned();
        let layers: Vec<serde_json::Value> = self
            .layers
            .iter()
            .map(|l| serde_json::json!({"dir": lossy(&l.layer.dir), "base": lossy(&l.layer.base), "fresh": l.fresh}))
            .collect();
        serde_json::json!({
            "name": self.name,
            "dir": lossy(&self.dir),
            "branch": self.branch,
            "base": self.base,
            "head": self.head,
            "ahead": self.ahead,
            "changed": self.changed.iter().map(|p| lossy(p)).collect::<Vec<_>>(),
            "holder": self.holder,
            "backend": match self.backend {
                Backend::Overlay => "overlay",
                Backend::Fuse => "fuse",
            },
            "layers": layers,
        })
        .to_string()
    }
}
