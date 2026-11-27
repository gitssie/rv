"""Process-level registration cleanup, shared by single and batch runners."""
import atexit
from contextlib import contextmanager
import json
import signal
import sys
import threading


def _cleanup_error(phase,error):
    print(json.dumps({"status":"cleanup_failed","phase":phase,
        "exception_type":type(error).__name__,"error_code":getattr(error,"error_code",None)}),
        file=sys.stderr,flush=True)


@contextmanager
def registration_process(device):
    """Wrap the entire batch; lock once before disconnect, including on SIGINT/TERM."""
    closed=False
    handlers={}

    def close():
        nonlocal closed
        if closed:return
        closed=True
        try:
            device.device.lock()
        except Exception as error:
            _cleanup_error("lock",error)
        finally:
            try:device.disconnect()
            except Exception as error:_cleanup_error("disconnect",error)

    def interrupted(signum,frame):
        if signum==signal.SIGINT:raise KeyboardInterrupt
        raise SystemExit(128+signum)

    atexit.register(close)
    try:
        if threading.current_thread() is threading.main_thread():
            for signum in (signal.SIGINT,signal.SIGTERM):
                handlers[signum]=signal.getsignal(signum)
                signal.signal(signum,interrupted)
        yield device
    finally:
        # A second termination signal must not interrupt the lock request.
        for signum in handlers:signal.signal(signum,signal.SIG_IGN)
        try:close()
        finally:
            atexit.unregister(close)
            for signum,handler in handlers.items():signal.signal(signum,handler)
