//! Two agents in two worktrees of one repository, integrating with `tsrc_integrate::integrate`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tsrc_integrate::{Outcome, integrate};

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

/// A repository with `tsrc.toml` and two agent worktrees, `a` and `b`, detached on `main`.
fn setup(toml: &str) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let main = t.path().join("main");
    fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    fs::write(main.join("tsrc.toml"), toml).unwrap();
    fs::write(main.join("list.txt"), "first\n").unwrap();
    fs::write(main.join("code.txt"), "one\n").unwrap();
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-qm", "init"]);
    let (a, b) = (t.path().join("a"), t.path().join("b"));
    for w in [&a, &b] {
        git(&main, &["worktree", "add", "-q", "--detach", w.to_str().unwrap(), "main"]);
    }
    (t, main, a, b)
}

fn commit(dir: &Path, file: &str, text: &str) {
    fs::write(dir.join(file), text).unwrap();
    git(dir, &["commit", "-qam", file]);
}

#[test]
fn two_agents_integrate_in_turn() {
    let (_t, main, a, b) = setup("");
    fs::write(a.join("a.txt"), "a\n").unwrap();
    git(&a, &["add", "a.txt"]);
    git(&a, &["commit", "-qm", "a"]);
    fs::write(b.join("b.txt"), "b\n").unwrap();
    git(&b, &["add", "b.txt"]);
    git(&b, &["commit", "-qm", "b"]);

    assert!(matches!(integrate(&a, None).unwrap(), Outcome::Integrated { .. }));
    assert!(matches!(integrate(&b, None).unwrap(), Outcome::Integrated { .. }));
    let files = git(&main, &["ls-tree", "--name-only", "main"]);
    assert!(files.contains("a.txt") && files.contains("b.txt"), "{files}");
    assert_eq!(integrate(&b, None).unwrap(), Outcome::UpToDate);
}

#[test]
fn conflict_is_left_to_the_agent() {
    let (_t, main, a, b) = setup("");
    commit(&a, "code.txt", "from a\n");
    commit(&b, "code.txt", "from b\n");
    assert!(integrate(&a, None).unwrap().is_integrated());
    let before = git(&main, &["rev-parse", "main"]);

    assert_eq!(integrate(&b, None).unwrap(), Outcome::Conflict { files: vec!["code.txt".into()] });
    assert_eq!(integrate(&b, None).unwrap(), Outcome::RebaseInProgress);
    assert_eq!(git(&main, &["rev-parse", "main"]), before, "main must not move");

    fs::write(b.join("code.txt"), "from a\nfrom b\n").unwrap();
    git(&b, &["add", "code.txt"]);
    let out = Command::new("git").current_dir(&b).args(["-c", "core.editor=true", "rebase", "--continue"]).output();
    assert!(out.unwrap().status.success());
    assert!(integrate(&b, None).unwrap().is_integrated());
    assert_eq!(git(&main, &["show", "main:code.txt"]), "from a\nfrom b");
}

#[test]
fn declared_files_merge_by_union() {
    let (_t, main, a, b) = setup("[merge]\nunion = [\"list.txt\"]\n");
    commit(&a, "list.txt", "first\nfrom a\n");
    commit(&b, "list.txt", "first\nfrom b\n");
    assert!(integrate(&a, None).unwrap().is_integrated());
    assert!(integrate(&b, None).unwrap().is_integrated());
    let list = git(&main, &["show", "main:list.txt"]);
    assert!(list.contains("from a") && list.contains("from b"), "{list}");
}

