"""Bounded HTTP-failure retries and independently resumable read-only IP waiting."""
import ipaddress
import math
import time
from urllib.parse import urlsplit
import httpx
from zxtouch.http import ZXTouchError


class IPChangeError(RuntimeError):
    def __init__(self, message, *, error_code, change_requested=False, http_status=None):
        super().__init__(message)
        self.error_code = error_code
        self.change_requested = change_requested
        self.http_status = http_status
        self.outcome_unknown = change_requested and error_code == "action_outcome_unknown"


def _ipv4(value):
    try:
        address = ipaddress.IPv4Address(value) if isinstance(value, str) else None
        if address is None or not address.is_global: raise ValueError
        return str(address)
    except (ValueError, ipaddress.AddressValueError):
        raise IPChangeError("Expected a public IPv4 address", error_code="invalid_response") from None


def validate_change_url(value):
    try:
        httpx.URL(value)
        url = urlsplit(value)
        valid = (url.scheme in ("https", "http") and url.hostname and not url.fragment
                 and url.username is None and url.password is None)
    except (ValueError, TypeError, httpx.InvalidURL):
        valid = False
    if not valid: raise ValueError("Expected an HTTP(S) action URL without userinfo or fragment") from None


def _positive(*values):
    if any(not isinstance(v, (int,float)) or isinstance(v,bool) or not math.isfinite(v) or v <= 0 for v in values):
        raise ValueError("Timeouts and polling intervals must be finite and positive")


def read_phone_ip(device, *, requested=False):
    """One phone query. None means a specifically retryable network transition."""
    try:
        reply = device.device.public_ip()
    except ZXTouchError:
        raise IPChangeError("Device public-IP query failed; action must not be replayed",
                            error_code="device_query_failed", change_requested=requested) from None
    if not isinstance(reply, dict):
        raise IPChangeError("Invalid device public-IP response", error_code="invalid_response",change_requested=requested)
    if reply.get("ok") is True or ("ok" not in reply and "error" not in reply and "ip" in reply):
        try: return _ipv4(reply.get("ip"))
        except IPChangeError as error:
            error.change_requested = requested
            raise
    error = reply.get("error")
    if not isinstance(error,dict):
        raise IPChangeError("Invalid device public-IP error",error_code="invalid_response",change_requested=requested)
    code=error.get("error_code")
    if code not in ("network_unavailable","network_error","timeout","device_unreachable") or error.get("retryable") is not True:
        raise IPChangeError("Device public-IP query rejected",error_code=code,change_requested=requested)
    return None


def wait_for_phone_ip(device, *, timeout=30., poll_interval=2.):
    _positive(timeout,poll_interval)
    deadline=time.monotonic()+timeout
    while time.monotonic()<deadline:
        result=read_phone_ip(device)
        if result is not None and time.monotonic()<deadline: return result
        time.sleep(min(poll_interval,max(0,deadline-time.monotonic())))
    raise IPChangeError("Could not obtain phone egress before action",error_code="timeout")


def request_ip_change(change_url, *, timeout=10., transport=None, retry_timeout=120., retry_interval=30.):
    """Retry explicit HTTP failures every 30s for at most 120s; unknown outcomes stop."""
    validate_change_url(change_url)
    _positive(timeout,retry_timeout,retry_interval)
    deadline=time.monotonic()+retry_timeout
    status=None
    try:
        with httpx.Client(timeout=timeout,trust_env=False,follow_redirects=False,transport=transport) as client:
            while True:
                started=time.monotonic()
                remaining=deadline-started
                if remaining<=0:break
                with client.stream("GET",change_url,timeout=min(timeout,remaining)) as response:
                    status=response.status_code
                    if 200<=status<300:return
                # Requests start no more often than every retry_interval seconds.
                delay=max(0,started+retry_interval-time.monotonic())
                remaining=deadline-time.monotonic()
                if remaining<=0:break
                time.sleep(min(delay,remaining))
        raise IPChangeError("IP change HTTP failures exhausted retry budget",
                            error_code="action_rejected",change_requested=True,http_status=status)
    except httpx.HTTPError:
        raise IPChangeError("IP change request outcome is unknown; not retried",
                            error_code="action_outcome_unknown",change_requested=True) from None


def wait_for_ip_candidate(device, *, timeout=180., poll_interval=2., settle_remaining=5.):
    """After settling, return any valid phone IP; history decides whether to rotate again."""
    _positive(timeout,poll_interval)
    if not math.isfinite(settle_remaining) or settle_remaining<0: raise ValueError("Invalid remaining settling interval")
    deadline=time.monotonic()+timeout
    if settle_remaining:time.sleep(min(settle_remaining,timeout))
    while time.monotonic()<deadline:
        current=read_phone_ip(device,requested=True)
        if current is not None and time.monotonic()<deadline:return current
        time.sleep(min(poll_interval,max(0,deadline-time.monotonic())))
    raise IPChangeError("Timed out reading phone egress after change",error_code="timeout",change_requested=True)


def wait_for_changed_ip(device, baseline, *, previous_ip=None, timeout=180., poll_interval=2., settle_remaining=5.):
    """Only wait/query. Flow stores the settling deadline before dispatch, and resumes remaining wait."""
    _positive(timeout,poll_interval)
    if not math.isfinite(settle_remaining) or settle_remaining<0: raise ValueError("Invalid remaining settling interval")
    baseline=_ipv4(baseline)
    previous=_ipv4(previous_ip) if previous_ip is not None else None
    deadline=time.monotonic()+timeout
    if settle_remaining:
        time.sleep(min(settle_remaining,timeout))
    while time.monotonic()<deadline:
        current=read_phone_ip(device,requested=True)
        if current is not None and current!=baseline and current!=previous and time.monotonic()<deadline:
            return {"previous_ip":baseline,"current_ip":current,"changed":True}
        time.sleep(min(poll_interval,max(0,deadline-time.monotonic())))
    raise IPChangeError("Timed out waiting for changed phone egress; registration must not start",
                        error_code="timeout",change_requested=True)


def change_registration_ip(device, change_url, *, previous_ip=None, timeout=180.,
                           poll_interval=2., request_timeout=10., initial_wait=5., transport=None):
    """Compatibility wrapper: baseline -> bounded action retries -> >=5s settle -> changed IP.

    timeout is a polling budget; an in-flight SDK call uses its own transport timeout.
    """
    _positive(timeout,poll_interval,request_timeout)
    if not math.isfinite(initial_wait) or initial_wait<5 or timeout<=initial_wait:
        raise ValueError("Initial wait must be at least5 seconds and shorter than timeout")
    validate_change_url(change_url)
    if previous_ip is not None: _ipv4(previous_ip)
    deadline=time.monotonic()+timeout
    baseline=wait_for_phone_ip(device,timeout=timeout,poll_interval=poll_interval)
    remaining=deadline-time.monotonic()
    if remaining<=initial_wait: raise IPChangeError("Insufficient egress budget before action",error_code="timeout")
    request_ip_change(change_url,timeout=min(request_timeout,remaining),transport=transport,
                      retry_timeout=min(120.,remaining-initial_wait))
    remaining=deadline-time.monotonic()
    if remaining<=0: raise IPChangeError("Egress deadline expired after action",error_code="timeout",change_requested=True)
    return wait_for_changed_ip(device,baseline,previous_ip=previous_ip,timeout=remaining,
                               poll_interval=poll_interval,settle_remaining=initial_wait)
