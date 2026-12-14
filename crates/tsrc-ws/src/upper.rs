use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::error::Result;

/// Paths the agent wrote, deleted or replaced, relative to the workspace root: every non-directory entry of the
/// upper layer, whiteouts (overlayfs devices or tsrc-fs `.wh.` markers) as the path they hide, and opaque directories
/// as a whole. `.git` is the workspace's own and is skipped.
pub(crate) fn touched_paths(upper: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let dir = upper.join(rel);
    if rel.as_os_str().is_empty() {
        // The root is never opaque.
    } else if xattr::get(&dir, OPAQUE)?.as_deref() == Some(b"y") {
        out.push(rel.to_path_buf());
        return Ok(());
    }
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if rel.as_os_str().is_empty() && name == ".git" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            touched_paths(upper, &rel.join(&name), out)?;
        } else if let Some(hidden) = name.to_str().and_then(|n| n.strip_prefix(".wh.")) {
            out.push(rel.join(hidden));
        } else {
            out.push(rel.join(&name));
        }
    }
    Ok(())
}

pub(crate) fn convert_upper(upper: &Path, lower: &Path, rel: &Path) -> Result<()> {
    let dir = upper.join(rel);
    let mut present = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let name = entry.file_name();
        if meta.file_type().is_char_device() && meta.rdev() == 0 {
            fs::remove_file(entry.path())?;
            fs::write(dir.join(whiteout(&name)), "")?;
        } else if meta.is_dir() {
            convert_upper(upper, lower, &rel.join(&name))?;
        }
        present.push(name);
    }
    if xattr::get(&dir, OPAQUE)?.as_deref() == Some(b"y") {
        if let Ok(base) = fs::read_dir(lower.join(rel)) {
            for entry in base {
                let name = entry?.file_name();
                if !present.contains(&name) {
                    fs::write(dir.join(whiteout(&name)), "")?;
                }
            }
        }
        xattr::remove(&dir, OPAQUE)?;
    }
    Ok(())
}

pub(crate) const OPAQUE: &str = "user.overlay.opaque";

pub(crate) fn whiteout(name: &OsStr) -> OsString {
    let mut w = OsString::from(".wh.");
    w.push(name);
    w
}
