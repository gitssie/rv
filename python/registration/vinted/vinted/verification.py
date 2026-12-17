"""Single retrieval and bounded polling of an explicit runtime code URL.

No redirects, URL logging, response-body logging or email resend actions.
"""

import json
import html
import re
import math
import time
from urllib.parse import urlsplit

import httpx


class VerificationError(RuntimeError):
    pass


_CODE = re.compile(r"[0-9]{6}\Z")
_LABEL = re.compile(
    r"(?:verification\s+code|security\s+code|one[-\s]time\s+code|otp\s+code|"
    r"code\s+de\s+vérification|验证码|驗證碼)"
    r"\s*(?:is|为|為|是)?\s*[:：]?\s*([0-9]{6})(?![0-9])", re.I)

_HTML_CONTENT = re.compile(r'\bvar\s+htmlContent\s*=\s*("(?:[^"\\]|\\.)*")\s*;')
_HTML_CODE = re.compile(
    r'<!--\s*Code\s*-->\s*<tr\b[^>]*>\s*<td\b[^>]*>\s*([0-9]{6})\s*</td>', re.I)


def _text_codes(body):
    candidates=set(_LABEL.findall(body))
    # The sender/brand is stable across locales; the surrounding prose is not.
    # Only isolated six-digit lines qualify, never dates, URLs or longer IDs.
    if re.search(r"\bvinted\b",body,re.I):
        candidates.update(re.findall(r"(?m)^[ \t]*([0-9]{6})[ \t]*\r?$",body))
    return candidates


def _html_codes(body):
    """Decode the provider's JSON string without executing JavaScript."""
    documents = [body]
    for match in _HTML_CONTENT.finditer(body):
        try:
            documents.append(json.loads(match.group(1)))
        except ValueError:
            continue
    candidates = set()
    for document in documents:
        document = html.unescape(document)
        visible = re.sub(r'<(script|style)\b[^>]*>.*?</\1\s*>', ' ', document, flags=re.I | re.S)
        visible = re.sub(r'<(?:br\b[^>]*|/(?:p|div|tr|td|h[1-6]|li)\s*)>', '\n', visible, flags=re.I)
        visible = re.sub(r'<[^>]+>', ' ', visible)
        candidates.update(_text_codes(visible))
        clean=re.sub(r'<(script|style)\b[^>]*>.*?</\1\s*>',' ',document,flags=re.I|re.S)
        candidates.update(re.findall(r'>\s*([0-9]{6})\s*<',clean))
    return candidates


def _body_codes(body):
    # A mail sender's <address> is not HTML. Route actual markup through the
    # visible-content parser so script/style numbers cannot become candidates.
    if re.search(r'<(?:!doctype|/?(?:html|body|div|p|table|tr|td|span|script|style|br|h[1-6]))(?:\s|>|/)',body,re.I):
        return _html_codes(body)
    return _text_codes(body)


def extract_code(body):
    body = body.strip()
    if _CODE.fullmatch(body):
        return body
    candidates = set()
    try:
        value = json.loads(body)
    except (ValueError, TypeError):
        value = None
        candidates.update(_body_codes(body))
    nodes = [value]
    if isinstance(value, dict):
        nodes.extend(value.get(k) for k in ("data", "result"))
    for node in nodes:
        if isinstance(node, str):
            if _CODE.fullmatch(node):
                candidates.add(node)
            else:
                candidates.update(_body_codes(node))
        elif isinstance(node, dict):
            for key in ("code", "verification_code", "verificationCode", "otp"):
                candidate = node.get(key)
                if isinstance(candidate, str) and _CODE.fullmatch(candidate):
                    candidates.add(candidate)
            for key in ("message", "text", "body", "content", "sms"):
                candidate = node.get(key)
                if isinstance(candidate, str):
                    candidates.update(_body_codes(candidate))
    if len(candidates) != 1:
        raise VerificationError("No unique six-digit verification code in response")
    return candidates.pop()


def validate_code_url(url):
    try:
        parsed = urlsplit(url)
        valid = (parsed.scheme in ("https", "http") and parsed.hostname
                 and parsed.username is None and parsed.password is None and not parsed.fragment)
    except ValueError:
        valid = False
    if not valid:
        raise VerificationError("Expected an HTTP(S) URL without userinfo or fragment")


def fetch_code(url, *, timeout=10, transport=None):
    """One GET; keep credentials in memory and preserve code leading zeroes."""
    validate_code_url(url)
    try:
        with httpx.Client(timeout=timeout, follow_redirects=False, trust_env=False,
                          transport=transport) as client:
            with client.stream("GET", url) as response:
                if not 200 <= response.status_code < 300:
                    raise VerificationError("Verification endpoint returned a non-success status")
                data = bytearray()
                for chunk in response.iter_bytes():
                    if len(data) + len(chunk) > 65536:
                        raise VerificationError("Verification response exceeds 64 KiB")
                    data.extend(chunk)
        return extract_code(data.decode("utf-8"))
    except (httpx.HTTPError, UnicodeError):
        raise VerificationError("Verification request failed; no automatic retry") from None


def wait_for_code(url, *, timeout=200., poll_interval=10., transport=None):
    """Poll the supplied code source; never request a new email or submit input.

    First GET is immediate, then wait 10s between unsuccessful attempts. The
    200s default deadline includes requests and waits. Never log URL/body/code.
    """
    if any(not math.isfinite(x) or x <= 0 for x in (timeout, poll_interval)):
        raise ValueError("Timeout and poll interval must be finite and positive")
    deadline = time.monotonic() + timeout
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise VerificationError("Verification code unavailable before deadline; inform the user")
        try:
            code = fetch_code(url, timeout=min(10., remaining), transport=transport)
        except VerificationError:
            code = None
        if code is not None and time.monotonic() < deadline:
            return code
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise VerificationError("Verification code unavailable before deadline; inform the user")
        time.sleep(min(poll_interval, remaining))
