"""Shared asynchronous result handling; requests are never replayed."""
import time
from .http import ZXTouchError


class OperationServiceError(ZXTouchError):
    def __init__(self, record):
        self.record = record
        error = record.get("error") or {}
        result = record.get("result") or {}
        super().__init__(error.get("message") or "Native operation failed",
                         error=error, operation_id=record.get("operation_id"),
                         outcome_unknown=result.get("outcome") == "unknown")


class OperationTimeout(TimeoutError):
    def __init__(self, operation_id):
        self.operation_id = operation_id
        self.outcome_unknown = True
        super().__init__("Operation wait timed out; query the retained operation_id without replaying")


class OperationClient:
    prefix = "app-state"
    statuses = ("queued", "running", "completed")
    terminal_statuses = ("completed",)
    error_type = OperationServiceError
    timeout_type = OperationTimeout
    def __init__(self, device):
        self._http = device._http

    def invoke(self, method, params=None, *, timeout=None):
        if not isinstance(method, str) or not method or not all(c.isalnum() or c == "_" for c in method):
            raise ValueError("Invalid service method")
        record = self._http.json("POST", "/api/" + self.prefix + "/" + method,
                                 {} if params is None else params, timeout=timeout, operation_record=True)
        return self._validate(record, method=method)

    @classmethod
    def _validate(cls, record, *, method=None, operation_id=None):
        if (not isinstance(record, dict) or not isinstance(record.get("operation_id"), str)
                or not record["operation_id"] or not isinstance(record.get("method"), str)
                or record.get("status") not in cls.statuses):
            raise ZXTouchError("Malformed service operation record", outcome_unknown=True,
                               operation_id=operation_id)
        if (method is not None and record["method"] != method) or (
                operation_id is not None and record["operation_id"] != operation_id):
            raise ZXTouchError("service operation identity mismatch", outcome_unknown=True,
                               operation_id=operation_id)
        return record

    def result(self, operation_id, *, timeout=None):
        if not isinstance(operation_id, str) or not operation_id:
            raise ValueError("operation_id is required")
        try:
            record = self._http.json("POST", "/api/" + self.prefix + "/result", {"operation_id": operation_id},
                                     timeout=timeout, operation_record=True)
        except ZXTouchError as error:
            error.operation_id = operation_id
            raise
        return self._validate(record, operation_id=operation_id)

    @classmethod
    def _completed(cls, record):
        if record.get("error"):
            raise cls.error_type(record)
        if not isinstance(record.get("result"), dict):
            raise ZXTouchError("Completed service operation has no result", outcome_unknown=True,
                               operation_id=record["operation_id"])
        return record

    def wait(self, operation, timeout=600, interval=.25, progress=None):
        """Accept a record or operation_id; return a successful completed record.

        Errors retain operation_id. Timeout/disconnect never cancel or replay a request.
        A progress callback receives the latest operation record on each observation.
        """
        if timeout <= 0 or interval <= 0:
            raise ValueError("timeout and interval must be positive")
        record = self._validate(operation) if isinstance(operation, dict) else None
        operation_id = record["operation_id"] if record else operation
        deadline = time.monotonic() + timeout
        method = record["method"] if record else None
        while True:
            if record is None:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise self.timeout_type(operation_id)
                try:
                    record = self.result(operation_id, timeout=remaining)
                except ZXTouchError as error:
                    if error.outcome_unknown and time.monotonic() >= deadline:
                        raise self.timeout_type(operation_id) from error
                    raise
            self._validate(record, method=method, operation_id=operation_id)
            method = record["method"]
            if progress:
                progress(record)
            if record["status"] in self.terminal_statuses:
                return self._completed(record) if record["status"] == "completed" else record
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise self.timeout_type(operation_id)
            time.sleep(min(interval, remaining))
            if time.monotonic() >= deadline:
                raise self.timeout_type(operation_id)
            record = None
