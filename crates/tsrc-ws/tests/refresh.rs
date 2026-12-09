//! `Workspace::refresh` on a real repository. The agent's writes go straight to the upper layer, as overlayfs would
//! store them, so no mount is needed.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tsrc_ws::{Refresh, Workspace};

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

/// A repository with `a.txt` and `dir/b.txt`, and a workspace on its first commit.
fn setup() -> (tempfile::TempDir, PathBuf, Workspace) {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    fs::create_dir_all(src.join("dir")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    fs::write(src.join("a.txt"), "a\n").unwrap();
    fs::write(src.join("dir/b.txt"), "b\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-qm", "init"]);
    let repo = src.join(".git");
    let ws =
        Workspace::create(&repo, "main", &t.path().join("snap-1"), &t.path().join("ws"), Path::new("/tmp/x")).unwrap();
    (t, src, ws)
}

fn advance(src: &Path, file: &str) -> String {
    fs::write(src.join(file), "new\n").unwrap();
    git(src, &["add", "-A"]);
    git(src, &["commit", "-qm", file]);
    git(src, &["rev-parse", "HEAD"])
}

#[test]
fn moves_when_files_do_not_overlap() {
    let (t, src, ws) = setup();
    fs::write(ws.dir.join("u/a.txt"), "agent\n").unwrap();
    let new = advance(&src, "dir/b.txt");

    let r = ws.refresh(&src.join(".git"), "main", &t.path().join("snap-2")).unwrap();
    assert!(matches!(r, Refresh::Moved { ref to, .. } if *to == new), "{r:?}");
    assert_eq!(ws.base().unwrap(), new);
    assert_eq!(fs::read_to_string(ws.lower().unwrap().join("dir/b.txt")).unwrap(), "new\n");
    // The index follows the new commit for b.txt: git sees only the agent's change.
    let staged = git(&ws.dir, &["--git-dir", ws.dir.join("git").to_str().unwrap(), "diff", "--cached", "--name-only"]);
    assert_eq!(staged, "");
    assert_eq!(ws.refresh(&src.join(".git"), "main", &t.path().join("snap-2")).unwrap(), Refresh::UpToDate);
}

#[test]
fn stays_when_the_agent_touched_a_changed_file() {
    let (t, src, ws) = setup();
    fs::create_dir_all(ws.dir.join("u/dir")).unwrap();
    fs::write(ws.dir.join("u/dir/b.txt"), "agent\n").unwrap();
    let old = ws.base().unwrap();
    advance(&src, "dir/b.txt");

    let r = ws.refresh(&src.join(".git"), "main", &t.path().join("snap-2")).unwrap();
    assert_eq!(r, Refresh::Overlap { paths: vec!["dir/b.txt".into()] });
    assert_eq!(ws.base().unwrap(), old);
}

#[test]
fn a_deleted_file_counts_as_touched() {
    let (t, src, ws) = setup();
    fs::write(ws.dir.join("u/.wh.a.txt"), "").unwrap();
    advance(&src, "a.txt");
    let r = ws.refresh(&src.join(".git"), "main", &t.path().join("snap-2")).unwrap();
    assert_eq!(r, Refresh::Overlap { paths: vec!["a.txt".into()] });
}

#[test]
fn stays_when_the_agent_has_commits() {
    let (t, src, ws) = setup();
    let gitdir = ws.dir.join("git");
    let tree = git(&src, &["rev-parse", "HEAD^{tree}"]);
    let base = ws.base().unwrap();
    let commit = git(&src, &["commit-tree", &tree, "-p", &base, "-m", "agent"]);
    fs::write(gitdir.join("HEAD"), format!("{commit}\n")).unwrap();
    advance(&src, "dir/b.txt");
    assert_eq!(ws.refresh(&src.join(".git"), "main", &t.path().join("snap-2")).unwrap(), Refresh::HasCommits);
}
