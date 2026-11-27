"""Live OCR targeting and RV-compatible literal paste over ZXTouch HTTP/2."""

import math
import time
from dataclasses import dataclass

from .http import ZXTouchError
from .random_touch import RandomTouch


@dataclass(frozen=True)
class Element:
    text: str
    x: float
    y: float
    width: float
    height: float


class Interaction:
    def __init__(self, device, bundle_id, *, rng=None):
        self.device = device
        self.bundle_id = bundle_id
        self.touch = RandomTouch(device, rng=rng)
        self.last_tap = None

    def _foreground(self):
        if self.device.apps.foreground().get("bundle_id") != self.bundle_id:
            self.last_tap = None
            raise RuntimeError("Expected foreground app changed; inspect before continuing")

    def observe(self):
        self._foreground()
        reply = self.device._ocr_reply((0, 0, 0, 0), minimum_height=.005,
                                        languages=("fr-FR", "en-US"))
        self._foreground()
        frame = reply.get("frame", {})
        if (not all(isinstance(frame.get(k), int) for k in ("width", "height", "orientation"))
                or frame["width"] <= 0 or frame["height"] <= 0):
            raise RuntimeError("OCR lacks valid frame geometry")
        elements = []
        for line in reply.get("value", "").split(";;"):
            if not line:
                continue
            parts = line.rsplit(",,", 4)
            if len(parts) != 5:
                raise RuntimeError("Malformed OCR element")
            e = Element(parts[0].strip(), *map(float, parts[1:]))
            if (not all(math.isfinite(v) for v in (e.x, e.y, e.width, e.height))
                    or e.width <= 0 or e.height <= 0):
                raise RuntimeError("Invalid OCR bounds")
            # Partially visible labels are not safe targets, but must not block
            # other fully visible controls in the same screenshot.
            if (e.x < 0 or e.y < 0 or e.x + e.width > frame["width"]
                    or e.y + e.height > frame["height"]):
                continue
            elements.append(e)
        return frame, elements

    def _hold(self, x, y, frame, milliseconds):
        self._foreground()
        reply = self.device.device.tap(x, y, frame, hold_ms=milliseconds)
        if reply.get("ok") is not True or reply.get("error"):
            raise ZXTouchError("Native touch result is unconfirmed", outcome_unknown=True)

    def wait_for_text(self, *texts, timeout=45., poll_interval=.5):
        """Observe fresh OCR until all exact labels appear; never send input.

        A splash/animation is polled, not tapped again. Foreground changes,
        transport errors and malformed observations propagate without replay.
        Returns the matching (frame, elements) snapshot.
        """
        if not texts or any(not isinstance(t, str) or not t for t in texts):
            raise ValueError("At least one nonempty OCR label is required")
        if (not math.isfinite(timeout) or timeout <= 0
                or not math.isfinite(poll_interval) or poll_interval <= 0):
            raise ValueError("Timeout and poll interval must be finite and positive")
        deadline = time.monotonic() + timeout
        while True:
            frame, elements = self.observe()
            if time.monotonic() >= deadline:
                raise TimeoutError("Expected screen did not appear before the OCR deadline")
            if set(texts).issubset({e.text for e in elements}):
                return frame, elements
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Expected screen did not appear before the OCR deadline")
            time.sleep(min(poll_interval, remaining))

    def tap_text(self, text):
        self.last_tap = None
        frame, elements = self.observe()
        matches = [e for e in elements if e.text == text]
        if len(matches) != 1:
            raise RuntimeError("Text target absent or ambiguous")
        return self.tap_element(matches[0], frame)

    def tap_element(self, element, frame):
        self.last_tap = None
        sample = self.touch.sample_box(element)
        if not (0 <= sample.x < frame["width"] and 0 <= sample.y < frame["height"]):
            raise ValueError("Tap outside frame")
        self._hold(sample.x, sample.y, frame, round(sample.hold_seconds * 1000))
        self.last_tap = (frame.copy(), sample.x, sample.y)
        return sample

    def paste(self, text):
        """Dispatch once. ACK is not field verification; caller must reconcile OCR.

        Follows RV: 150ms delay, 900–1100ms hold, 80ms gap, 100–120ms hold.
        One bounded normal offset, at most 2 pixels per axis, is shared by holds.
        Native frame-bound holds release on connection loss. No fallback/replay.
        """
        anchor, self.last_tap = self.last_tap, None
        if anchor is None:
            raise RuntimeError("Paste requires a preceding verified field tap")
        if (not isinstance(text, str) or not text or len(text.encode("utf-16-le")) // 2 > 128
                or any(ord(c) < 32 or 127 <= ord(c) <= 159 for c in text)):
            raise ValueError("Expected 1–128 UTF-16 units without control characters")
        caps = self.device.control.authorize()
        if caps.get("keyboard_literal") != 1 or caps.get("device_tap_hold") != 1:
            raise RuntimeError("Literal keyboard and native tap hold capabilities required")
        self._foreground()
        reply = self.device.request("POST", "/api/device/keyboard", {"fields": ["8", text]})
        if not (reply.get("ok") is True or isinstance(reply.get("value"), str)):
            raise ZXTouchError("Literal paste result is unconfirmed", outcome_unknown=True)
        self._finish_paste(anchor)

    def paste_staged(self, text, *, publication_delay=1.):
        """Explicit clipboard7/readback/delay/paste5 path, never an automatic retry.

        This is a client workaround for literal8 delivery failures, not a proof
        of pasteboard publication readiness. Caller still verifies actual input.
        """
        anchor, self.last_tap = self.last_tap, None
        if anchor is None:
            raise RuntimeError("Paste requires a preceding verified field tap")
        if (not isinstance(text, str) or not text or len(text.encode("utf-16-le")) // 2 > 128
                or any(ord(c) < 32 or 127 <= ord(c) <= 159 for c in text)):
            raise ValueError("Expected 1–128 UTF-16 units without control characters")
        if not math.isfinite(publication_delay) or not .1 <= publication_delay <= 5:
            raise ValueError("Publication delay must be 0.1–5 seconds")
        if self.device.control.authorize().get("device_tap_hold") != 1:
            raise RuntimeError("Native tap hold capability required")
        self._foreground()
        reply = self.device.request("POST", "/api/device/keyboard", {"fields": ["7", text]})
        if not (reply.get("ok") is True or isinstance(reply.get("value"), str)):
            raise ZXTouchError("Clipboard write result is unconfirmed", outcome_unknown=True)
        readback = self.device.request("POST", "/api/device/keyboard", {"fields": ["6"]})
        if readback.get("value") != text:
            raise RuntimeError("Clipboard readback does not match input")
        time.sleep(publication_delay)
        self._foreground()
        reply = self.device.request("POST", "/api/device/keyboard", {"fields": ["5"]})
        if not (reply.get("ok") is True or isinstance(reply.get("value"), str)):
            raise ZXTouchError("Paste result is unconfirmed", outcome_unknown=True)
        self._finish_paste(anchor)

    def _finish_paste(self, anchor):
        try:
            self._post_paste_touch(anchor)
        except Exception:
            raise ZXTouchError("Paste was dispatched; subsequent touch result is unconfirmed",
                               outcome_unknown=True) from None
        except BaseException as error:
            error.outcome_unknown = True
            raise

    def _post_paste_touch(self, anchor):
        frame, x, y = anchor
        normal = lambda: max(-3., min(3., self.touch.rng.gauss(0, 1))) / 3
        long_ms = round(1000 + normal() * 100)
        short_ms = round(110 + normal() * 10)
        x = min(frame["width"] - 1, max(0, round(x) + round(normal() * 2)))
        y = min(frame["height"] - 1, max(0, round(y) + round(normal() * 2)))
        time.sleep(.150)
        self._hold(x, y, frame, long_ms)
        time.sleep(.080)
        self._hold(x, y, frame, short_ms)
