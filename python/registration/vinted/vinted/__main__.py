"""Read-only preflight for the Vinted workflow. Does not launch or register."""

import argparse
import getpass
import json

from zxtouch.client import zxtouch
from zxtouch.app_state_checks import FLAGS

from . import BUNDLE_ID


def preflight(device):
    catalog = device.app_state.check_current_state(BUNDLE_ID)
    current = catalog.get("current_idfv")
    backups = catalog.get("backups", [])
    return {
        "bundle_id": BUNDLE_ID,
        "current_idfv": current,
        "backup_count": len(backups),
        "current_backups": [{k:b.get(k) for k in ("backup_id", "idfv", "owner")}
                            for b in backups if current and b.get("idfv") == current],
        "flagged_backups": [{"backup_id":b.get("backup_id"), "flags":[k for k in FLAGS if b.get(k)]}
                            for b in backups if any(b.get(k) for k in FLAGS)],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", required=True)
    parser.add_argument("--port", type=int, default=6000)
    parser.add_argument("--timeout", type=float, default=15)
    args = parser.parse_args()
    device = zxtouch(args.host, port=args.port,
                     password=getpass.getpass("ZXTouch password: "), timeout=args.timeout)
    try:
        print(json.dumps(preflight(device), ensure_ascii=False, indent=2))
    finally:
        device.disconnect()


if __name__ == "__main__":
    main()
