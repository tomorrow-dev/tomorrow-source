//! Prototype : une base en lecture seule partagée, une couche d'écriture par agent, via FUSE.
//! Usage : tsrc-fs <base> <upper> <mountpoint>
use fuser::{
    FileAttr, FileType, Filesystem, MountOption, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory,
    ReplyEmpty, ReplyEntry, ReplyOpen, ReplyWrite, ReplyXattr, Request, TimeOrNow,
};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Toutes les écritures passent par ce processus : le cache du noyau reste cohérent.
/// Une suppression d'un fichier de la base est enregistrée dans la couche : `<dossier>/.wh.<nom>`.
const WH: &str = ".wh.";

fn wh_marker(rel: &Path) -> PathBuf {
    let name = format!("{WH}{}", rel.file_name().unwrap().to_string_lossy());
    rel.with_file_name(name)
}

fn load_whiteouts(upper: &Path, dir: &Path, out: &mut HashSet<PathBuf>) {
    let Ok(rd) = fs::read_dir(upper.join(dir)) else {
        return;
    };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if let Some(orig) = n.strip_prefix(WH) {
            out.insert(dir.join(orig));
        } else if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            load_whiteouts(upper, &dir.join(&n), out);
        }
    }
}

const TTL: Duration = Duration::from_secs(3600);

struct Layered {
    base: PathBuf,
    upper: PathBuf,
    paths: HashMap<u64, PathBuf>,
    inos: HashMap<PathBuf, u64>,
    next_ino: u64,
    whiteouts: HashSet<PathBuf>,
    handles: HashMap<u64, File>,
    next_fh: u64,
    /// Sans open côté noyau : un descripteur par inode, `true` s'il vise la couche d'écriture.
    fds: HashMap<u64, (File, bool)>,
}

impl Layered {
    fn new(base: PathBuf, upper: PathBuf) -> Self {
        let mut s = Self {
            base,
            upper,
            paths: HashMap::new(),
            inos: HashMap::new(),
            next_ino: 2,
            whiteouts: HashSet::new(),
            handles: HashMap::new(),
            next_fh: 1,
            fds: HashMap::new(),
        };
        load_whiteouts(&s.upper, Path::new(""), &mut s.whiteouts);
        s.paths.insert(1, PathBuf::new());
        s.inos.insert(PathBuf::new(), 1);
        s
    }

    fn ino_for(&mut self, rel: &Path) -> u64 {
        if let Some(i) = self.inos.get(rel) {
            return *i;
        }
        let i = self.next_ino;
        self.next_ino += 1;
        self.paths.insert(i, rel.to_path_buf());
        self.inos.insert(rel.to_path_buf(), i);
        i
    }

    fn rel(&self, ino: u64) -> Option<PathBuf> {
        self.paths.get(&ino).cloned()
    }

    fn hidden(&self, rel: &Path) -> bool {
        rel.ancestors().any(|a| self.whiteouts.contains(a))
    }

    /// Chemin réel : la couche de l'agent d'abord, puis la base.
    fn real(&self, rel: &Path) -> Option<PathBuf> {
        let u = self.upper.join(rel);
        if u.symlink_metadata().is_ok() {
            return Some(u);
        }
        if self.hidden(rel) {
            return None;
        }
        let b = self.base.join(rel);
        b.symlink_metadata().ok().map(|_| b)
    }

