"""TrollVNC HTTP/2 client with the established Python automation method names."""
import socket
from io import BytesIO

from PIL import Image

from .app_state import AppStateClient
from .http import ControlHTTP, ZXTouchError
from .karing import KaringClient
from .apple import AppleClient
from .services import ControlClient, AppsClient, DeviceClient, ScriptsClient, KaringNativeClient


class zxtouch:
    def __init__(self, ip, port=6000, password="", timeout=None, *, transport=None):
        self._http = ControlHTTP(ip, port, password,
                                 (socket.getdefaulttimeout() or 30) if timeout is None else timeout,
                                 transport=transport)
        self.app_state = AppStateClient(self)
        self.karing = KaringClient(self)
        self.apple = AppleClient(self)
        self.control = ControlClient(self)
        self.apps = AppsClient(self)
        self.device = DeviceClient(self)
        self.scripts = ScriptsClient(self)
        self.karing_native = KaringNativeClient(self)

    @property
    def capabilities(self):
        return self._http.capabilities

    def request(self, method, path, body=None, *, params=None):
        """Authenticated JSON request for current native and proxy routes."""
        return self._http.json(method, path, body, params=params)

    def request_raw(self, method, path, body=None, **options):
        """Return the HTTP response, including binary bytes and headers."""
        return self._http.raw(method, path, body, **options)

    def stream(self, method, path, body=None, **options):
        """Context-managed raw HTTP stream; caller closes/cancels on leaving with."""
        return self._http.stream(method, path, body, check_status=False, **options)

    def _fields(self, route, *fields):
        try:
            value = self.request("POST", route, {"fields": [str(x) for x in fields]})
        except ZXTouchError as error:
            if error.outcome_unknown:
                raise
            return False, str(error)
        return True, value.get("value", "")

    def _values(self, route, fields, names):
        ok, value = self._fields(route, *fields)
        if not ok:
            return False, value
        parts = value.split(";;")
        if len(parts) != len(names):
            raise ZXTouchError("Malformed native helper response")
        return True, dict(zip(names, parts))

    def screenshot(self):
        response = self._http.request("POST", "/api/device/screenshot", {})
        if response.headers.get("content-type", "").split(";", 1)[0] != "image/jpeg":
            raise ZXTouchError("Screenshot did not return image/jpeg")
        return response.content

    def touch(self, type, finger_index, x, y):
        return self.touch_with_list([{"type": type, "finger_index": finger_index, "x": x, "y": y}])

    def touch_with_list(self, touch_list):
        touches = [{"type": t["type"], "finger": t["finger_index"], "x": t["x"], "y": t["y"]}
                   for t in touch_list]
        self.request("POST", "/api/device/touch", {"touches": touches})

    def switch_to_app(self, bundle_identifier):
        self.request("POST", "/api/apps/launch", {"bundle_id": bundle_identifier})
        return True, ""

    def show_alert_box(self, title, content, duration):
        return self._fields("/api/device/toast", title, content, duration)

    def run_shell_command(self, command):
        # Native result is a base64 JSON string, retained verbatim for old callers.
        return self._fields("/api/scripts/shell", command)

    def prompt_input(self, title="ZXTouch", message="", placeholder="", default_value=""):
        return self._fields("/api/device/foreground-pid", title, message, placeholder, default_value)

    def start_touch_recording(self):
        raise NotImplementedError("Touch recording is excluded from the current service")

    def stop_touch_recording(self):
        raise NotImplementedError("Touch recording is excluded from the current service")

    def accurate_usleep(self, microseconds):
        return self._fields("/api/device/sleep", microseconds)

    def play_script(self, script_absolute_path):
        return self._fields("/api/scripts/start", script_absolute_path)

    def force_stop_script_play(self):
        return self._fields("/api/scripts/stop")

    def image_match(self, template_path, acceptable_value=.8, max_try_times=2, scaleRation=.8):
        return self._values("/api/device/image-match",
                            [template_path, max_try_times, acceptable_value, scaleRation],
                            ["x", "y", "width", "height"])

    def show_toast(self, toast_type, content, duration, position=0, fontSize=0):
        return self._fields("/api/device/vibrate", toast_type, content, duration, position, fontSize)

    def pick_color(self, x, y):
        return self._values("/api/device/color", [x, y], ["red", "green", "blue"])

    def search_color(self, region, red_min, red_max, green_min, green_max, blue_min, blue_max,
                     pixel_to_skip=0):
        if len(region) != 4:
            raise ValueError("region must be (x, y, width, height)")
        return self._values("/api/device/colors",
                            [1, *region, red_min, red_max, green_min, green_max,
                             blue_min, blue_max, pixel_to_skip],
                            ["x", "y", "red", "green", "blue"])

    def show_keyboard(self):
        return self._fields("/api/device/keyboard", 2, 2)

    def hide_keyboard(self):
        return self._fields("/api/device/keyboard", 2, 1)

    def paste_from_clipboard(self):
        return self._fields("/api/device/keyboard", 5)

    def get_text_from_clipboard(self):
        return self._fields("/api/device/keyboard", 6)

    def set_clipboard_text(self, text):
        return self._fields("/api/device/keyboard", 7, text)

    def insert_text(self, text):
        return self._fields("/api/device/keyboard", 1, text)

    def move_cursor(self, offset):
        return self._fields("/api/device/keyboard", 3, offset)

    def get_screen_size(self):
        # The current /info route returns device metadata, not legacy task25 fields.
        # Read dimensions from an in-memory screenshot; no shell or disk write.
        with Image.open(BytesIO(self.screenshot())) as image:
            width, height = image.size
        return True, {"width": str(width), "height": str(height)}

    def get_screen_orientation(self):
        reply = self._ocr_reply((0, 0, 0, 0))
        frame = reply.get("frame", {})
        if "orientation" not in frame:
            raise ZXTouchError("OCR response has no orientation frame")
        return True, str(frame["orientation"])

    def get_screen_scale(self):
        raise NotImplementedError("Current HTTP service does not expose screen scale")

    def get_device_info(self):
        info = self.request("POST", "/api/device/info", {})
        return True, {**info, "system_version": info["os_version"]}

    def get_battery_info(self):
        raise NotImplementedError("Current HTTP service does not expose battery state")

    def _ocr_reply(self, region, custom_words=(), minimum_height="", recognition_level=0,
                   languages=(), auto_correct=0, debug_image_path=""):
        if len(region) != 4:
            raise ValueError("region must be (x, y, width, height)")
        fields = [1, ",,".join(map(str, region)), ",,".join(custom_words), minimum_height,
                  recognition_level, ",,".join(languages), auto_correct, debug_image_path]
        return self.request("POST", "/api/device/ocr", {"fields": [str(x) for x in fields]})

    def ocr(self, region, custom_words=(), minimum_height="", recognition_level=0,
            languages=(), auto_correct=0, debug_image_path=""):
        reply = self._ocr_reply(region, custom_words, minimum_height, recognition_level,
                                languages, auto_correct, debug_image_path)
        items = []
        for line in reply.get("value", "").split(";;"):
            if not line:
                continue
            fields = line.rsplit(",,", 4)
            if len(fields) != 5:
                raise ZXTouchError("Malformed OCR result")
            items.append(dict(zip(["text", "x", "y", "width", "height"], fields)))
        return True, items

    def get_supported_ocr_languages(self, recognition_level):
        ok, value = self._fields("/api/device/ocr", 2, recognition_level)
        return (True, value.split(";;") if value else []) if ok else (False, value)

    def disconnect(self):
        self._http.close()

    close = disconnect

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, traceback):
        try:
            self.disconnect()
        except Exception:
            if exc_type is None:
                raise
