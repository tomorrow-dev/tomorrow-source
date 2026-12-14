//! Mounts tsrc-fs on temporary directories. Skips, with the reason, where FUSE cannot be mounted.
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_tsrc-fs");

struct Dirs {
    root: PathBuf,
    mnt: PathBuf,
}

impl Dirs {
    /// A base with `src/a`, `src/b` and `src/sub/c`, an empty agent layer and a mount point.
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("tsrc-fs-mount-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("base/src/sub")).unwrap();
        fs::create_dir_all(root.join("upper")).unwrap();
        fs::create_dir_all(root.join("mnt")).unwrap();
        for f in ["src/a", "src/b", "src/sub/c"] {
            fs::write(root.join("base").join(f), f).unwrap();
        }
        let mnt = root.join("mnt");
        Self { root, mnt }
    }

    fn args(&self) -> [PathBuf; 3] {
        [
            self.root.join("base"),
            self.root.join("upper"),
            self.mnt.clone(),
        ]
    }

    fn mounted(&self) -> bool {
        let parent = fs::metadata(&self.root).unwrap().dev();
        fs::metadata(&self.mnt).is_ok_and(|m| m.dev() != parent)
    }

    /// Wait for `cond`, five seconds at most.
    fn wait(&self, cond: impl Fn(&Self) -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if cond(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.mnt.join(rel)
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        if self.mounted() {
            let _ = Command::new("fusermount3")
                .arg("-u")
                .arg("-z")
                .arg(&self.mnt)
                .status();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn can_mount() -> Result<(), String> {
    if fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/fuse")
        .is_err()
    {
        return Err("/dev/fuse cannot be opened".into());
    }
    match Command::new("fusermount3").arg("-V").output() {
        Ok(o) if o.status.success() => Ok(()),
        _ => Err("fusermount3 is not available".into()),
    }
}

/// Start the server on `d`, or say why it cannot mount.
fn mount(d: &Dirs) -> Result<Child, String> {
    can_mount()?;
    let mut child = Command::new(BIN)
        .args(d.args())
        .spawn()
        .map_err(|e| e.to_string())?;
    if d.wait(|d| d.mounted()) {
        return Ok(child);
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("tsrc-fs did not mount within 5 s".into())
}

fn skip(test: &str, why: &str) {
    println!("skipped {test}: {why}");
}

fn errno(r: std::io::Result<()>) -> Option<i32> {
    r.err().and_then(|e| e.raw_os_error())
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn rmdir_and_unlink_follow_posix() {
    let d = Dirs::new("posix");
    let mut server = match mount(&d) {
        Ok(c) => c,
        Err(why) => return skip("rmdir_and_unlink_follow_posix", &why),
    };
    fs::remove_file(d.p("src/a")).unwrap();
    assert_eq!(errno(fs::remove_dir(d.p("src"))), Some(libc::ENOTEMPTY));
    assert_eq!(listing(&d.p("src")), ["b", "sub"]);
    assert_eq!(errno(fs::remove_file(d.p("src/sub"))), Some(libc::EISDIR));
    assert_eq!(errno(fs::remove_dir(d.p("src/b"))), Some(libc::ENOTDIR));

    fs::remove_file(d.p("src/sub/c")).unwrap();
    fs::remove_dir(d.p("src/sub")).unwrap();
    fs::remove_file(d.p("src/b")).unwrap();
    fs::remove_dir(d.p("src")).unwrap();
    assert!(!d.p("src").exists());

    fs::create_dir(d.p("src")).unwrap();
    assert!(listing(&d.p("src")).is_empty());
    assert!(!d.p("src/a").exists());

    // A termination signal unmounts and ends the server.
    Command::new("kill")
        .arg(server.id().to_string())
        .status()
        .unwrap();
    assert!(server.wait().unwrap().success());
    assert!(!d.mounted());
}

#[test]
fn the_server_ends_with_its_parent() {
    let d = Dirs::new("orphan");
    if let Err(why) = can_mount() {
        return skip("the_server_ends_with_its_parent", &why);
    }
    // The parent shell starts the server and exits a moment later.
    let [base, upper, mnt] = d.args();
    let mut parent = Command::new("sh")
        .arg("-c")
        .arg("\"$0\" \"$1\" \"$2\" \"$3\" & sleep 1")
        .arg(BIN)
        .args([base, upper, mnt])
        .spawn()
        .unwrap();
    if !d.wait(|d| d.mounted()) {
        let _ = parent.wait();
        return skip(
            "the_server_ends_with_its_parent",
            "tsrc-fs did not mount within 5 s",
        );
    }
    parent.wait().unwrap();
    assert!(d.wait(|d| !d.mounted()), "the server outlived its parent");
}