    fn copy_up(&self, rel: &Path) -> std::io::Result<PathBuf> {
        let u = self.upper.join(rel);
        if u.symlink_metadata().is_ok() {
            return Ok(u);
        }
        if let Some(p) = rel.parent() {
            if !p.as_os_str().is_empty() {
                self.copy_up(p)?;
            }
        }
        let b = self.base.join(rel);
        let md = b.symlink_metadata()?;
        if md.is_dir() {
            fs::create_dir(&u)?;
            fs::set_permissions(&u, md.permissions())?;
        } else if md.file_type().is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&b)?, &u)?;
        } else {
            fs::copy(&b, &u)?;
        }
        Ok(u)
    }

    fn ensure_parent(&mut self, rel: &Path) -> std::io::Result<()> {
        let p = rel.parent().unwrap_or(Path::new(""));
        if !p.as_os_str().is_empty() {
            self.copy_up(p)?;
        }
        if self.whiteouts.remove(rel) {
            let _ = fs::remove_file(self.upper.join(wh_marker(rel)));
        }
        Ok(())
    }

    fn add_whiteout(&mut self, rel: &Path) -> std::io::Result<()> {
        if let Some(p) = rel.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.copy_up(p)?;
        }
        File::create(self.upper.join(wh_marker(rel)))?;
        self.whiteouts.insert(rel.to_path_buf());
        Ok(())
    }

    fn read_fd(&mut self, ino: u64) -> std::io::Result<&File> {
        if !self.fds.contains_key(&ino) {
            let rel = self.rel(ino).ok_or(std::io::ErrorKind::NotFound)?;
            let real = self.real(&rel).ok_or(std::io::ErrorKind::NotFound)?;
            let upper = real.starts_with(&self.upper);
            let f = OpenOptions::new().read(true).write(upper).open(real)?;
            self.fds.insert(ino, (f, upper));
        }
        Ok(&self.fds[&ino].0)
    }

    fn write_fd(&mut self, ino: u64) -> std::io::Result<&File> {
        if !matches!(self.fds.get(&ino), Some((_, true))) {
            let rel = self.rel(ino).ok_or(std::io::ErrorKind::NotFound)?;
            let u = self.copy_up(&rel)?;
            let f = OpenOptions::new().read(true).write(true).open(u)?;
            self.fds.insert(ino, (f, true));
        }
        Ok(&self.fds[&ino].0)
    }

    fn attr(&mut self, rel: &Path) -> Option<FileAttr> {
        let real = self.real(rel)?;
        let md = real.symlink_metadata().ok()?;
        let ino = self.ino_for(rel);
        Some(to_attr(ino, &md))
    }
}

fn ts(secs: i64, nsec: i64) -> SystemTime {
    if secs >= 0 {
        UNIX_EPOCH + Duration::new(secs as u64, nsec as u32)
    } else {
        UNIX_EPOCH
    }
}

fn to_attr(ino: u64, md: &fs::Metadata) -> FileAttr {
    FileAttr {
        ino,
        size: md.size(),
        blocks: md.blocks(),
        atime: ts(md.atime(), md.atime_nsec()),
        mtime: ts(md.mtime(), md.mtime_nsec()),
        ctime: ts(md.ctime(), md.ctime_nsec()),
        crtime: ts(md.mtime(), md.mtime_nsec()),
        kind: kind(md.file_type()),
        perm: (md.mode() & 0o7777) as u16,
        nlink: md.nlink() as u32,
        uid: md.uid(),
        gid: md.gid(),
        rdev: md.rdev() as u32,
        blksize: 4096,
        flags: 0,
    }
}

fn kind(ft: fs::FileType) -> FileType {
    if ft.is_dir() {
        FileType::Directory
    } else if ft.is_symlink() {
        FileType::Symlink
    } else if ft.is_fifo() {
        FileType::NamedPipe
    } else if ft.is_socket() {
        FileType::Socket
    } else if ft.is_char_device() {
        FileType::CharDevice
    } else if ft.is_block_device() {
        FileType::BlockDevice
    } else {
        FileType::RegularFile
    }
}

fn xattr_reply(value: &[u8], size: u32, reply: ReplyXattr) {
    if size == 0 {
        reply.size(value.len() as u32);
    } else if value.len() > size as usize {
        reply.error(libc::ERANGE);
    } else {
        reply.data(value);
    }
}

fn errno(e: std::io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}

impl Filesystem for Layered {
    fn lookup(&mut self, _r: &Request, parent: u64, name: &OsStr, reply: ReplyEntry) {
        let Some(p) = self.rel(parent) else {
            return reply.error(libc::ENOENT);
        };
        match self.attr(&p.join(name)) {
            Some(a) => reply.entry(&TTL, &a, 0),
            None => reply.error(libc::ENOENT),
        }
    }

