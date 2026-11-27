"""Persistent, atomically claimed phone egress IPv4 keys using stdlib dbm."""
import dbm
import os
import stat
from pathlib import Path
from .network import _ipv4

DEFAULT_PATH=Path.home()/".local"/"state"/"cazer-vinted"/"used-ips.db"
LEGACY_STAMP=b"__legacy_text_stamp__"


def _check_file(meta):
    if not stat.S_ISREG(meta.st_mode) or meta.st_uid!=os.getuid():
        raise ValueError("IP history must be a regular file owned by this user")


class IPHistory:
    def __init__(self,path=None):
        self.path=Path(path) if path is not None else DEFAULT_PATH

    def _import_legacy(self,store):
        import fcntl
        legacy=self.path.with_suffix(".txt")
        if legacy==self.path:return
        try:
            fd=os.open(legacy,os.O_RDONLY|os.O_NOFOLLOW)
        except FileNotFoundError:return
        with os.fdopen(fd,"r",encoding="ascii") as stream:
            _check_file(os.fstat(stream.fileno()))
            fcntl.flock(stream.fileno(),fcntl.LOCK_SH)
            meta=os.fstat(stream.fileno())
            stamp=f"{meta.st_dev}:{meta.st_ino}:{meta.st_mtime_ns}:{meta.st_size}".encode("ascii")
            if store.get(LEGACY_STAMP)==stamp:return
            # Validate before writing; retain the source for interrupted migrations
            # and import again if a still-running old process appends to it.
            seen={_ipv4(line.strip()) for line in stream if line.strip()}
            for ip in seen:store[ip]=b"1"
            sync=getattr(store,"sync",None)
            if sync:sync()
            store[LEGACY_STAMP]=stamp

    def claim(self,ip):
        """Atomically record an unused IP; False means it was already recorded."""
        import fcntl
        ip=_ipv4(ip)
        self.path.parent.mkdir(mode=0o700,parents=True,exist_ok=True)
        parent=self.path.parent.stat()
        if parent.st_uid!=os.getuid() or parent.st_mode & 0o022:
            raise ValueError("IP history directory must be owned by this user and not writable by others")
        fd=os.open(str(self.path)+".lock",os.O_RDWR|os.O_CREAT|os.O_NOFOLLOW,0o600)
        with os.fdopen(fd,"r+") as lock:
            _check_file(os.fstat(lock.fileno()))
            fcntl.flock(lock.fileno(),fcntl.LOCK_EX)
            # Backends may use a base file or .db/.dir/.dat/.pag sidecars.
            for candidate in (self.path,*self.path.parent.glob(self.path.name+".*")):
                try:meta=candidate.lstat()
                except FileNotFoundError:continue
                _check_file(meta)
            with dbm.open(str(self.path),"c",0o600) as store:
                self._import_legacy(store)
                if ip in store:return False
                store[ip]=b"1"
                sync=getattr(store,"sync",None)
                if sync:sync()
                return True
