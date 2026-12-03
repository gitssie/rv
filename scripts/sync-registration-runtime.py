#!/usr/bin/env python3
"""Snapshot committed workflow/SDK sources; never include local runtime data."""
import argparse
import hashlib
from pathlib import Path
import subprocess
import re
from registration_resource import MANIFEST, allowed_file, fingerprint, json_bytes

root = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--source", type=Path, default=root.parent)
parser.add_argument("--check", action="store_true")
args = parser.parse_args()
destination = root / "python/registration"
files, packages = {}, {}
for name in ("vinted", "zxtouch"):
    source = args.source / name
    if Path(subprocess.check_output(["git", "-C", str(source), "rev-parse", "--show-toplevel"], text=True).strip()).resolve() != source.resolve():
        raise SystemExit(f"{name} must have its own Git repository")
    revision = subprocess.check_output(["git", "-C", str(source), "rev-parse", "HEAD"], text=True).strip()
    project = (source / "pyproject.toml").read_text().split("[project]", 1)[1].split("\n[", 1)[0]
    version = re.search(r'^version\s*=\s*"([^"]+)"\s*$', project, re.MULTILINE)
    if not version:
        raise SystemExit("Project requires an explicit package version: " + name)
    packages[name] = {"version": version[1], "revision": revision}
    tracked = subprocess.check_output(["git", "-C", str(source), "ls-tree", "-r", "--name-only", "-z", "HEAD", "--", name]).decode().split("\0")
    selected = [source / path for path in tracked if path.endswith(".py")] + [source / "pyproject.toml"]
    selected += [source / "uv.lock"] if name == "vinted" else [source / "LICENSE.upstream"]
    for path in selected:
        relative = path.relative_to(source)
        target = (Path(name) / relative).as_posix()
        if not allowed_file(target) or path.is_symlink() or any((source / parent).is_symlink() for parent in relative.parents):
            raise SystemExit("Invalid or linked runtime source: " + target)
        committed = subprocess.check_output(["git", "-C", str(source), "show", f"HEAD:{relative.as_posix()}"])
        if not path.is_file():
            raise SystemExit("Missing committed source: " + target)
        data = path.read_bytes()
        if data != committed:
            raise SystemExit("Commit runtime source before publishing: " + target)
        files[target] = data.rstrip(b"\r\n") + b"\n" if path.suffix == ".py" else data
manifest = {"format_version": 1, "packages": packages,
            "files": {name: hashlib.sha256(data).hexdigest() for name, data in sorted(files.items())}}
manifest["resource_id"] = fingerprint(manifest)
files[MANIFEST] = json_bytes(manifest)
if destination.is_symlink() or any(p.is_symlink() for p in destination.rglob("*")):
    raise SystemExit("Runtime snapshot cannot contain symbolic links")
existing = {p.relative_to(destination).as_posix() for p in destination.rglob("*") if p.is_file()}
unexpected = {name for name in existing if name != MANIFEST and not allowed_file(name)}
if unexpected:
    raise SystemExit("Unexpected snapshot files: " + ", ".join(sorted(unexpected)))
if args.check:
    mismatches = sorted(existing - set(files)) + [name for name, data in files.items()
        if not (destination / name).is_file() or (destination / name).read_bytes() != data]
    if mismatches:
        raise SystemExit("Runtime source differs: " + ", ".join(mismatches))
    print(f"Registration runtime matches committed sources ({len(files)} files)")
else:
    for name in existing - set(files):
        (destination / name).unlink()
    for name, data in files.items():
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
    print(f"Updated {len(files)} versioned runtime files")