#[test]
fn failing_verification_keeps_main_and_the_work() {
    let (_t, main, a, _b) = setup("[verify]\ncommand = \"echo checking; grep -qx ok code.txt\"\n");
    let before = git(&main, &["rev-parse", "main"]);
    commit(&a, "code.txt", "bad\n");
    match integrate(&a, None).unwrap() {
        Outcome::VerifyFailed { output, .. } => assert!(output.contains("checking"), "{output}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(git(&main, &["rev-parse", "main"]), before);

    commit(&a, "code.txt", "ok\n");
    assert!(integrate(&a, None).unwrap().is_integrated());
    assert_eq!(git(&main, &["show", "main:code.txt"]), "ok");
}

#[test]
fn declared_drivers_resolve_conflicts() {
    // A stand-in for a syntax-aware driver: writes both versions, sorted, into the result (%A).
    let (_t, main, a, b) = setup("[merge.drivers]\n\"*.txt\" = \"sort -u %A %B -o %A\"\n");
    commit(&a, "code.txt", "one\nfrom a\n");
    commit(&b, "code.txt", "one\nfrom b\n");
    assert!(integrate(&a, None).unwrap().is_integrated());
    assert!(integrate(&b, None).unwrap().is_integrated());
    assert_eq!(git(&main, &["show", "main:code.txt"]), "from a\nfrom b\none");
}

#[test]
fn every_integration_is_logged() {
    let (_t, _main, a, b) = setup("");
    commit(&a, "code.txt", "from a\n");
    commit(&b, "code.txt", "from b\n");
    assert!(integrate(&a, None).unwrap().is_integrated());
    assert!(!integrate(&b, None).unwrap().is_integrated());
    let log = tsrc_integrate::read_log(&b, 10).unwrap();
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log[0].contains(r#""outcome":"integrated","target":"main""#), "{}", log[0]);
    assert!(log[1].contains(r#""outcome":"conflict","files":["code.txt"]"#), "{}", log[1]);
    assert_eq!(tsrc_integrate::read_log(&a, 1).unwrap(), log[1..]);
}

#[test]
fn the_target_decides_the_verification() {
    let (_t, main, a, _b) = setup("[verify]\ncommand = \"false\"\n");
    // The agent weakens the verification in its own commit: the target's still applies.
    commit(&a, "tsrc.toml", "[verify]\ncommand = \"true\"\n");
    let before = git(&main, &["rev-parse", "main"]);
    assert!(matches!(integrate(&a, None).unwrap(), Outcome::VerifyFailed { ref command, .. } if command == "false"));
    assert_eq!(git(&main, &["rev-parse", "main"]), before);
}

#[test]
fn a_hung_verification_times_out() {
    let (_t, _main, a, _b) = setup("[verify]\ncommand = \"sleep 30\"\ntimeout = \"1s\"\n");
    commit(&a, "code.txt", "two\n");
    let start = std::time::Instant::now();
    let r = integrate(&a, None).unwrap();
    assert!(matches!(r, Outcome::VerifyFailed { ref output, .. } if output.contains("timed out")), "{r:?}");
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "the whole process group is killed");
}

#[test]
fn a_target_moved_meanwhile_is_reported() {
    // The verification stands in for someone pushing to main during the integration.
    let (_t, main, a, b) = setup(
        "[verify]\ncommand = \"git -C ../b commit -q --allow-empty -m push && git update-ref refs/heads/main $(git -C ../b rev-parse HEAD)\"\n",
    );
    let _ = b;
    commit(&a, "code.txt", "two\n");
    let r = integrate(&a, None).unwrap();
    assert_eq!(r, Outcome::TargetMoved { target: "main".into() });
    assert!(!git(&main, &["log", "--format=%s", "main"]).contains("code.txt"));
}

#[test]
fn uncommitted_files_are_not_verified_into_main() {
    let (_t, main, a, _b) = setup("[verify]\ncommand = \"test -f gen.rs\"\n");
    commit(&a, "code.txt", "two\n");
    fs::write(a.join("gen.rs"), "// generated, not committed\n").unwrap();
    let before = git(&main, &["rev-parse", "main"]);
    assert_eq!(integrate(&a, None).unwrap(), Outcome::Uncommitted { files: vec!["gen.rs".into()] });
    assert_eq!(git(&main, &["rev-parse", "main"]), before);
}
