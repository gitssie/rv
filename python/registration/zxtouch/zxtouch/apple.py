"""All current native Apple methods; challenge codes are supplied explicitly by caller."""
from .operations import OperationClient, OperationServiceError, OperationTimeout
from .http import ZXTouchError


class AppleServiceError(OperationServiceError):
    pass


class AppleTimeout(OperationTimeout):
    pass


class AppleClient(OperationClient):
    prefix = "apple"
    statuses = ("queued", "running", "requires_verification_code", "completed")
    terminal_statuses = ("requires_verification_code", "completed")
    error_type = AppleServiceError
    timeout_type = AppleTimeout

    @classmethod
    def _validate(cls, record, **kwargs):
        record = super()._validate(record, **kwargs)
        if record["status"] == "requires_verification_code":
            challenge = record.get("challenge")
            if not isinstance(challenge, dict) or not isinstance(challenge.get("challenge_id"), str) or not challenge["challenge_id"]:
                raise ZXTouchError("Malformed Apple verification challenge", outcome_unknown=True,
                                   operation_id=record["operation_id"])
        return record

    @classmethod
    def _completed(cls, record):
        record = super()._completed(record)
        if record["result"].get("outcome") in ("failed", "unknown"):
            raise AppleServiceError(record)
        return record

    def _challenge(self, action, operation_id, challenge_id, code=None):
        params = {"operation_id": operation_id, "challenge_id": challenge_id}
        if code is not None:
            if not isinstance(code, str) or len(code) != 6 or any(c not in "0123456789" for c in code):
                raise ValueError("Verification code must be six ASCII digits, retaining leading zeros")
            params["code"] = code
        try:
            result = self._http.json("POST", "/api/apple/" + action, params)
        except ZXTouchError as error:
            error.operation_id = operation_id
            raise
        if not isinstance(result, dict) or result.get("operation_id") != operation_id or result.get("accepted") is not True:
            raise ZXTouchError("Malformed Apple challenge acknowledgement", outcome_unknown=True,
                               operation_id=operation_id)
        return result

    def submit_code(self, operation_id, challenge_id, code):
        return self._challenge("submit_code", operation_id, challenge_id, code)

    def cancel_challenge(self, operation_id, challenge_id):
        return self._challenge("cancel_challenge", operation_id, challenge_id)

    def query_state(self):
        return self.invoke("queryState")

    def query_account_state(self):
        return self.invoke("queryAccountState")

    def sign_in_app_store(self, apple_id, password):
        return self.invoke("signInAppStore", {"apple_id": apple_id, "password": password})

    def sign_out_app_store(self, apple_id):
        return self.invoke("signOutAppStore", {"apple_id": apple_id})

    def change_password(self, apple_id, password, new_password, *, device_passcode=None):
        params = {"apple_id": apple_id, "password": password, "new_password": new_password}
        if device_passcode is not None:
            params["device_passcode"] = device_passcode
        return self.invoke("changePassword", params)

    def enable_icloud(self, apple_id, password, device_passcode):
        return self.invoke("enableICloud", {"apple_id": apple_id, "password": password,
                                           "device_passcode": device_passcode})

    def sign_out_apple_id(self, apple_id, *, local_data_policy):
        return self.invoke("signOutAppleID", {"apple_id": apple_id, "local_data_policy": local_data_policy})

    def sign_out_icloud(self, apple_id, *, local_data_policy):
        return self.invoke("signOutICloud", {"apple_id": apple_id, "local_data_policy": local_data_policy})

    def disable_find_my(self, apple_id, password):
        return self.invoke("disableFindMy", {"apple_id": apple_id, "password": password})

    def query_name(self, apple_id):
        return self.invoke("queryName", {"apple_id": apple_id})

    def query_email(self, apple_id):
        return self.invoke("queryEmail", {"apple_id": apple_id})

    def set_name(self, apple_id, first_name, last_name):
        return self.invoke("setName", {"apple_id": apple_id, "first_name": first_name, "last_name": last_name})

    def begin_adding_contact_email(self, apple_id, email):
        return self.invoke("beginAddingContactEmail", {"apple_id": apple_id, "email": email})

    def verify_contact_email(self, apple_id, challenge_id, code):
        if not isinstance(code, str) or len(code) != 6 or any(c not in "0123456789" for c in code):
            raise ValueError("Verification code must be six ASCII digits")
        return self.invoke("verifyContactEmail", {"apple_id": apple_id, "challenge_id": challenge_id, "code": code})

    def set_forwarding_email(self, apple_id, email):
        return self.invoke("setForwardingEmail", {"apple_id": apple_id, "email": email})

    def query_sign_in_with_apple_apps(self, apple_id):
        return self.invoke("querySignInWithAppleApps", {"apple_id": apple_id})

    def stop_using_apple_id(self, apple_id, bundle_id):
        return self.invoke("stopUsingAppleID", {"apple_id": apple_id, "bundle_id": bundle_id})

    def query_icloud_devices(self, apple_id):
        return self.invoke("queryICloudDevices", {"apple_id": apple_id})

    def remove_other_icloud_devices(self, apple_id):
        return self.invoke("removeOtherICloudDevices", {"apple_id": apple_id})
