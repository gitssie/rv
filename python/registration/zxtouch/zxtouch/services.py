"""Named facades for current native HTTP routes. Responses retain server fields."""
import uuid
from contextlib import closing
from .http import ZXTouchError


class NativeClient:
    def __init__(self, device):
        self._http = device._http

    def _post(self, path, params=None):
        return self._http.json("POST", path, {} if params is None else params)

    def _fields(self, path, *fields):
        return self._post(path, {"fields": [str(x) for x in fields]})


class ControlClient(NativeClient):
    def authorize(self):
        return self._post("/api/control/authorize")

    def disconnect(self):
        return self._http.close()


class AppsClient(NativeClient):
    def list(self):
        return self._post("/api/apps/list")

    def launch(self, bundle_id):
        return self._post("/api/apps/launch", {"bundle_id": bundle_id})

    def stop(self, bundle_id):
        return self._post("/api/apps/stop", {"bundle_id": bundle_id})

    def restart(self, bundle_id):
        return self._post("/api/apps/restart", {"bundle_id": bundle_id})

    def foreground(self):
        return self._post("/api/apps/foreground")

    def icon(self, bundle_id):
        return self._post("/api/apps/icon", {"bundle_id": bundle_id})

    def access_token(self, bundle_id):
        return self._post("/api/apps/access-token", {"bundle_id": bundle_id})


class ScriptsClient(NativeClient):
    def shell(self, command):
        return self._fields("/api/scripts/shell", command)

    def start(self, path):
        return self._fields("/api/scripts/start", path)

    def stop(self):
        return self._post("/api/scripts/stop")


class DeviceClient(NativeClient):
    def public_ip(self):
        """Query the phone's current IPv4 egress; failures never return a cached IP."""
        return self._ip_query("/api/device/public-ip")

    def ip_info(self):
        """Return ipwho.is JSON as queried directly by the phone, without field changes."""
        return self._ip_query("/api/device/ip-info")

    def _ip_query(self, path):
        try:
            response = self._http.request("POST", path, {})
        except ZXTouchError as error:
            if error.status is not None or not error.outcome_unknown:
                raise
            result = {"error": {"error_code": "device_unreachable", "retryable": True,
                                "message": "Connection to phone interrupted; its network or VPN may be changing"}}
            if path == "/api/device/public-ip":
                result["ip"] = None
            return result
        try:
            return response.json()
        except ValueError as error:
            raise ZXTouchError("Malformed IP query JSON response") from error

    def info(self):
        return self._post("/api/device/info")

    def home(self):
        return self._post("/api/device/home")

    def clipboard(self, text, *, token=None):
        return self._post("/api/device/clipboard", {"token": token or str(uuid.uuid4()).upper(), "text": text})

    def touch(self, touches):
        return self._post("/api/device/touch", {"touches": touches})

    def tap(self, x, y, frame, *, hold_ms=None):
        params = {"x": x, "y": y, "frame": frame}
        if hold_ms is not None:
            params["hold_ms"] = hold_ms
        return self._post("/api/device/tap", params)

    def screenshot(self):
        response = self._http.request("POST", "/api/device/screenshot", {})
        if response.headers.get("content-type", "").split(";", 1)[0] != "image/jpeg":
            raise ZXTouchError("Screenshot did not return image/jpeg")
        return response.content

    def keyboard(self, action, *arguments):
        return self._fields("/api/device/keyboard", action, *arguments)

    def toast(self, *fields):
        """Wire route: actual native task12 takes title, content, duration (dialog)."""
        return self._fields("/api/device/toast", *fields)

    def vibrate(self, *fields):
        """Wire route: actual native task22 takes type, content, duration, position, font."""
        return self._fields("/api/device/vibrate", *fields)

    def alert(self, *fields):
        """Wire route: actual native task26 takes indicator action0/1/2."""
        return self._fields("/api/device/alert", *fields)

    def ocr(self, *fields):
        """Raw native OCR fields, retaining value and screenshot frame."""
        return self._fields("/api/device/ocr", *fields)

    def color(self, x, y):
        return self._fields("/api/device/color", x, y)

    def colors(self, *fields):
        return self._fields("/api/device/colors", *fields)

    def image_match(self, *fields):
        return self._fields("/api/device/image-match", *fields)

    def foreground_pid(self, *fields):
        """Wire route: native task29 is an input dialog with four string fields."""
        return self._fields("/api/device/foreground-pid", *fields)

    def respring(self):
        return self._post("/api/device/respring")

    def sleep(self, microseconds):
        return self._fields("/api/device/sleep", microseconds)

    def _screen_events(self, locking, passcode=None):
        action = "lock" if locking else "unlock"
        if not locking and (not isinstance(passcode, str) or len(passcode) != 6 or
                            any(c not in "0123456789" for c in passcode)):
            raise ValueError("Passcode must be six ASCII digits")
        terminal = "locked" if locking else "unlocked"
        with closing(self._http.ndjson("POST", "/api/device/" + action,
                                      {} if locking else {"passcode": passcode})) as events:
            for event in events:
                phase = event.get("phase")
                if phase == "failed" or event.get("error"):
                    error = event.get("error")
                    if not isinstance(error, dict):
                        error = {"error_code": error or "screen_control_failed"}
                    raise ZXTouchError("Screen control failed", error=error,
                                       outcome_unknown=event.get("outcome") == "unknown")
                if phase == terminal:
                    state = event.get("state")
                    if not isinstance(state, dict) or state.get("locked") is not locking:
                        raise ZXTouchError("Screen result lacks verified state", outcome_unknown=True)
                    yield event
                    return
                yield event
        raise ZXTouchError("Screen stream ended without terminal state; request was not replayed",
                           outcome_unknown=True)

    def lock_events(self):
        return self._screen_events(True)

    def unlock_events(self, passcode):
        return self._screen_events(False, passcode)

    @staticmethod
    def _screen_result(events):
        with closing(events):
            for event in events:
                result = event
        return result

    def lock(self):
        return self._screen_result(self.lock_events())

    def unlock(self, passcode):
        return self._screen_result(self.unlock_events(passcode))


class KaringNativeClient(NativeClient):
    def status(self):
        return self._post("/api/karing-native/status")

    def config(self):
        return self._post("/api/karing-native/config")

    def profiles(self):
        return self._post("/api/karing-native/profiles")

    def reload(self):
        return self._post("/api/karing-native/reload")

    def connection(self):
        return self._post("/api/karing-native/connection")

    def connect(self):
        return self._post("/api/karing-native/connect")

    def disconnect(self):
        return self._post("/api/karing-native/disconnect")

    def select(self, exit_tag, *, relay_tag=None, upstream_group=None):
        params = {"exit_tag": exit_tag}
        if relay_tag is not None:
            params["relay_tag"] = relay_tag
        if upstream_group is not None:
            params["upstream_group"] = upstream_group
        return self._post("/api/karing-native/select", params)
