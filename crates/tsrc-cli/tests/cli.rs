//! The `tsrc` binary, end to end. Tests that mount a workspace need unprivileged user namespaces, and the budget test
//! needs systemd's user manager: without them they say so and pass, so the suite runs anywhere.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// A repository with one commit and its `tsrc.toml`, and the environment every `tsrc` here runs with.
struct Repo {
    dir: tempfile::TempDir,
    runtime: PathBuf,
}

impl Repo {
    fn new(toml: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        fs::create_dir_all(&runtime).unwrap();
        let repo = Self { dir, runtime };
        fs::create_dir_all(repo.src()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        fs::write(repo.src().join("tsrc.toml"), toml).unwrap();
        fs::write(repo.src().join("a.txt"), "a\n").unwrap();
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-qm", "init"]);
        repo
    }

    fn src(&self) -> PathBuf {
        self.dir.path().join("src")
    }

    fn git(&self, args: &[&str]) {
        let ok = Command::new("git")
            .current_dir(self.src())
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// `tsrc` in the repository, with admission slots of its own.
    fn tsrc(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_tsrc"));
        c.current_dir(self.src())
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env_remove("TSRC_CONFIG")
            .env_remove("TSRC_LAYERS");
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.tsrc().args(args).stdin(Stdio::null()).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "tsrc {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }
}

/// Whether workspaces can be mounted here; says why not otherwise.
fn can_mount() -> bool {
    let ok = Command::new("unshare").args(["-Ur", "true"]).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if !ok {
        eprintln!("skipped: no unprivileged user namespaces here");
    }
    ok
}

fn stop_all(repo: &Repo, names: &[&str]) {
    for n in names {
        let _ = repo.run(&["ws", "stop", n]);
    }
}

#[test]
fn help_describes_each_command() {
    let help =
        String::from_utf8(Command::new(env!("CARGO_BIN_EXE_tsrc")).arg("--help").output().unwrap().stdout).unwrap();
    let line = |cmd: &str| help.lines().find(|l| l.trim_start().starts_with(cmd)).unwrap_or_default().to_owned();
    assert!(line("integrate").contains("Integrate the current work"), "{help}");
    assert!(line("log").contains("operation log"), "{help}");
    assert!(help.contains("125 when tsrc itself fails"), "{help}");
}

#[test]
fn tsrc_failures_exit_125() {
    let repo = Repo::new("");
    let victim = repo.dir.path().join("victim");
    fs::create_dir_all(&victim).unwrap();
    fs::write(victim.join("keep.txt"), "k").unwrap();
    let out = repo.run(&["ws", "destroy", victim.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(125));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not a tsrc workspace"));
    assert!(victim.join("keep.txt").exists());
    assert_eq!(repo.run(&["ws", "status", "Not A Name"]).status.code(), Some(125));
}

#[test]
fn gc_works_in_a_fresh_repository() {
    let repo = Repo::new("");
    assert_eq!(repo.ok(&["ws", "gc"]), "");
}

#[test]
fn a_workspace_from_create_to_destroy() {
    if !can_mount() {
        return;
    }
    let repo = Repo::new("[env]\nTEST_DB = \"app_${ws}_${ws_index}\"\n");
    let dir = repo.ok(&["ws", "create", "w1", "--branch", "feat"]);
    assert!(dir.trim().ends_with(".git/tsrc/workspaces/w1"), "{dir}");
    assert_eq!(
        repo.run(&["ws", "create", "w2", "--branch", "feat"]).status.code(),
        Some(125),
        "one checkout per branch"
    );

    // A command's own exit code comes back as is, 127 when it does not exist; bad limits are tsrc's error.
    assert_eq!(repo.run(&["ws", "run", "w1", "sh", "-c", "exit 7"]).status.code(), Some(7));
    assert_eq!(repo.run(&["ws", "run", "w1", "no-such-command"]).status.code(), Some(127));
    assert_eq!(repo.run(&["ws", "run", "w1", "--cpu", "abc", "--", "true"]).status.code(), Some(125));
    assert_eq!(repo.run(&["ws", "no-such-subcommand"]).status.code(), Some(2));
    assert_eq!(repo.ok(&["ws", "run", "w1", "printenv", "TEST_DB"]), "app_w1_1\n");
    repo.ok(&["ws", "run", "w1", "sh", "-c", "echo b > b.txt"]);
    assert!(repo.ok(&["ws", "status", "w1"]).contains("\n  b.txt"));

    // Held: exec by name, and nothing changes the workspace underneath.
    let held = repo.ok(&["ws", "hold", "w1", "--detach"]);
    assert!(held.lines().nth(1).unwrap_or_default().ends_with("/tmp/tsrc-work"), "{held}");
    assert_eq!(repo.ok(&["ws", "exec", "w1", "--", "cat", "b.txt"]), "b\n");
    assert_eq!(repo.ok(&["ws", "exec", "w1", "--", "git", "branch", "--show-current"]), "feat\n");
    assert_eq!(repo.run(&["ws", "destroy", "w1"]).status.code(), Some(125));
    assert_eq!(repo.run(&["ws", "refresh", "w1", "main"]).status.code(), Some(125));
    let list = repo.ok(&["ws", "list", "--json"]);
    assert!(list.contains(r#""name":"w1""#) && !list.contains(r#""holder":null"#), "{list}");

    repo.ok(&["ws", "stop", "w1"]);
    assert!(repo.ok(&["ws", "list", "--json"]).contains(r#""holder":null"#));
    repo.ok(&["ws", "destroy", "w1"]);
    assert_eq!(repo.ok(&["ws", "list"]).lines().count(), 1, "only the header is left");
}

#[test]
fn config_flag_replaces_the_repository_file() {
    if !can_mount() {
        return;
    }
    let repo = Repo::new("[env]\nFROM = \"repo\"\n");
    let other = repo.dir.path().join("other.toml");
    fs::write(&other, "[env]\nFROM = \"flag\"\n").unwrap();
    repo.ok(&["ws", "create", "w"]);
    assert_eq!(repo.ok(&["ws", "run", "w", "printenv", "FROM"]), "repo\n");
    assert_eq!(repo.ok(&["--config", other.to_str().unwrap(), "ws", "run", "w", "printenv", "FROM"]), "flag\n");
    repo.ok(&["ws", "destroy", "w"]);
}

#[test]
fn warm_layers_live_under_the_state_root() {
    if !can_mount() {
        return;
    }
    let repo =
        Repo::new("[[build.layer]]\ndir = \"out\"\nwarm = \"mkdir -p out && echo warm > out/x\"\nkey = [\"a.txt\"]\n");
    let layers = repo.ok(&["ws", "warm"]);
    assert!(layers.trim().starts_with("out=") && layers.contains(".git/tsrc/warm/out-"), "{layers}");
    repo.ok(&["ws", "create", "w"]);
    assert_eq!(repo.ok(&["ws", "run", "w", "--layer", layers.trim(), "cat", "out/x"]), "warm\n");
    assert!(repo.ok(&["ws", "list"]).contains("out:fresh"));
    repo.ok(&["ws", "destroy", "w"]);
}

#[test]
fn heavy_commands_take_turns() {
    if !can_mount() {
        return;
    }
    let repo = Repo::new("[admission]\nheavy = [\"sleep\"]\nslots = 1\nmin_available = \"1M\"\n");
    repo.ok(&["ws", "create", "w"]);
    repo.ok(&["ws", "hold", "w", "--detach"]);
    let first = repo.tsrc().args(["ws", "exec", "w", "--", "sleep", "2"]).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let start = Instant::now();
    let second = repo.run(&["ws", "exec", "w", "--", "sleep", "0"]);
    assert!(second.status.success());
    assert!(start.elapsed() >= Duration::from_millis(1000), "the second waited for the slot");
    assert!(String::from_utf8_lossy(&second.stderr).contains("waiting for one of 1 slots"));
    let _ = first.wait_with_output();
    stop_all(&repo, &["w"]);
    repo.ok(&["ws", "destroy", "w"]);
}

#[test]
fn a_budget_holds_every_exec() {
    if !can_mount() {
        return;
    }
    let systemd = Command::new("systemctl").args(["--user", "show-environment"]).stdout(Stdio::null()).status();
    if !systemd.is_ok_and(|s| s.success()) {
        eprintln!("skipped: no systemd user manager here");
        return;
    }
    let repo = Repo::new("");
    repo.ok(&["ws", "create", "w"]);
    repo.ok(&["ws", "hold", "w", "--detach", "--memory", "200M"]);
    let alloc = |mb: u32| {
        let script = format!("b = bytearray({mb} * 1024 * 1024); b[::4096] = b'x' * len(b[::4096])");
        repo.run(&["ws", "exec", "w", "--", "python3", "-c", &script]).status.success()
    };
    assert!(alloc(50), "within the budget");
    assert!(!alloc(400), "over the budget, the command is killed");
    assert!(alloc(50), "the holder survived");
    stop_all(&repo, &["w"]);
    repo.ok(&["ws", "destroy", "w"]);
}
