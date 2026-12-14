use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// A build layer: `dir` (relative to the workspace root) is an overlay over the warm, read-only `base`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub(crate) dir: PathBuf,
    pub(crate) base: PathBuf,
}

impl Layer {
    /// The layer `dir` (relative to the workspace root) over the warm build `base`.
    ///
    /// # Errors
    /// If `dir` is not a relative path inside the workspace.
    pub fn new(dir: impl Into<PathBuf>, base: impl Into<PathBuf>) -> Result<Self> {
        let (dir, base) = (dir.into(), base.into());
        Self::parse(&format!("{}={}", dir.display(), base.display()))
    }

    /// The directory, relative to the workspace root.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The warm build mounted read-only under it.
    #[must_use]
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Parse `dir=/path/to/base`.
    ///
    /// # Errors
    /// If the text has no `=`, or the directory is empty or not relative.
    pub fn parse(text: &str) -> Result<Self> {
        let invalid = |reason| Error::InvalidLayer { text: text.to_owned(), reason };
        let (dir, base) = text.split_once('=').ok_or_else(|| invalid("expected dir=base"))?;
        if dir.is_empty() || !Path::new(dir).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
            return Err(invalid("dir must be a relative path inside the workspace, without `.` or `..`"));
        }
        Ok(Self { dir: dir.into(), base: base.into() })
    }

    /// Parse a whitespace-separated list, as in `TSRC_LAYERS`.
    ///
    /// # Errors
    /// If one of the layers does not parse.
    pub fn parse_list(text: &str) -> Result<Vec<Self>> {
        text.split_whitespace().map(Self::parse).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_layers() {
        let l = Layer::parse_list(" target=/warm/t  node_modules=/warm/nm ").unwrap();
        assert_eq!(
            l,
            vec![
                Layer { dir: "target".into(), base: "/warm/t".into() },
                Layer { dir: "node_modules".into(), base: "/warm/nm".into() },
            ]
        );
        assert!(Layer::parse("target").is_err());
        assert!(Layer::parse("/abs=/x").is_err());
        assert!(Layer::parse("=/x").is_err());
        assert!(Layer::parse("../x=/x").is_err());
        assert!(Layer::parse("a/../../x=/x").is_err());
        assert!(Layer::parse("./x=/x").is_err());
    }
}
