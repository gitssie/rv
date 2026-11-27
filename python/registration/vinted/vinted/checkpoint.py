"""Private JSON checkpoints; no pickled machine, device objects, or credential logs."""
import json
import os
import stat
import tempfile
from contextlib import contextmanager
from pathlib import Path


class CheckpointError(RuntimeError):
    pass


class Checkpoint:
    def __init__(self, path):
        self.path = Path(path).absolute()
        self._last = None

    @classmethod
    def create(cls, path=None):
        if path is None:
            path = Path(tempfile.mkdtemp(prefix="vinted-run-")) / "state.json"
        result = cls(path)
        parent = result.path.parent
        parent.mkdir(mode=0o700, parents=False, exist_ok=True)
        if parent.is_symlink() or parent.stat().st_uid != os.getuid() or parent.stat().st_mode & 0o077:
            raise CheckpointError("Checkpoint parent must be a private directory owned by this user")
        try:
            fd = os.open(result.path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
            os.close(fd)
        except OSError:
            raise CheckpointError("Checkpoint already exists or cannot be created; use resume") from None
        return result

    def _private_parent(self):
        parent=self.path.parent
        try:
            meta=parent.stat()
            if parent.is_symlink() or meta.st_uid!=os.getuid() or meta.st_mode & 0o077:
                raise CheckpointError("Checkpoint parent must be a private directory owned by this user")
        except OSError:
            raise CheckpointError("Checkpoint parent is unavailable") from None

    def load(self):
        self._private_parent()
        try:
            fd = os.open(self.path, os.O_RDONLY | os.O_NOFOLLOW)
            with os.fdopen(fd) as stream:
                meta = os.fstat(stream.fileno())
                if not stat.S_ISREG(meta.st_mode) or meta.st_uid != os.getuid() or meta.st_mode & 0o077:
                    raise CheckpointError("Checkpoint must be a private regular file owned by this user")
                if meta.st_size > 2 * 1024 * 1024:
                    raise CheckpointError("Checkpoint is too large")
                value = json.load(stream)
            if not isinstance(value, dict) or value.get("version") != 1:
                raise CheckpointError("Unsupported checkpoint format")
            return value
        except (OSError, ValueError, TypeError):
            raise CheckpointError("Cannot read a valid checkpoint") from None

    def save(self, value):
        self._private_parent()
        encoded = json.dumps(value, ensure_ascii=False, sort_keys=True)
        if encoded == self._last:
            return
        name = None
        try:
            fd, name = tempfile.mkstemp(dir=self.path.parent, prefix=".state-")
            os.fchmod(fd, 0o600)
            with os.fdopen(fd, "w") as stream:
                stream.write(encoded)
                stream.flush()
                os.fsync(stream.fileno())
            os.replace(name, self.path)
            directory = os.open(self.path.parent, os.O_RDONLY)
            try: os.fsync(directory)
            finally: os.close(directory)
            self._last = encoded
        except OSError:
            raise CheckpointError("Cannot persist checkpoint; no next action may be dispatched") from None
        finally:
            if name is not None:
                Path(name).unlink(missing_ok=True)

    @contextmanager
    def locked(self):
        import fcntl
        self._private_parent()
        try:
            fd = os.open(str(self.path) + ".lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            if "fd" in locals(): os.close(fd)
            raise CheckpointError("This checkpoint is already running or cannot be locked") from None
        try:
            yield
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)
            os.close(fd)

    def finish(self):
        self.path.unlink(missing_ok=True)
        # Keep the lock inode stable until the caller leaves locked().
