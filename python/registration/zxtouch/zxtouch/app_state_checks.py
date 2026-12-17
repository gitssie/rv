"""Read-only consistency checks. Never submit backup, reset, restore or edit."""
import math
import time
import uuid
from .http import ZXTouchError
from .operations import OperationTimeout

FLAGS = ("restorePending", "resetPending", "finalizationPending", "recoverySource", "unavailable", "error")


class AppStateCheckError(ZXTouchError):
    def __init__(self, phase, failed_checks, *, operation_id=None,
                 operation_completed=False, details=None, outcome_unknown=False):
        self.phase = phase
        self.failed_checks = list(dict.fromkeys(failed_checks))
        self.operation_completed = operation_completed
        self.may_repeat_mutation = False
        self.details = details or {}
        super().__init__(phase + ": " + ", ".join(self.failed_checks),
                         error={"error_code": "app_state_check_failed", "phase": phase,
                                "failed_checks": self.failed_checks,
                                "operation_completed": operation_completed,
                                "may_repeat_mutation": False, "details": self.details},
                         operation_id=operation_id, outcome_unknown=outcome_unknown)


def identity(value):
    if not isinstance(value, str):
        return None
    try:
        return str(uuid.UUID(value)).upper()
    except ValueError:
        return None


def wait_discard_and_reset(client,operation,*,bundle_id,expected_idfv,timeout=600,on_completed=None):
    deadline=_deadline(timeout)
    expected=identity(expected_idfv)
    if expected is None:raise ValueError("Expected valid previous IDFV")
    record=_complete(client,operation,"discard_and_reset","discard_reset_wait",deadline,on_completed)
    result=record.get("result")
    failed=[]
    if not isinstance(result,dict):
        raise AppStateCheckError("discard_reset_wait",["malformed_result"],
            operation_id=record["operation_id"],operation_completed=True,outcome_unknown=True)
    current=identity(result.get("current_idfv"))
    if identity(result.get("previous_idfv"))!=expected:failed.append("previous_idfv_mismatch")
    if not current or current==expected:failed.append("current_idfv_not_changed")
    if result.get("reset") is not True or result.get("verified") is not True:failed.append("reset_not_verified")
    if result.get("backup_created") is not False or result.get("backup_id"):failed.append("unexpected_backup")
    if failed:raise AppStateCheckError("discard_reset_wait",failed,operation_id=record["operation_id"],operation_completed=True)
    time.sleep(min(1.,max(0.,deadline-time.monotonic())))
    client.check_current_state(bundle_id,expected_idfv=current,timeout=max(.001,deadline-time.monotonic()))
    return dict(operation_id=record["operation_id"],previous_idfv=expected,current_idfv=current,
                reset=True,verified=True,backup_created=False,readback_verified=True,
                operation_completed=True,may_repeat_mutation=False)


def _backup_identity(value):
    return identity(value[9:]) if isinstance(value, str) and value.startswith("snapshot:") else None


def _deadline(timeout):
    if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or not math.isfinite(timeout) or timeout <= 0:
        raise ValueError("timeout must be finite and positive")
    return time.monotonic() + timeout


def _schema(catalog, bundle_id):
    if (not isinstance(catalog, dict) or not isinstance(catalog.get("backups"), list)
            or any(not isinstance(entry, dict) for entry in catalog["backups"])):
        return ["malformed_catalog"]
    return [] if catalog.get("bundle_id") == bundle_id else ["catalog_bundle_mismatch"]


def _snapshot(catalog, expected):
    entries = [b for b in catalog["backups"] if _backup_identity(b.get("backup_id")) == expected]
    if len(entries) != 1:
        return None, ["saved_backup_missing" if not entries else "duplicate_saved_backup"], {"backup_matches": len(entries)}
    entry = entries[0]
    failed = []
    if identity(entry.get("idfv")) != expected:
        failed.append("backup_idfv_mismatch")
    flags = [key for key in FLAGS if entry.get(key)]
    if flags:
        failed.append("backup_pending")
    if entry.get("owner", "phone") != "phone":
        failed.append("ownership_conflict")
    return entry, failed, {"backup_matches": 1, "actual_backup_idfv": identity(entry.get("idfv")), "flag_names": flags}


