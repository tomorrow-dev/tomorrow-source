//! Agent workspaces.
//!
//! A workspace is an overlayfs mounted in a user namespace over a read-only snapshot of one commit. Every agent sees
//! its workspace at the same path ([`DEFAULT_WORK`]), so build caches keyed on paths are shared, and runs as the real
//! user. The workspace has a real `.git` that shares objects and refs with the repository, like a Git worktree.
//!
//! Build outputs can be layered too: `target=/warm/target` mounts an overlay on `<work>/target` whose lower layer is a
//! warm build shared by every agent, so each agent only writes what its change rebuilds.
//!
//! On-disk layout, compatible with the `bench/ws.sh` prototype:
//!
//! ```text
//! <ws>/u            upper layer: the agent's changes; u/.git points to <ws>/git
//! <ws>/w            overlay workdir, emptied before every mount
//! <ws>/git          the workspace's git dir: HEAD, index, commondir -> shared repository
//! <ws>/layers/<d>/  upper and workdir of each build layer
//! <ws>/sha, lower   the base commit and the snapshot path
//! <ws>/layer-bases  the build layers of the last mount, one `dir=base` per line
//! <ws>/index        a small integer, unique among the named workspaces of the repository (`${ws_index}`)
//! <ws>/name         the `${ws}` of a workspace that has no name of its own (`warm` for warm builds)
//! ```
//!
//! Named workspaces live under the repository's state root ([`State`], ADR 0005).

pub mod admission;
mod error;
mod git;
mod helper;
mod layer;
mod mount;
mod process;
mod refresh;
mod state;
mod summary;
mod upper;
mod warm;
mod workspace;

pub use error::{Error, Result};
pub use git::resolve_commit;
pub use helper::run_helper;
pub use layer::Layer;
pub use process::{cache_root, exec, holder_workspace};
pub use refresh::Refresh;
pub use state::{HolderLock, State, Target, check_name};
pub use summary::{LayerState, Summary};
pub use warm::{build_layers, gc_warm_cache, layer_freshness, warm};
pub use workspace::{Backend, Workspace};

/// Where every workspace is mounted, inside its own mount namespace.
pub const DEFAULT_WORK: &str = "/tmp/tsrc-work";
