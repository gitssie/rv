"""Identify retryable failures only at explicitly read-only call sites."""
from functools import wraps

from zxtouch import AppStateCheckError
from zxtouch.http import ZXTouchError
from zxtouch.operations import OperationServiceError, OperationTimeout

from .checkpoint import CheckpointError
from .network import IPChangeError


QUERY_ERRORS={"timeout","network_unavailable","network_error","device_unreachable",
              "device_query_failed","tls_error","invalid_response"}


def retryable_read(error,kind):
    if isinstance(error,CheckpointError):return False
    if isinstance(error,AppStateCheckError):
        return (bool(error.failed_checks) and
                set(error.failed_checks)<={"readback_unavailable","readback_timeout"} and
                error.details.get("http_status") not in (400,401,403,404))
    if isinstance(error,OperationServiceError):return False
    if isinstance(error,OperationTimeout):return True
    if isinstance(error,IPChangeError):return error.error_code in QUERY_ERRORS
    if isinstance(error,ZXTouchError):
        if error.status is not None:return error.status>=500
        return error.error_code is None or error.error_code in QUERY_ERRORS
    if getattr(error,"error_code",None)=="profile_identity_not_confirmed":return True
    if kind in ("ocr","checkbox","foreground") and isinstance(error,(RuntimeError,ValueError,TypeError,KeyError,AttributeError)):
        return True
    return isinstance(error,TimeoutError)


def read_call(kind,callback,*args,**kwargs):
    try:return callback(*args,**kwargs)
    except Exception as error:
        if retryable_read(error,kind):
            error.retryable_read=True
            error.read_kind=kind
        raise


def read_operation(kind):
    def decorate(callback):
        @wraps(callback)
        def ordered(*args,**kwargs):return read_call(kind,callback,*args,**kwargs)
        return ordered
    return decorate