def _complete(client, operation, method, phase, deadline, on_completed=None):
    operation_id = operation.get("operation_id") if isinstance(operation, dict) else operation
    if isinstance(operation, dict):
        try:
            client._validate(operation, method=method)
        except ZXTouchError as error:
            raise AppStateCheckError(phase, ["operation_record_mismatch"],
                                     operation_id=operation_id, outcome_unknown=True) from error
    try:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise client.timeout_type(operation_id)
        record = client.wait(operation, timeout=remaining)
    except (ZXTouchError, OperationTimeout) as error:
        error.may_repeat_mutation = False
        error.phase = phase
        raise
    if record["method"] != method:
        raise AppStateCheckError(phase, ["operation_method_mismatch"], operation_id=operation_id,
                                 outcome_unknown=True)
    if on_completed is not None:on_completed(record)
    return record


def _readback(client, bundle_id, phase, deadline, predicate, *, operation_id=None, completed=False):
    cause = None
    settling = completed and phase == "backup_reset_readback"
    settle_deadline = None
    attempt_limit = 30 if settling else 3
    for attempt in range(attempt_limit):
        read_deadline = min(deadline, settle_deadline) if settle_deadline is not None else deadline
        remaining = read_deadline - time.monotonic()
        if remaining <= 0:
            failed, details = ["readback_timeout"], {}
            break
        try:
            catalog = client.list(bundle_id, timeout=remaining)
            failed = _schema(catalog, bundle_id)
            details = {}
            if not failed:
                failed, details = predicate(catalog)
            if not failed:
                return catalog, details
        except (ZXTouchError, OperationTimeout) as error:
            cause = error
            failed, details = ["readback_unavailable"], {"read_error_code": getattr(error, "error_code", None),
                                                       "http_status": getattr(error, "status", None)}
            if getattr(error, "status", None) in (400, 401, 403, 404):
                break
        old_identity_only = (settling and failed == ["current_idfv_mismatch"]
                             and details.get("actual_current_idfv") is not None
                             and details.get("actual_current_idfv") == details.get("expected_backup_idfv"))
        if old_identity_only and settle_deadline is None:
            settle_deadline = min(deadline, time.monotonic() + 30)
        if attempt >= 2 and not old_identity_only:
            break
        if attempt < attempt_limit - 1:
            read_deadline = min(deadline, settle_deadline) if settle_deadline is not None else deadline
            interval = 1. if old_identity_only or phase == "backup_readback" else .25
            time.sleep(min(interval, max(0, read_deadline - time.monotonic())))
    raise AppStateCheckError(phase, failed, operation_id=operation_id,
                             operation_completed=completed, details={**details, "attempts": attempt + 1}) from cause


def check_current_state(client, bundle_id, *, expected_idfv=None, timeout=600):
    """Read and validate the current phone identity; no snapshot is required."""
    if expected_idfv is not None and identity(expected_idfv) is None:
        raise ValueError("expected_idfv must be a UUID string")
    expected = identity(expected_idfv)
    def check(catalog):
        current = identity(catalog.get("current_idfv"))
        failed = [] if current else ["current_identity_missing"]
        if expected and current != expected:
            failed.append("current_idfv_mismatch")
        entries = [b for b in catalog["backups"] if identity(b.get("idfv")) == current
                   or _backup_identity(b.get("backup_id")) == current] if current else []
        if len(entries) > 1:
            failed.append("duplicate_current_backup")
        for entry in entries:
            if identity(entry.get("idfv")) != current or _backup_identity(entry.get("backup_id")) != current:
                failed.append("backup_idfv_mismatch")
            if entry.get("owner", "phone") != "phone": failed.append("ownership_conflict")
            if any(entry.get(key) for key in FLAGS): failed.append("backup_pending")
        return failed, {"expected_current_idfv": expected, "actual_current_idfv": current}
    catalog, _ = _readback(client, bundle_id, "preflight", _deadline(timeout), check)
    return catalog