    fn getattr(&mut self, _r: &Request, ino: u64, _fh: Option<u64>, reply: ReplyAttr) {
        let Some(p) = self.rel(ino) else {
            return reply.error(libc::ENOENT);
        };
        match self.attr(&p) {
            Some(a) => reply.attr(&TTL, &a),
            None => reply.error(libc::ENOENT),
        }
    }

    fn setattr(
        &mut self,
        _r: &Request,
        ino: u64,
        mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<u64>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<u32>,
        reply: ReplyAttr,
    ) {
        let Some(p) = self.rel(ino) else {
            return reply.error(libc::ENOENT);
        };
        let u = match self.copy_up(&p) {
            Ok(u) => u,
            Err(e) => return reply.error(errno(e)),
        };
        if matches!(self.fds.get(&ino), Some((_, false))) {
            self.fds.remove(&ino);
        }
        let res = (|| -> std::io::Result<()> {
            if let Some(m) = mode {
                fs::set_permissions(&u, fs::Permissions::from_mode(m))?;
            }
            if let Some(s) = size {
                match fh
                    .and_then(|h| self.handles.get(&h))
                    .or(self.fds.get(&ino).map(|(f, _)| f))
                {
                    Some(f) => f.set_len(s)?,
                    None => OpenOptions::new().write(true).open(&u)?.set_len(s)?,
                }
            }
            if let Some(t) = mtime {
                let t = match t {
                    TimeOrNow::Now => SystemTime::now(),
                    TimeOrNow::SpecificTime(t) => t,
                };
                File::options().write(true).open(&u)?.set_modified(t)?;
            }
            Ok(())
        })();
        if let Err(e) = res {
            return reply.error(errno(e));
        }
        match self.attr(&p) {
            Some(a) => reply.attr(&TTL, &a),
            None => reply.error(libc::ENOENT),
        }
    }

    fn readlink(&mut self, _r: &Request, ino: u64, reply: ReplyData) {
        let Some(p) = self.rel(ino) else {
            return reply.error(libc::ENOENT);
        };
        match self.real(&p).map(fs::read_link) {
            Some(Ok(t)) => reply.data(t.as_os_str().as_encoded_bytes()),
            Some(Err(e)) => reply.error(errno(e)),
            None => reply.error(libc::ENOENT),
        }
    }

    // FIFOs and sockets live in the agent's layer; the kernel handles their I/O itself.
    fn mknod(
        &mut self,
        _r: &Request,
        parent: u64,
        name: &OsStr,
        mode: u32,
        umask: u32,
        rdev: u32,
        reply: ReplyEntry,
    ) {
        let Some(p) = self.rel(parent) else {
            return reply.error(libc::ENOENT);
        };
        let rel = p.join(name);
        if let Err(e) = self.ensure_parent(&rel) {
            return reply.error(errno(e));
        }
        let Ok(c) = std::ffi::CString::new(self.upper.join(&rel).as_os_str().as_bytes()) else {
            return reply.error(libc::EINVAL);
        };
        // SAFETY: a valid C string; mknod does not keep the pointer.
        if unsafe { libc::mknod(c.as_ptr(), mode & !umask, libc::dev_t::from(rdev)) } != 0 {
            return reply.error(errno(std::io::Error::last_os_error()));
        }
        match self.attr(&rel) {
            Some(a) => reply.entry(&TTL, &a, 0),
            None => reply.error(libc::EIO),
        }
    }

    // A hard link to a base file first copies it up: both names then share the agent's copy.
    fn link(&mut self, _r: &Request, ino: u64, newparent: u64, newname: &OsStr, reply: ReplyEntry) {
        let (Some(src), Some(p)) = (self.rel(ino), self.rel(newparent)) else {
            return reply.error(libc::ENOENT);
        };
        let rel = p.join(newname);
        let from = match self.copy_up(&src) {
            Ok(f) => f,
            Err(e) => return reply.error(errno(e)),
        };
        if let Err(e) = self
            .ensure_parent(&rel)
            .and_then(|()| fs::hard_link(&from, self.upper.join(&rel)))
        {
            return reply.error(errno(e));
        }
        // Open descriptors on the source may still point at the base copy.
        self.fds.remove(&ino);
        // One kernel inode for both names, as on a real filesystem: the page cache stays shared.
        self.inos.insert(rel.clone(), ino);
        match self.attr(&rel) {
            Some(a) => reply.entry(&TTL, &a, 0),
            None => reply.error(libc::EIO),
        }
    }

