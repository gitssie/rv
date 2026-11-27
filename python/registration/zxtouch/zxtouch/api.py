"""Public route inventory: wire path -> named Python entry point.

The coverage check compares this inventory to current TrollVNC source. Tests invoke
these entry points through the HTTP facade; the wildcard is the raw Karing proxy.
"""
APPLE_METHODS = {
    "changePassword": "change_password", "queryState": "query_state",
    "queryAccountState": "query_account_state", "signInAppStore": "sign_in_app_store",
    "signOutAppStore": "sign_out_app_store", "enableICloud": "enable_icloud",
    "signOutAppleID": "sign_out_apple_id", "signOutICloud": "sign_out_icloud",
    "disableFindMy": "disable_find_my", "queryName": "query_name", "queryEmail": "query_email",
    "setName": "set_name", "beginAddingContactEmail": "begin_adding_contact_email",
    "verifyContactEmail": "verify_contact_email", "setForwardingEmail": "set_forwarding_email",
    "querySignInWithAppleApps": "query_sign_in_with_apple_apps", "stopUsingAppleID": "stop_using_apple_id",
    "queryICloudDevices": "query_icloud_devices", "removeOtherICloudDevices": "remove_other_icloud_devices",
}
APP_STATE_METHODS = ("list", "edit", "backup", "backup_and_reset", "restore", "delete", "verify", "launch", "stop", "status", "claim", "release", "ownership")
ROUTES = {
    "/api/control/connect": "__init__", "/api/control/disconnect": "control.disconnect",
    "/api/control/authorize": "control.authorize",
    **{"/api/apps/" + name: "apps." + name.replace("-", "_")
       for name in ("list", "launch", "stop", "restart", "foreground", "icon", "access-token")},
    **{"/api/device/" + name: "device." + name.replace("-", "_") for name in (
        "home", "clipboard", "info", "public-ip", "ip-info", "touch", "tap", "screenshot", "keyboard", "toast", "vibrate",
        "alert", "ocr", "color", "colors", "image-match", "foreground-pid", "respring", "sleep")},
    "/api/device/lock": "device.lock_events", "/api/device/unlock": "device.unlock_events",
    **{"/api/scripts/" + name: "scripts." + name for name in ("shell", "start", "stop")},
    **{"/api/apple/" + name: "apple." + python_name for name, python_name in APPLE_METHODS.items()},
    **{"/api/apple/" + name: "apple." + name for name in ("result", "submit_code", "cancel_challenge")},
    **{"/api/app-state/" + name: "app_state." + name for name in APP_STATE_METHODS},
    **{"/api/app-state/" + name: "app_state." + name for name in ("result", "stream", "download", "upload")},
    **{"/api/karing-native/" + name: "karing_native." + name for name in (
        "status", "config", "profiles", "reload", "connection", "connect", "disconnect", "select")},
    "/api/karing/*": "karing.request_raw / karing.stream",
}