def wait_backup_and_reset(client, operation, *, bundle_id, previous_catalog=None, timeout=600, on_completed=None):
    """Observe a single original reset and check its saved OLD snapshot and live NEW identity."""
    deadline = _deadline(timeout)
    record = _complete(client, operation, "backup_and_reset", "backup_reset_wait", deadline, on_completed)
    result = record["result"]
    previous, current = identity(result.get("previous_idfv")), identity(result.get("current_idfv"))
    failed = []
    if result.get("reset") is not True: failed.append("reset_not_confirmed")
    if result.get("verified") is not True: failed.append("reset_not_verified")
    if result.get("bundle_id") != bundle_id: failed.append("result_bundle_mismatch")
    if not previous or not current or previous == current: failed.append("reset_identity_invalid")
    if not previous or _backup_identity(result.get("backup_id")) != previous: failed.append("backup_id_mismatch")
    if "idfv" in result and identity(result["idfv"]) != previous: failed.append("saved_identity_mismatch")
    old_entries = None
    if previous_catalog is not None:
        if _schema(previous_catalog, bundle_id) or identity(previous_catalog.get("current_idfv")) != previous:
            failed.append("baseline_identity_mismatch")
        else:
            old_entries = [b for b in previous_catalog["backups"] if identity(b.get("idfv")) == previous]
            if len(old_entries) > 1: failed.append("duplicate_baseline_backup")
    if failed:
        raise AppStateCheckError("backup_reset_result", failed, operation_id=record["operation_id"],
                                 operation_completed=True, outcome_unknown=True)
    def check(catalog):
        entry, failed, details = _snapshot(catalog, previous)
        actual = identity(catalog.get("current_idfv"))
        if actual != current: failed.append("current_idfv_mismatch")
        note_verified = None
        if old_entries is not None and entry is not None:
            note_verified = all((old.get("note") or "") == (entry.get("note") or "") for old in old_entries)
            if not note_verified: failed.append("note_mismatch")
        return failed, {**details, "expected_current_idfv": current, "actual_current_idfv": actual,
                        "expected_backup_idfv": previous, "note_verified": note_verified}
    _, details = _readback(client, bundle_id, "backup_reset_readback", deadline, check,
                           operation_id=record["operation_id"], completed=True)
    return {"operation_id": record["operation_id"], "bundle_id": bundle_id,
            "backup_id": "snapshot:" + previous, "previous_idfv": previous, "current_idfv": current,
            "reset": True, "verified": True, "readback_verified": True,
            "note_verified": details["note_verified"], "operation_completed": True, "may_repeat_mutation": False}


def wait_backup(client, operation, *, bundle_id, expected_idfv, display_name=None, note=None, timeout=600, on_completed=None):
    """Observe phone-side backup completion, then read back identity and metadata."""
    expected = identity(expected_idfv)
    if not expected: raise ValueError("expected_idfv must be a UUID string")
    if display_name is not None and not isinstance(display_name, str): raise ValueError("display_name must be text")
    if note is not None and not isinstance(note, str): raise ValueError("note must be text")
    deadline = _deadline(timeout)
    record = _complete(client, operation, "backup", "backup_wait", deadline, on_completed)
    result = record["result"]
    failed = []
    if _backup_identity(result.get("backup_id")) != expected: failed.append("backup_id_mismatch")
    if result.get("bundle_id") != bundle_id: failed.append("result_bundle_mismatch")
    if "idfv" in result and identity(result["idfv"]) != expected: failed.append("saved_identity_mismatch")
    if failed:
        raise AppStateCheckError("backup_result", failed, operation_id=record["operation_id"],
                                 operation_completed=True, outcome_unknown=True)
    backup_id = "snapshot:" + expected
    def check(catalog):
        entry, failed, details = _snapshot(catalog, expected)
        actual = identity(catalog.get("current_idfv"))
        if actual != expected: failed.append("current_idfv_mismatch")
        if entry is not None:
            if display_name is not None and entry.get("display_name") != display_name: failed.append("display_name_mismatch")
            if note is not None and (entry.get("note") or "") != note: failed.append("note_mismatch")
        return failed, {**details, "expected_current_idfv": expected, "actual_current_idfv": actual}
    _readback(client, bundle_id, "backup_readback", deadline, check,
              operation_id=record["operation_id"], completed=True)
    return {"operation_id": record["operation_id"], "backup_id": backup_id, "idfv": expected,
            "readback_verified": True, "note_verified": True if note is not None else None,
            "display_name_verified": True if display_name is not None else None,
            "operation_completed": True, "may_repeat_mutation": False}
