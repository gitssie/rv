#!/usr/bin/env python3
"""Vendor a credential-free source snapshot of the sibling workflow and SDK.

Release packaging consumes this snapshot, never a developer's .venv/.env/emails.
Run again after changing the upstream Python implementation. --check verifies it.
"""
import argparse
from pathlib import Path

root = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--source", type=Path, default=root.parent)
parser.add_argument("--check", action="store_true")
args = parser.parse_args()
destination = root / "python/registration"
files = {}
for name in ("vinted", "zxtouch"):
    source = args.source / name
    for path in (source / name).rglob("*.py"):
        files[Path(name) / path.relative_to(source)] = path
    files[Path(name) / "pyproject.toml"] = source / "pyproject.toml"
files[Path("vinted/uv.lock")] = args.source / "vinted/uv.lock"
if any(not p.is_file() for p in files.values()):
    raise SystemExit("Missing upstream workflow/SDK source")

def source_bytes(path):
    data = path.read_bytes()
    # Keep vendored Python sources deterministic without empty lines at EOF.
    return data.rstrip(b"\r\n") + b"\n" if path.suffix == ".py" else data

if args.check:
    mismatches = [str(p) for p, source in files.items()
                  if not (destination / p).is_file() or (destination / p).read_bytes() != source_bytes(source)]
    if mismatches:
        raise SystemExit("Runtime source differs: " + ", ".join(mismatches))
    print(f"Registration runtime matches upstream ({len(files)} files)")
else:
    for path, source in files.items():
        target = destination / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(source_bytes(source))
    print(f"Updated {len(files)} runtime source files")
