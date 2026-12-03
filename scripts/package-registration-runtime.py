#!/usr/bin/env python3
"""Build an independent registration resource using only the checked-in snapshot."""
import argparse
from pathlib import Path
from registration_resource import package, validate

root = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--source", type=Path, default=root / "python/registration")
parser.add_argument("--output-dir", type=Path, default=root / "dist")
parser.add_argument("--verify-only", action="store_true")
args = parser.parse_args()
try:
    if args.verify_only:
        manifest = validate(args.source)
        print("Verified registration resource " + manifest["resource_id"])
    else:
        print(package(args.source, args.output_dir))
except (OSError, ValueError, TypeError, KeyError) as error:
    parser.exit(1, f"Registration resource failed: {error}\n")
