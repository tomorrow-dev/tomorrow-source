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
    let sha = tsrc_ws::resolve(&state.repo, "HEAD").unwrap();
    Workspace::create(
        &state.repo,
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
    assert_eq!(state.root, fs::canonicalize(src.join(".git")).unwrap().join("tsrc"));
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
    fs::write(ws.dir.join("u/new.txt"), "n\n").unwrap();
    let s = ws.summary(Some("agent-1".into()), None).unwrap();
    assert_eq!(s.ahead, 0);
    assert_eq!(s.head, s.base);
    assert_eq!(s.changed, [Path::new("new.txt")]);
    assert!(s.layers.is_empty());
    let json = s.to_json();
    assert!(json.starts_with(r#"{"name":"agent-1","#), "{json}");
    assert!(json.contains(r#""changed":["new.txt"]"#), "{json}");
    assert!(json.contains(r#""branch":null"#), "{json}");
}
