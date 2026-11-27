"""Shadow AppState facade and state/manifest transfers."""
import time
import base64
import hashlib
import plistlib
import uuid
from contextlib import closing
from .http import ZXTouchError
from .app_state_checks import AppStateCheckError, check_current_state, wait_backup_and_reset, wait_backup, wait_discard_and_reset
from .operations import OperationClient, OperationServiceError, OperationTimeout


class AppStateServiceError(OperationServiceError):
    pass


class AppStateTimeout(OperationTimeout):
    pass


class AppStateClient(OperationClient):
    error_type = AppStateServiceError
    timeout_type = AppStateTimeout

    def list(self, bundle_id, *, timeout=600):
        if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or not 0 < timeout < float("inf"):
            raise ValueError("timeout must be finite and positive")
        deadline = time.monotonic() + timeout
        operation = self.invoke("list", {"bundle_id": bundle_id}, timeout=timeout)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise self.timeout_type(operation["operation_id"])
        return self.wait(operation, timeout=remaining)["result"]

    def check_current_state(self, bundle_id, *, expected_idfv=None, timeout=600):
        return check_current_state(self, bundle_id, expected_idfv=expected_idfv, timeout=timeout)

    def wait_backup_and_reset(self, operation, *, bundle_id, previous_catalog=None, timeout=600, on_completed=None):
        return wait_backup_and_reset(self, operation, bundle_id=bundle_id,
                                     previous_catalog=previous_catalog, timeout=timeout, on_completed=on_completed)

    def wait_backup(self, operation, *, bundle_id, expected_idfv, display_name=None, note=None, timeout=600, on_completed=None):
        return wait_backup(self, operation, bundle_id=bundle_id, expected_idfv=expected_idfv,
                           display_name=display_name, note=note, timeout=timeout, on_completed=on_completed)

    def backup(self, bundle_id, *, display_name=None, note=None):
        params = {"bundle_id": bundle_id}
        if display_name is not None:
            params["display_name"] = display_name
        if note is not None:
            params["note"] = note
        return self.invoke("backup", params)

    def backup_and_reset(self, bundle_id, idfv):
        """Back up the expected live IDFV, then fully reset. No skip or replay."""
        if not isinstance(idfv, str):
            raise ValueError("idfv must be a UUID string")
        try:
            expected = str(uuid.UUID(idfv)).upper()
        except ValueError as error:
            raise ValueError("idfv must be a UUID string") from error
        return self.invoke("backup_and_reset", {"bundle_id": bundle_id, "idfv": expected})

    def discard_and_reset(self, bundle_id, idfv):
        """Explicitly discard the expected failed environment, without a snapshot."""
        if not isinstance(idfv,str):raise ValueError("idfv must be a UUID string")
        expected=str(uuid.UUID(idfv)).upper()
        return self.invoke("discard_and_reset",{"bundle_id":bundle_id,"idfv":expected})

    def wait_discard_and_reset(self, operation, *, bundle_id, expected_idfv, timeout=600, on_completed=None):
        return wait_discard_and_reset(self,operation,bundle_id=bundle_id,
                                     expected_idfv=expected_idfv,timeout=timeout,on_completed=on_completed)

    def restore(self, bundle_id, backup_id, *, save_current=True):
        if not isinstance(save_current, bool):
            raise ValueError("save_current must be boolean")
        return self.invoke("restore", {"bundle_id": bundle_id, "backup_id": backup_id,
                                       "save_current": save_current})

    def delete(self, bundle_id, backup_id, *, requester=None):
        return self.invoke("delete", self._requester({"bundle_id": bundle_id, "backup_id": backup_id}, requester))

    def verify(self, bundle_id, backup_id, *, requester=None, timeout=None):
        return self.invoke("verify", self._requester({"bundle_id": bundle_id, "backup_id": backup_id}, requester), timeout=timeout)

    def edit(self, bundle_id, backup_id, *, display_name=None, note=None, requester=None):
        params = {"bundle_id": bundle_id, "backup_id": backup_id}
        if display_name is not None:
            params["display_name"] = display_name
        if note is not None:
            params["note"] = note
        return self.invoke("edit", self._requester(params, requester))

    def status(self, bundle_id):
        return self.invoke("status", {"bundle_id": bundle_id})

    def launch(self, bundle_id):
        return self.invoke("launch", {"bundle_id": bundle_id})

    def stop(self, bundle_id):
        return self.invoke("stop", {"bundle_id": bundle_id})

    def download(self, bundle_id, backup_id, *, part="manifest", state_sha256=None, requester=None):
        params = {"bundle_id": bundle_id, "backup_id": backup_id, "part": part}
        if state_sha256 is not None:
            params["state_sha256"] = state_sha256
        return self._http.request("POST", "/api/app-state/download", self._requester(params, requester)).content

    def stream(self, method=None, params=None, *, operation_id=None):
        """Invoke once OR observe an existing ID; yield records, stop at terminal before EOF.

        This is a lazy iterator. Use contextlib.closing() if stopping observation early.
        Closing does not cancel the native operation. Never re-invoke after stream loss.
        """
        if (method is None) == (operation_id is None):
            raise ValueError("Choose method or operation_id")
        if operation_id is not None:
            if params is not None:
                raise ValueError("Observing an operation takes no params")
            body = {"action": "result", "operation_id": operation_id}
        else:
            if not isinstance(method, str) or not method or not all(c.isalnum() or c == "_" for c in method):
                raise ValueError("Invalid AppState method")
            body = {"action": "invoke", "method": method, "params": {} if params is None else params}
        retained = operation_id
        try:
            with closing(self._http.ndjson("POST", "/api/app-state/stream", body)) as events:
                for event in events:
                    if event.get("event") == "heartbeat":
                        continue
                    if event.get("event") != "state" or not isinstance(event.get("record"), dict):
                        raise ZXTouchError("Malformed AppState stream event", outcome_unknown=True)
                    record = event["record"]
                    if record.get("error") and not record.get("operation_id"):
                        raise AppStateServiceError(record)
                    self._validate(record, method=method, operation_id=retained)
                    retained = record["operation_id"]
                    method = record["method"]
                    if record["status"] == "completed":
                        self._completed(record)
                        yield record
                        return
                    yield record
            raise ZXTouchError("AppState stream ended before completion; invoke was not replayed",
                               outcome_unknown=True)
        except ZXTouchError as error:
            error.operation_id = error.operation_id or retained
            raise

    def upload_part(self, bundle_id, backup_id, *, part, transfer_id, offset, total,
                    sha256, data_sha256, data, requester=None):
        """Submit exactly one state/manifest chunk. No retry or automatic resumption."""
        if not isinstance(data, bytes) or not 0 < len(data) <= 256 * 1024:
            raise ValueError("Chunk must contain 1..256KiB bytes")
        params = {"bundle_id": bundle_id, "backup_id": backup_id, "part": part,
                  "transfer_id": transfer_id, "offset": offset, "total": total,
                  "sha256": sha256, "data_sha256": data_sha256,
                  "data": base64.b64encode(data).decode("ascii")}
        try:
            reply = self._http.json("POST", "/api/app-state/upload", self._requester(params, requester))
            complete = offset + len(data) == total
            if (not isinstance(reply, dict) or reply.get("ok") is not True or
                    reply.get("received") != offset + len(data) or reply.get("complete") is not complete):
                raise ZXTouchError("Upload acknowledgement mismatch", outcome_unknown=True)
            return reply
        except ZXTouchError as error:
            error.transfer_id = transfer_id
            error.part = part
            error.offset = offset
            raise

    def upload(self, bundle_id, backup_id, *, state, manifest, chunk_size=256*1024,
               transfer_id=None, progress=None, requester=None):
        """Publish a complete state+manifest pair, state first. Data archive stays on phone.

        Inputs are bytes; Shadow remains responsible for archive validation/publication.
        All local checks precede the first request. Interrupted transfers are never replayed.
        """
        if (not isinstance(state, bytes) or not 0 < len(state) <= 64*1024*1024 or
                not isinstance(manifest, bytes) or not 0 < len(manifest) <= 16*1024*1024):
            raise ValueError("Expected nonempty state<=64MiB and manifest<=16MiB bytes")
        if not isinstance(chunk_size, int) or isinstance(chunk_size, bool) or not 0 < chunk_size <= 256*1024:
            raise ValueError("chunk_size must be 1..256KiB")
        try:
            info = plistlib.loads(manifest)
            data_sha = info["archiveInfo"]["sha256"]
            expected_state = info["stateArchiveInfo"]["sha256"]
            if expected_state != hashlib.sha256(state).hexdigest():
                raise ValueError("State bytes differ from manifest checksum")
        except (KeyError, TypeError, plistlib.InvalidFileException) as error:
            raise ValueError("Manifest lacks archive checksums") from error
        transfer_id = transfer_id or str(uuid.uuid4()).upper()
        if str(uuid.UUID(transfer_id)).upper() != transfer_id:
            raise ValueError("transfer_id must be a canonical uppercase UUID")
        results = {"transfer_id": transfer_id}
        for part, content in (("state", state), ("manifest", manifest)):
            digest = hashlib.sha256(content).hexdigest()
            for offset in range(0, len(content), chunk_size):
                reply = self.upload_part(bundle_id, backup_id, part=part, transfer_id=transfer_id,
                                         offset=offset, total=len(content), sha256=digest,
                                         data_sha256=data_sha, data=content[offset:offset+chunk_size], requester=requester)
                if progress:
                    progress({"transfer_id": transfer_id, "part": part, **reply})
            results[part] = reply
        results["published"] = True
        return results

    @staticmethod
    def _requester(params, requester):
        if requester is not None:
            if requester not in ("phone", "rv"):
                raise ValueError("requester must be phone or rv")
            params["requester"] = requester
        return params

    def claim(self, bundle_id, backup_id):
        return self.invoke("claim", {"bundle_id": bundle_id, "backup_id": backup_id})

    def release(self, bundle_id, backup_id):
        return self.invoke("release", {"bundle_id": bundle_id, "backup_id": backup_id})

    def ownership(self, bundle_id, backup_id):
        return self.invoke("ownership", {"bundle_id": bundle_id, "backup_id": backup_id})
