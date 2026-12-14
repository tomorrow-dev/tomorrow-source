//! Named workspaces under a repository's state root (ADR 0005): names, branches and summaries, without mounting.

use std::fs;
use std::path::Path;
use std::process::Command;

use tsrc_ws::{State, Workspace};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A clone with one commit on `main`, and its state root.
fn setup() -> (tempfile::TempDir, std::path::PathBuf, State) {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    fs::write(src.join("a.txt"), "a\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "init"]);
    let state = State::discover(&src).unwrap();
    (t, src, state)
}

fn create(state: &State, name: &str) -> Workspace {
    let sha = tsrc_ws::resolve_commit(state.repo(), "HEAD").unwrap();
    Workspace::create(
        state.repo(),
        &sha,
        &state.snapshot_dir(&sha),
        &state.workspace_dir(name).unwrap(),
        Path::new("/tmp/x"),
    )
    .unwrap()
}

#[test]
fn the_state_root_is_in_the_common_git_dir() {
    let (_t, src, state) = setup();
    assert_eq!(state.root(), fs::canonicalize(src.join(".git")).unwrap().join("tsrc"));
    assert_eq!(State::of(&src.join(".git")).unwrap(), state);
    let ws = create(&state, "agent-1");
    assert_eq!(State::of_workspace(&ws).unwrap(), state);
    assert_eq!(state.name_of(&ws).as_deref(), Some("agent-1"));
    assert_eq!(state.names().unwrap(), ["agent-1"]);
    assert!(state.workspace_dir("Agent 1").is_err());
}

#[test]
fn a_branch_is_created_once_and_checked_out_once() {
    let (_t, src, state) = setup();
    let ws = create(&state, "agent-1");
    assert_eq!(ws.branch().unwrap(), None);
    ws.attach_branch("feat").unwrap();
    assert_eq!(ws.branch().unwrap().as_deref(), Some("feat"));
    assert_eq!(git(&src, &["rev-parse", "feat"]), ws.base().unwrap());
    assert_eq!(state.branch_user("feat").unwrap().as_deref(), Some("workspace agent-1"));
    assert!(state.branch_user("main").unwrap().unwrap().starts_with("worktree "));
    assert_eq!(state.branch_user("other").unwrap(), None);

    // A branch that moved on cannot be attached to a workspace on an older commit.
    fs::write(src.join("a.txt"), "b\n").unwrap();
    git(&src, &["commit", "-qam", "next"]);
    let old = create(&state, "agent-2");
    git(&src, &["branch", "later"]);
    git(&src, &["reset", "-q", "--hard", "HEAD~1"]);
    let _ = old;
    let ws2 = create(&state, "agent-3");
    assert!(ws2.attach_branch("later").is_err());
    assert!(ws2.attach_branch("not a branch").is_err());
}

#[test]
fn a_summary_needs_no_mount() {
    let (_t, _src, state) = setup();
    let ws = create(&state, "agent-1");
    // The agent's writes, as overlayfs stores them in the upper layer.
    fs::write(ws.dir().join("u/new.txt"), "n\n").unwrap();
    let s = ws.summary(Some("agent-1".into()), None, None).unwrap();
    assert_eq!(s.ahead, 0);
    assert_eq!(s.head, s.base);
    assert_eq!(s.changed, [Path::new("new.txt")]);
    assert!(s.layers.is_empty());
    let json = s.to_json();
    assert!(json.starts_with(r#"{"name":"agent-1","#), "{json}");
    assert!(json.contains(r#""changed":["new.txt"]"#), "{json}");
    assert!(json.contains(r#""branch":null"#), "{json}");
}

#[test]
fn gc_keeps_what_workspaces_use() {
    let (t, src, state) = setup();
    let ws = create(&state, "agent-1");
    // A snapshot of another commit that no workspace uses, older than the grace period.
    let old = state.snapshot_dir("0000000000000000000000000000000000000000");
    fs::create_dir_all(old.join("dir")).unwrap();
    std::fs::File::open(&old)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    // One just extracted: kept, a `create` may be about to use it.
    let fresh = state.snapshot_dir("1111111111111111111111111111111111111111");
    fs::create_dir_all(&fresh).unwrap();
    // Leftovers of a dead process, and the file of a dead holder.
    let leftover = state.root().join("snapshots/2222.tmp-999999999");
    fs::create_dir_all(&leftover).unwrap();
    fs::create_dir_all(state.root().join("holders")).unwrap();
    fs::write(state.root().join("holders/agent-1"), "1\n").unwrap();
    // A workspace made by path, over a snapshot of the state root.
    fs::write(src.join("b.txt"), "b\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "b"]);
    let sha = tsrc_ws::resolve_commit(state.repo(), "HEAD").unwrap();
    let by_path =
        Workspace::create(state.repo(), &sha, &state.snapshot_dir(&sha), &t.path().join("p"), Path::new("/tmp/x"))
            .unwrap();
    state.register_path(by_path.dir()).unwrap();
    std::fs::File::open(by_path.lower().unwrap())
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    std::fs::File::open(ws.lower().unwrap())
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();

    let mut removed = state.gc().unwrap();
    removed.sort();
    assert_eq!(removed, [state.root().join("holders/agent-1"), old, leftover]);
    assert!(ws.lower().unwrap().is_dir() && by_path.lower().unwrap().is_dir() && fresh.is_dir());

    // Once the path workspace is gone, its snapshot goes too.
    let by_path_snapshot = by_path.lower().unwrap();
    fs::remove_dir_all(by_path.dir()).unwrap();
    assert_eq!(state.gc().unwrap(), [by_path_snapshot]);
}

#[test]
fn concurrent_creations_cannot_share_a_branch() {
    let (_t, _src, state) = setup();
    let results: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let state = &state;
                s.spawn(move || {
                    state.create(&tsrc_ws::Target::Name(format!("w{i}")), None, Some("feat"), None, Path::new("/x"))
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "exactly one workspace gets the branch");
    for r in results.iter().filter_map(|r| r.as_ref().err()) {
        assert!(r.to_string().contains("already checked out"), "{r}");
    }
    assert_eq!(state.names().unwrap().len(), 1, "the losers leave nothing behind");
}

#[test]
fn a_workspace_in_use_is_not_changed_underneath() {
    let (_t, _src, state) = setup();
    let ws = create(&state, "agent-1");
    // What `run` and `hold` take while the workspace is mounted.
    let lock =
        nix::fcntl::Flock::lock(fs::File::create(ws.dir().join("lock")).unwrap(), nix::fcntl::FlockArg::LockShared)
            .unwrap();
    assert!(ws.in_use());
    let err = ws.refresh(state.repo(), "HEAD", &state.snapshot_dir("x")).unwrap_err();
    assert!(err.to_string().contains("in use"), "{err}");
    let err = ws.clone().destroy().unwrap_err();
    assert!(err.to_string().contains("in use"), "{err}");
    drop(lock);
    assert!(!ws.in_use());
}

#[test]
fn an_interrupted_switch_blocks_mounting() {
    let (_t, _src, state) = setup();
    let ws = create(&state, "agent-1");
    fs::write(ws.dir().join("backend"), "switching\n").unwrap();
    let err = ws.run(&[], &["true"], Path::new("tsrc-fs"), &[]).unwrap_err();
    assert!(err.to_string().contains("interrupted"), "{err}");
}

#[test]
fn gc_works_before_anything_was_created() {
    let (_t, _src, state) = setup();
    assert_eq!(state.gc().unwrap(), Vec::<std::path::PathBuf>::new());
}

#[test]
fn a_branch_is_exclusive_across_named_and_path_workspaces() {
    let (t, _src, state) = setup();
    let by_path = tsrc_ws::Target::Path(t.path().join("p1"));
    state.create(&by_path, None, Some("feat"), None, Path::new("/x")).unwrap();
    let named = state.create(&tsrc_ws::Target::Name("n1".into()), None, Some("feat"), None, Path::new("/x"));
    assert!(matches!(named, Err(tsrc_ws::Error::BranchCheckedOut { .. })), "{named:?}");
    let other_path =
        state.create(&tsrc_ws::Target::Path(t.path().join("p2")), None, Some("feat"), None, Path::new("/x"));
    assert!(matches!(other_path, Err(tsrc_ws::Error::BranchCheckedOut { .. })), "{other_path:?}");
}

#[test]
fn gc_of_a_warm_cache_touches_only_warm_builds() {
    let t = tempfile::tempdir().unwrap();
    let precious = t.path().join("precious");
    for p in ["proj1", "proj2", "target-0123456789abcdef"] {
        fs::create_dir_all(precious.join(p)).unwrap();
    }
    let err = tsrc_ws::gc_warm_cache(&precious, 0, &[]).unwrap_err();
    assert!(matches!(err, tsrc_ws::Error::NotAWarmCache { .. }), "{err}");
    assert!(precious.join("proj1").is_dir() && precious.join("target-0123456789abcdef").is_dir());

    // In a cache `warm` made, only warm builds are candidates, and those in use stay.
    fs::write(precious.join(".tsrc-warm-cache"), "").unwrap();
    fs::create_dir_all(precious.join("node_modules-fedcba9876543210")).unwrap();
    let in_use = [precious.join("node_modules-fedcba9876543210")];
    let removed = tsrc_ws::gc_warm_cache(&precious, 0, &in_use).unwrap();
    assert_eq!(removed, [fs::canonicalize(&precious).unwrap().join("target-0123456789abcdef")]);
    assert!(precious.join("proj1").is_dir() && precious.join("node_modules-fedcba9876543210").is_dir());
}

#[test]
fn every_live_mount_keeps_its_warm_builds() {
    let (t, _src, state) = setup();
    let ws = create(&state, "agent-1");
    let warm = t.path().join("cache/target-0123456789abcdef");
    // What a live mount (this process) recorded; a later mount without layers does not erase it.
    fs::create_dir_all(ws.dir().join("mounts")).unwrap();
    let record = format!("lower {}\nlayer {}\n", ws.lower().unwrap().display(), warm.display());
    fs::write(ws.dir().join("mounts").join(std::process::id().to_string()), record).unwrap();
    fs::write(ws.dir().join("mounts/999999999"), "layer /dead/one\n").unwrap();
    assert_eq!(state.warm_builds_in_use().unwrap(), [warm]);
    assert!(!ws.dir().join("mounts/999999999").exists(), "records of dead processes are dropped");
}

#[test]
fn a_refused_refresh_changes_nothing() {
    let (_t, src, state) = setup();
    let ws = state.create(&tsrc_ws::Target::Name("w".into()), None, Some("feat"), None, Path::new("/x")).unwrap();
    let old = ws.base().unwrap();
    fs::write(src.join("a.txt"), "upstream\n").unwrap();
    git(&src, &["commit", "-qam", "upstream"]);
    // Someone holds the branch's ref lock: the branch cannot move.
    fs::write(src.join(".git/refs/heads/feat.lock"), "").unwrap();
    assert!(state.refresh(&ws, "main").is_err());
    fs::remove_file(src.join(".git/refs/heads/feat.lock")).unwrap();
    assert_eq!(ws.base().unwrap(), old);
    assert!(!ws.dir().join("refreshing").exists());
    let gitdir = ws.dir().join("git");
    let staged = git(&src, &["--git-dir", gitdir.to_str().unwrap(), "diff", "--cached", "--name-only"]);
    assert_eq!(staged, "", "no upstream change staged as the agent's");
    assert!(matches!(state.refresh(&ws, "main").unwrap(), tsrc_ws::Refresh::Moved { .. }));
}

#[test]
fn a_half_destroyed_workspace_breaks_nothing() {
    let (_t, _src, state) = setup();
    let ws = state.create(&tsrc_ws::Target::Name("broken".into()), None, Some("feat"), None, Path::new("/x")).unwrap();
    fs::remove_file(ws.dir().join("sha")).unwrap();
    assert!(state.workspaces().unwrap().is_empty());
    state.create(&tsrc_ws::Target::Name("w".into()), None, Some("other"), None, Path::new("/x")).unwrap();
    state.remove_broken("broken").unwrap();
    assert_eq!(state.names().unwrap(), ["w"]);
}

#[test]
fn gc_never_removes_a_mounted_warm_build() {
    let t = tempfile::tempdir().unwrap();
    let cache = t.path().join("cache");
    let build = cache.join("target-0123456789abcdef");
    fs::create_dir_all(&build).unwrap();
    fs::write(cache.join(".tsrc-warm-cache"), "").unwrap();
    // What a mount holds on each warm build it uses, from whatever repository.
    let lock = nix::fcntl::Flock::lock(fs::File::open(&build).unwrap(), nix::fcntl::FlockArg::LockShared).unwrap();
    assert!(tsrc_ws::gc_warm_cache(&cache, 0, &[]).unwrap().is_empty());
    drop(lock);
    assert_eq!(tsrc_ws::gc_warm_cache(&cache, 0, &[]).unwrap().len(), 1);
}
