#!/usr/bin/env python3
"""Suite de conformité par comportement (item 1h).

Exécutée dans le répertoire courant, qui doit contenir les fixtures de `conformance.sh` (fichiers
venus de la base). Chaque test exerce un comportement de système de fichiers dont dépendent des
outils de tous les langages, et rend une valeur comparable. Le pilote compare les sorties obtenues
dans une copie normale et dans un espace tomorrow-source : toute différence est un défaut.
"""
import ctypes
import fcntl
import json
import mmap
import os
import select
import socket
import sqlite3
import stat
import struct
import subprocess
import sys

R = {}


def test(fn):
    try:
        R[fn.__name__] = fn()
    except Exception as e:  # le comportement observé, erreur comprise, est le résultat à comparer
        R[fn.__name__] = f"EXC {type(e).__name__}: {getattr(e, 'errno', '')}"
    return fn


@test
def write_base_file():
    with open("base/file.txt", "a") as f:
        f.write("more\n")
    return open("base/file.txt").read()


@test
def atomic_replace_base_file():
    # Écriture atomique (éditeurs, gestionnaires de paquets) : fichier temporaire + rename par-dessus.
    with open("base/replace.tmp", "w") as f:
        f.write("new\n")
    os.replace("base/replace.tmp", "base/replace.txt")
    return open("base/replace.txt").read()


@test
def rename_base_directory():
    # Sans redirect_dir, overlayfs renvoie EXDEV : les outils qui appellent rename() sans repli échouent.
    os.rename("base/dir", "base/dir-renamed")
    return sorted(os.listdir("base/dir-renamed"))


@test
def rename_new_directory():
    os.makedirs("new/a/b")
    os.rename("new/a", "new/c")
    return os.path.isdir("new/c/b")


@test
def delete_and_recreate_base_directory():
    subprocess.run(["rm", "-rf", "base/tree"], check=True)
    os.makedirs("base/tree")
    return os.listdir("base/tree")


@test
def hardlink_base_file():
    os.link("base/link-src.txt", "base/link-dst.txt")
    with open("base/link-dst.txt", "a") as f:
        f.write("via dst\n")
    return [open("base/link-src.txt").read(), os.stat("base/link-src.txt").st_nlink]


@test
def hardlink_new_file():
    open("new-a.txt", "w").write("a\n")
    os.link("new-a.txt", "new-b.txt")
    open("new-b.txt", "a").write("b\n")
    return [open("new-a.txt").read(), os.stat("new-a.txt").st_nlink]


@test
def inode_stable_after_write():
    # Les watchers et l'index de git comparent les numéros d'inode.
    before = os.stat("base/inode.txt").st_ino
    open("base/inode.txt", "a").write("x\n")
    return os.stat("base/inode.txt").st_ino == before


@test
def inode_stable_across_reopen():
    a = os.stat("base/file.txt").st_ino
    b = os.stat("base/file.txt").st_ino
    return a == b


@test
def symlinks():
    os.symlink("file.txt", "base/rel-link")
    os.symlink(os.path.abspath("base/file.txt"), "base/abs-link")
    return [open("base/rel-link").read() == open("base/file.txt").read(),
            open("base/abs-link").read() == open("base/file.txt").read(), os.readlink("base/rel-link")]


@test
def chmod_exec_bit():
    os.chmod("base/script.sh", 0o755)
    return [oct(stat.S_IMODE(os.stat("base/script.sh").st_mode)),
            subprocess.run(["./base/script.sh"], capture_output=True, text=True).stdout]


@test
def mtime_set_and_read():
    os.utime("base/file.txt", (1_700_000_000, 1_700_000_000))
    return int(os.stat("base/file.txt").st_mtime)


@test
def flock_lock():
    f = open("base/lock", "a")
    fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    g = open("base/lock", "a")
    try:
        fcntl.flock(g, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return "second lock acquired"
    except BlockingIOError:
        return "second lock refused"


@test
def fcntl_lock():
    f = open("base/lock2", "r+")
    fcntl.lockf(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    return "ok"


@test
def mmap_write_base_file():
    with open("base/mmap.bin", "r+b") as f:
        m = mmap.mmap(f.fileno(), 0)
        m[0:4] = b"ABCD"
        m.flush()
        m.close()
    return open("base/mmap.bin", "rb").read()[:8].decode()


@test
def sqlite_wal():
    db = sqlite3.connect("base/db.sqlite")
    db.execute("pragma journal_mode=wal")
    db.execute("insert into t values (2)")
    db.commit()
    return [r[0] for r in db.execute("select x from t order by x")]


@test
def unix_socket():
    s = socket.socket(socket.AF_UNIX)
    s.bind("sock")
    s.listen()
    c = socket.socket(socket.AF_UNIX)
    c.connect("sock")
    conn, _ = s.accept()
    c.sendall(b"ping")
    return conn.recv(4).decode()


@test
def fifo():
    os.mkfifo("fifo")
    pid = os.fork()
    if pid == 0:
        with open("fifo", "w") as f:
            f.write("hello")
        os._exit(0)
    data = open("fifo").read()
    os.waitpid(pid, 0)
    return data


@test
def user_xattr():
    os.setxattr("base/file.txt", "user.tsrc", b"v")
    return os.getxattr("base/file.txt", "user.tsrc").decode()


@test
def o_tmpfile():
    fd = os.open("base", os.O_TMPFILE | os.O_WRONLY, 0o600)
    os.write(fd, b"tmp")
    os.close(fd)
    return "ok"


@test
def unicode_and_long_names():
    name = "é" * 60 + "-" + "x" * 100
    open(name, "w").write("u")
    return open(name).read()


@test
def large_base_file_append():
    with open("base/big.bin", "ab") as f:
        f.write(b"end")
    return os.path.getsize("base/big.bin")


@test
def inotify_modify_event():
    libc = ctypes.CDLL("libc.so.6", use_errno=True)
    fd = libc.inotify_init1(os.O_NONBLOCK)
    wd = libc.inotify_add_watch(fd, b"base", 0x00000002 | 0x00000100)  # IN_MODIFY | IN_CREATE
    if wd < 0:
        return f"watch failed {ctypes.get_errno()}"
    open("base/watched.txt", "a").write("x")
    open("base/created.txt", "w").write("y")
    r, _, _ = select.select([fd], [], [], 2)
    if not r:
        return "no event"
    buf = os.read(fd, 4096)
    names, i = [], 0
    while i < len(buf):
        _, mask, _, ln = struct.unpack_from("iIII", buf, i)
        names.append(buf[i + 16:i + 16 + ln].rstrip(b"\0").decode())
        i += 16 + ln
    return sorted(set(names))


@test
def git_status_and_branch():
    def out(*c):
        return subprocess.run(["git", *c], capture_output=True, text=True).stdout.strip()

    subprocess.run(["git", "checkout", "-q", "-b", "feature"], check=True)
    subprocess.run(["git", "add", "-A"], check=True)
    subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "conformance"], check=True)
    return [out("rev-parse", "--abbrev-ref", "HEAD"), out("status", "--porcelain")]


json.dump(R, sys.stdout, ensure_ascii=False, sort_keys=True)