    fn setxattr(
        &mut self,
        _r: &Request,
        ino: u64,
        name: &OsStr,
        value: &[u8],
        _flags: i32,
        _position: u32,
        reply: ReplyEmpty,
    ) {
        let Some(rel) = self.rel(ino) else {
            return reply.error(libc::ENOENT);
        };
        match self.copy_up(&rel).and_then(|u| xattr::set(u, name, value)) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn getxattr(&mut self, _r: &Request, ino: u64, name: &OsStr, size: u32, reply: ReplyXattr) {
        let Some(real) = self.rel(ino).and_then(|r| self.real(&r)) else {
            return reply.error(libc::ENOENT);
        };
        match xattr::get(real, name) {
            Ok(Some(v)) => xattr_reply(&v, size, reply),
            Ok(None) => reply.error(libc::ENODATA),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn listxattr(&mut self, _r: &Request, ino: u64, size: u32, reply: ReplyXattr) {
        let Some(real) = self.rel(ino).and_then(|r| self.real(&r)) else {
            return reply.error(libc::ENOENT);
        };
        match xattr::list(real) {
            Ok(names) => {
                let mut buf = Vec::new();
                for n in names {
                    buf.extend_from_slice(n.as_bytes());
                    buf.push(0);
                }
                xattr_reply(&buf, size, reply);
            }
            Err(e) => reply.error(errno(e)),
        }
    }

    fn removexattr(&mut self, _r: &Request, ino: u64, name: &OsStr, reply: ReplyEmpty) {
        let Some(rel) = self.rel(ino) else {
            return reply.error(libc::ENOENT);
        };
        match self.copy_up(&rel).and_then(|u| xattr::remove(u, name)) {
            Ok(()) => reply.ok(),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn mkdir(
        &mut self,
        _r: &Request,
        parent: u64,
        name: &OsStr,
        mode: u32,
        _u: u32,
        reply: ReplyEntry,
    ) {
        let Some(p) = self.rel(parent) else {
            return reply.error(libc::ENOENT);
        };
        let rel = p.join(name);
        if let Err(e) = self.ensure_parent(&rel) {
            return reply.error(errno(e));
        }
        let u = self.upper.join(&rel);
        if let Err(e) = fs::create_dir(&u) {
            return reply.error(errno(e));
        }
        let _ = fs::set_permissions(&u, fs::Permissions::from_mode(mode));
        match self.attr(&rel) {
            Some(a) => reply.entry(&TTL, &a, 0),
            None => reply.error(libc::EIO),
        }
    }

    fn unlink(&mut self, _r: &Request, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        self.remove(parent, name, reply)
    }

    fn rmdir(&mut self, _r: &Request, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        self.remove(parent, name, reply)
    }

    fn symlink(
        &mut self,
        _r: &Request,
        parent: u64,
        link: &OsStr,
        target: &Path,
        reply: ReplyEntry,
    ) {
        let Some(p) = self.rel(parent) else {
            return reply.error(libc::ENOENT);
        };
        let rel = p.join(link);
        if let Err(e) = self.ensure_parent(&rel) {
            return reply.error(errno(e));
        }
        if let Err(e) = std::os::unix::fs::symlink(target, self.upper.join(&rel)) {
            return reply.error(errno(e));
        }
        match self.attr(&rel) {
            Some(a) => reply.entry(&TTL, &a, 0),
            None => reply.error(libc::EIO),
        }
    }

    fn rename(
        &mut self,
        _r: &Request,
        parent: u64,
        name: &OsStr,
        newparent: u64,
        newname: &OsStr,
        _flags: u32,
        reply: ReplyEmpty,
    ) {
        let (Some(p), Some(np)) = (self.rel(parent), self.rel(newparent)) else {
            return reply.error(libc::ENOENT);
        };
        let (from, to) = (p.join(name), np.join(newname));
        if self.real(&from).is_none() {
            return reply.error(libc::ENOENT);
        }
        let res = (|| -> std::io::Result<()> {
            if self.base.join(&from).symlink_metadata().is_ok()
                && self.upper.join(&from).symlink_metadata().is_err()
            {
                copy_tree(&self.base.join(&from), &{
                    self.ensure_parent(&from)?;
                    self.upper.join(&from)
                })?;
            }
            self.ensure_parent(&to)?;
            fs::rename(self.upper.join(&from), self.upper.join(&to))?;
            if self.base.join(&from).symlink_metadata().is_ok() {
                self.add_whiteout(&from)?;
            }
            Ok(())
        })();
        if let Err(e) = res {
            return reply.error(errno(e));
        }
        // Les inodes du sous-arbre déplacé pointent désormais vers le nouveau chemin.
        let moved: Vec<(PathBuf, u64)> = self
            .inos
            .iter()
            .filter(|(k, _)| k.starts_with(&from))
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        for (old, ino) in moved {
            self.fds.remove(&ino);
            let rest = old.strip_prefix(&from).unwrap();
            // `join("")` ajouterait un `/` final : le fichier deviendrait introuvable.
            let new = if rest.as_os_str().is_empty() {
                to.clone()
            } else {
                to.join(rest)
            };
            self.inos.remove(&old);
            self.inos.insert(new.clone(), ino);
            self.paths.insert(ino, new);
        }
        reply.ok()
    }

    fn open(&mut self, _r: &Request, _ino: u64, _flags: i32, reply: ReplyOpen) {
        // ENOSYS : le noyau n'enverra plus ni open ni release (lecture et écriture par inode).
        reply.error(libc::ENOSYS)
    }

    fn create(
        &mut self,
        _r: &Request,
        parent: u64,
        name: &OsStr,
        mode: u32,
        _u: u32,
        flags: i32,
        reply: ReplyCreate,
    ) {
        let Some(p) = self.rel(parent) else {
            return reply.error(libc::ENOENT);
        };
        let rel = p.join(name);
        if let Err(e) = self.ensure_parent(&rel) {
            return reply.error(errno(e));
        }
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(flags & libc::O_TRUNC != 0)
            .mode(mode)
            .open(self.upper.join(&rel));
        match (f, self.attr(&rel)) {
            (Ok(f), Some(a)) => {
                let fh = self.next_fh;
                self.next_fh += 1;
                self.handles.insert(fh, f);
                reply.created(&TTL, &a, 0, fh, fuser::consts::FOPEN_KEEP_CACHE)
            }
            (Err(e), _) => reply.error(errno(e)),
            (_, None) => reply.error(libc::EIO),
        }
    }

    fn read(
        &mut self,
        _r: &Request,
        ino: u64,
        fh: u64,
        off: i64,
        size: u32,
        _f: i32,
        _l: Option<u64>,
        reply: ReplyData,
    ) {
        let f = match self.handles.get(&fh) {
            Some(f) => f,
            None => match self.read_fd(ino) {
                Ok(f) => f,
                Err(e) => return reply.error(errno(e)),
            },
        };
        let mut buf = vec![0; size as usize];
        let mut n = 0;
        while n < buf.len() {
            match f.read_at(&mut buf[n..], off as u64 + n as u64) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) => return reply.error(errno(e)),
            }
        }
        reply.data(&buf[..n])
    }

    fn write(
        &mut self,
        _r: &Request,
        ino: u64,
        fh: u64,
        off: i64,
        data: &[u8],
        _w: u32,
        _f: i32,
        _l: Option<u64>,
        reply: ReplyWrite,
    ) {
        let f = match self.handles.get(&fh) {
            Some(f) => f,
            None => match self.write_fd(ino) {
                Ok(f) => f,
                Err(e) => return reply.error(errno(e)),
            },
        };
        match f.write_all_at(data, off as u64) {
            Ok(()) => reply.written(data.len() as u32),
            Err(e) => reply.error(errno(e)),
        }
    }

    fn flush(&mut self, _r: &Request, _ino: u64, _fh: u64, _l: u64, reply: ReplyEmpty) {
        // ENOSYS : le noyau n'enverra plus de flush à chaque close.
        reply.error(libc::ENOSYS)
    }

    fn fsync(&mut self, _r: &Request, _ino: u64, fh: u64, _d: bool, reply: ReplyEmpty) {
        match self
            .handles
            .get(&fh)
            .or(self.fds.get(&_ino).map(|(f, _)| f))
            .map(|f| f.sync_all())
        {
            Some(Err(e)) => reply.error(errno(e)),
            _ => reply.ok(),
        }
    }

    fn release(
        &mut self,
        _r: &Request,
        _ino: u64,
        fh: u64,
        _f: i32,
        _l: Option<u64>,
        _fl: bool,
        reply: ReplyEmpty,
    ) {
        self.handles.remove(&fh);
        reply.ok()
    }

    fn opendir(&mut self, _r: &Request, _ino: u64, _flags: i32, reply: ReplyOpen) {
        // Le noyau garde le listing en cache ; il est invalidé à chaque modification passée par FUSE.
        reply.opened(
            0,
            fuser::consts::FOPEN_CACHE_DIR | fuser::consts::FOPEN_KEEP_CACHE,
        )
    }

    fn readdir(
        &mut self,
        _r: &Request,
        ino: u64,
        _fh: u64,
        offset: i64,
        mut reply: ReplyDirectory,
    ) {
        let Some(p) = self.rel(ino) else {
            return reply.error(libc::ENOENT);
        };
        let mut names: Vec<(std::ffi::OsString, FileType)> = Vec::new();
        let mut seen = HashSet::new();
        let upper_dir = self.upper.join(&p);
        let base_dir = (!self.hidden(&p)).then(|| self.base.join(&p));
        for dir in std::iter::once(Some(upper_dir))
            .chain(std::iter::once(base_dir))
            .flatten()
        {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let n = e.file_name();
                if n.as_encoded_bytes().starts_with(WH.as_bytes())
                    || !seen.insert(n.clone())
                    || self.whiteouts.contains(&p.join(&n))
                {
                    continue;
                }
                let ft = match e.file_type() {
                    Ok(t) => kind(t),
                    _ => FileType::RegularFile,
                };
                names.push((n, ft));
            }
        }
        let mut entries = vec![
            (ino, FileType::Directory, ".".into()),
            (ino, FileType::Directory, "..".into()),
        ];
        for (n, ft) in names {
            let i = self.ino_for(&p.join(&n));
            entries.push((i, ft, n));
        }
        for (i, (ino, ft, name)) in entries.into_iter().enumerate().skip(offset as usize) {
            if reply.add(ino, (i + 1) as i64, ft, &name) {
                break;
            }
        }
        reply.ok()
    }
}

impl Layered {
    fn remove(&mut self, parent: u64, name: &OsStr, reply: ReplyEmpty) {
        let Some(p) = self.rel(parent) else {
            return reply.error(libc::ENOENT);
        };
        let rel = p.join(name);
        if self.real(&rel).is_none() {
            return reply.error(libc::ENOENT);
        }
        if let Some(ino) = self.inos.get(&rel) {
            self.fds.remove(ino);
        }
        let u = self.upper.join(&rel);
        if let Ok(md) = u.symlink_metadata() {
            let r = if md.is_dir() {
                fs::remove_dir_all(&u)
            } else {
                fs::remove_file(&u)
            };
            if let Err(e) = r {
                return reply.error(errno(e));
            }
        }
        if self.base.join(&rel).symlink_metadata().is_ok() {
            if let Err(e) = self.add_whiteout(&rel) {
                return reply.error(errno(e));
            }
        }
        reply.ok()
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let md = from.symlink_metadata()?;
    if md.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
    } else if md.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 4 {
        eprintln!("usage: tsrc-fs <base> <upper> <mountpoint>");
        std::process::exit(2);
    }
    // Un descripteur ouvert par fichier lu : relever la limite au maximum autorisé.
    unsafe {
        let mut l = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut l);
        l.rlim_cur = l.rlim_max;
        libc::setrlimit(libc::RLIMIT_NOFILE, &l);
    }
    let fs = Layered::new(a[1].clone().into(), a[2].clone().into());
    let opts = [
        MountOption::FSName("tsrc".into()),
        MountOption::DefaultPermissions,
    ];
    fuser::mount2(fs, &a[3], &opts).unwrap();
}
