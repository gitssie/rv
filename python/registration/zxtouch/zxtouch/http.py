"""Authenticated HTTP/2 prior-knowledge transport for TrollVNC ZXTouch."""
import json
from contextlib import contextmanager
from dataclasses import dataclass

import httpx


@dataclass(frozen=True)
class RawResponse:
    """Unmodified response bytes (including content encoding), status and headers."""
    status_code: int
    headers: httpx.Headers
    content: bytes
    http_version: str


class ZXTouchError(RuntimeError):
    def __init__(self, message, *, status=None, error=None, operation_id=None,
                 outcome_unknown=False):
        super().__init__(message)
        self.status = status
        self.error = error or {}
        self.error_code = self.error.get("error_code", self.error.get("code"))
        self.operation_id = operation_id
        self.outcome_unknown = outcome_unknown or bool(self.error.get("outcome_unknown"))


class ControlHTTP:
    def __init__(self, host, port=6000, password="", timeout=30, *, transport=None):
        if timeout <= 0:
            raise ValueError("timeout must be positive")
        # http1=False is essential: http2=True alone uses HTTP/1.1 on cleartext URLs.
        transport = transport or httpx.HTTPTransport(
            http1=False, http2=True, retries=0,
            limits=httpx.Limits(max_connections=1, max_keepalive_connections=1,
                                keepalive_expiry=None))
        host = str(host)
        if ":" in host and not host.startswith("["):
            host = "[" + host + "]"
        self._client = httpx.Client(base_url=f"http://{host}:{int(port)}",
                                    transport=transport, timeout=timeout,
                                    follow_redirects=False, trust_env=False)
        self._token = None
        self.capabilities = {}
        self.closed = False
        try:
            reply = self.json("POST", "/api/control/connect", {"password": password})
            token = reply.get("access_token")
            if not isinstance(token, str) or not token:
                raise ZXTouchError("Control login did not return an access token")
            self._token = token
            self.capabilities = reply.get("capabilities", {})
        except BaseException:
            self._client.close()
            self.closed = True
            raise

    def _prepare(self, path, body, content, headers):
        if self.closed:
            raise ZXTouchError("ZXTouch client is closed")
        if not path.startswith("/api/") or "?" in path or "#" in path or "\r" in path or "\n" in path:
            raise ValueError("Use an /api/ path and separate query parameters")
        result = dict(headers or {})
        if any(k.lower() in ("authorization", "host", "cookie") for k in result):
            raise ValueError("Control authentication headers cannot be overridden")
        if self._token:
            result["Authorization"] = "Bearer " + self._token
        if body is not None:
            if content is not None:
                raise ValueError("Choose JSON body or raw content")
            content = json.dumps(body, ensure_ascii=False, allow_nan=False).encode("utf-8")
            result["Content-Type"] = "application/json"
        return content, result

    @staticmethod
    def _check(response, *, operation_record=False):
        if 200 <= response.status_code < 300:
            return
        try:
            payload = response.json()
        except ValueError:
            payload = {}
        # Apple returns HTTP400 even for a completed asynchronous error record.
        if operation_record and isinstance(payload, dict) and payload.get("operation_id"):
            return
        error = payload.get("error", payload) if isinstance(payload, dict) else {}
        if not isinstance(error, dict):
            error = {**payload, "error_code": payload.get("error_code", error),
                     "message": payload.get("message", error)}
        raise ZXTouchError(error.get("message") or "ZXTouch HTTP request rejected",
                           status=response.status_code, error=error,
                           outcome_unknown=error.get("outcome") == "unknown")

    def request(self, method, path, body=None, *, params=None, timeout=None,
                content=None, headers=None, operation_record=False):
        data, headers = self._prepare(path, body, content, headers)
        try:
            options = {} if timeout is None else {"timeout": timeout}
            response = self._client.request(method, path, content=data, params=params,
                                            headers=headers, **options)
        except httpx.TransportError as exc:
            raise ZXTouchError("ZXTouch transport interrupted; request was not replayed",
                               outcome_unknown=True) from exc
        self._check(response, operation_record=operation_record)
        return response

    def json(self, method, path, body=None, *, params=None, timeout=None, operation_record=False):
        response = self.request(method, path, body, params=params, timeout=timeout,
                                operation_record=operation_record)
        try:
            value = response.json()
        except ValueError as exc:
            raise ZXTouchError("Malformed ZXTouch JSON response", outcome_unknown=True) from exc
        if isinstance(value, dict) and value.get("error") and not value.get("operation_id"):
            error = value["error"]
            if not isinstance(error, dict):
                error = {**value, "error_code": value.get("error_code", error),
                         "message": value.get("message", error)}
            raise ZXTouchError(error.get("message") or "ZXTouch operation rejected", error=error,
                               outcome_unknown=error.get("outcome") == "unknown")
        return value

    @contextmanager
    def stream(self, method, path, body=None, *, params=None, timeout=None, content=None, headers=None,
               check_status=True):
        data, headers = self._prepare(path, body, content, headers)
        try:
            options = {} if timeout is None else {"timeout": timeout}
            with self._client.stream(method, path, content=data, params=params,
                                     headers=headers, **options) as response:
                if check_status and not 200 <= response.status_code < 300:
                    response.read()
                    self._check(response)
                yield response
        except httpx.TransportError as exc:
            raise ZXTouchError("ZXTouch stream interrupted; request was not replayed",
                               outcome_unknown=True) from exc

    def raw(self, method, path, body=None, **options):
        """Buffer wire bytes without decompressing or rejecting non-2xx responses."""
        with self.stream(method, path, body, check_status=False, **options) as response:
            # Mock/pre-buffered transports can only expose their already decoded content.
            # Real network streams are unconsumed and preserve the exact encoded bytes.
            if response.is_stream_consumed:
                if response.headers.get("content-encoding"):
                    raise ZXTouchError("Injected transport discarded the encoded response bytes")
                content = response.content
            else:
                content = b"".join(response.iter_raw())
            return RawResponse(response.status_code, response.headers, content, response.http_version)

    def ndjson(self, method, path, body=None, *, params=None, timeout=None):
        """Yield bounded JSON records as DATA arrives. Close iterator to cancel observation."""
        with self.stream(method, path, body, params=params, timeout=timeout) as response:
            if response.headers.get("content-type", "").split(";", 1)[0] not in (
                    "application/x-ndjson", "application/json", "application/jsonl"):
                raise ZXTouchError("Expected a JSON stream", outcome_unknown=True)
            pending = bytearray()
            def parse(line):
                if len(line) > 1024 * 1024:
                    raise ZXTouchError("JSON stream record exceeds 1 MiB", outcome_unknown=True)
                try:
                    value = json.loads(line)
                except (ValueError, UnicodeError) as error:
                    raise ZXTouchError("Malformed JSON stream record", outcome_unknown=True) from error
                if not isinstance(value, dict):
                    raise ZXTouchError("JSON stream record is not an object", outcome_unknown=True)
                return value
            for chunk in response.iter_bytes():
                pending.extend(chunk)
                while b"\n" in pending:
                    line, _, rest = pending.partition(b"\n"); pending = bytearray(rest)
                    if line.strip():
                        yield parse(line)
                if len(pending) > 1024 * 1024:
                    raise ZXTouchError("JSON stream record exceeds 1 MiB", outcome_unknown=True)
            if pending.strip():
                yield parse(pending)

    def iter_json(self, path, *, params=None):
        return self.ndjson("GET", path, params=params)

    def close(self):
        if self.closed:
            return
        try:
            if self._token:
                self.json("POST", "/api/control/disconnect", {})
        finally:
            self._token = None
            self.closed = True
            self._client.close()
