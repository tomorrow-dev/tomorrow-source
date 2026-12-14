use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context;

use crate::error::{Result, ensure};
use crate::layer::Layer;
use crate::workspace::Workspace;

/// First argument of a re-execution of the host binary as the namespace helper ([`run_helper`]).
pub(crate) const HELPER: &str = "__tsrc-ws-helper";

impl Workspace {
    /// A command that runs `cmd` in the workspace, safe to spawn from a multi-threaded process: it re-executes the
    /// current binary (`/proc/self/exe`) as a helper, which enters the namespaces in a fresh single-threaded process
    /// and then behaves as [`Workspace::run`]. Nothing runs between fork and exec. The host binary must call
    /// [`run_helper`] at the top of `main`, before any thread starts. The helper exits with the command's code, or
    /// 125 after printing the error if the workspace cannot be set up, 127 if the command does not exist.
    #[must_use]
    pub fn command<S: AsRef<OsStr>>(
        &self,
        layers: &[Layer],
        cmd: &[S],
        fuse_binary: &Path,
        env: &[(String, String)],
    ) -> Command {
        let mut c = helper_command("run", self);
        // Inherited by the helper, which passes its environment on to the command.
        c.envs(env.iter().cloned());
        c.arg(fuse_binary).arg(layers.len().to_string());
        for l in layers {
            c.arg(&l.dir).arg(&l.base);
        }
        c.args(cmd);
        c
    }

    /// A command that moves the workspace to FUSE ([`Workspace::switch_to_fuse`]) from a helper process, like
    /// [`Workspace::command`].
    #[must_use]
    pub fn switch_command(&self) -> Command {
        helper_command("switch", self)
    }

    /// A command that deletes the workspace ([`Workspace::destroy`]) from a helper process, like
    /// [`Workspace::command`].
    #[must_use]
    pub fn destroy_command(&self) -> Command {
        helper_command("destroy", self)
    }
}

pub(crate) fn helper_command(action: &str, ws: &Workspace) -> Command {
    let mut c = Command::new("/proc/self/exe");
    c.arg(HELPER).arg(action).arg(&ws.dir).arg(&ws.work);
    c
}

/// What a helper process was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HelperCall {
    Run { ws: PathBuf, work: PathBuf, fuse: PathBuf, layers: Vec<Layer>, cmd: Vec<OsString> },
    Destroy { ws: PathBuf, work: PathBuf },
    Switch { ws: PathBuf, work: PathBuf },
}

impl HelperCall {
    /// Parse the arguments after [`HELPER`]; `None` if the process is not a helper.
    fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Result<Self>> {
        if args.next().as_deref() != Some(OsStr::new(HELPER)) {
            return None;
        }
        Some((|| {
            let mut next = |what: &str| args.next().with_context(|| format!("helper: missing {what}"));
            let action = next("action")?;
            let (ws, work) = (PathBuf::from(next("workspace")?), PathBuf::from(next("work")?));
            if action == "destroy" {
                return Ok(Self::Destroy { ws, work });
            }
            if action == "switch" {
                return Ok(Self::Switch { ws, work });
            }
            ensure!(action == "run", "helper: unknown action {}", action.display());
            let fuse = PathBuf::from(next("fuse binary")?);
            let n: usize = next("layer count")?.to_str().context("helper: layer count")?.parse()?;
            let mut layers = Vec::with_capacity(n);
            for _ in 0..n {
                layers.push(Layer { dir: next("layer dir")?.into(), base: next("layer base")?.into() });
            }
            Ok(Self::Run { ws, work, fuse, layers, cmd: args.collect() })
        })())
    }

    fn execute(self) -> Result<i32> {
        match self {
            Self::Run { ws, work, fuse, layers, cmd } => Workspace::open(ws, work).run(&layers, &cmd, &fuse, &[]),
            Self::Destroy { ws, work } => Workspace::open(ws, work).destroy().map(|()| 0),
            Self::Switch { ws, work } => Workspace::open(ws, work).switch_to_fuse().map(|()| 0),
        }
    }
}

/// Serve a [`Workspace::command`] or [`Workspace::destroy_command`]: call first in `main`, before any thread starts.
/// Returns `None` if this process is not a helper, else the exit code to leave with.
#[must_use]
pub fn run_helper() -> Option<i32> {
    let call = HelperCall::parse(std::env::args_os().skip(1))?;
    Some(match call.and_then(HelperCall::execute) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tsrc-ws: {e:#}");
            // As a shell does: 127 when the command does not exist, 125 when the workspace cannot be set up.
            if matches!(e, crate::Error::CommandNotFound { .. }) { 127 } else { 125 }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_arguments_round_trip() {
        let ws = Workspace::open("/ws dir", "/tmp/w");
        let layers = [Layer { dir: "target".into(), base: "/warm/a b".into() }];
        let c = ws.command(&layers, &["sh", "-c", "echo hi"], Path::new("tsrc-fuse"), &[]);
        assert_eq!(c.get_program(), "/proc/self/exe");
        let call = HelperCall::parse(c.get_args().map(OsStr::to_os_string)).unwrap().unwrap();
        assert_eq!(
            call,
            HelperCall::Run {
                ws: "/ws dir".into(),
                work: "/tmp/w".into(),
                fuse: "tsrc-fuse".into(),
                layers: layers.to_vec(),
                cmd: vec!["sh".into(), "-c".into(), "echo hi".into()],
            }
        );
        let d = ws.destroy_command();
        let call = HelperCall::parse(d.get_args().map(OsStr::to_os_string)).unwrap().unwrap();
        assert_eq!(call, HelperCall::Destroy { ws: "/ws dir".into(), work: "/tmp/w".into() });
        let s = ws.switch_command();
        let call = HelperCall::parse(s.get_args().map(OsStr::to_os_string)).unwrap().unwrap();
        assert_eq!(call, HelperCall::Switch { ws: "/ws dir".into(), work: "/tmp/w".into() });
        assert!(HelperCall::parse(["ws".into()].into_iter()).is_none());
    }
}
