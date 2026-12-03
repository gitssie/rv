"""Validate and package the credential-free, versioned registration snapshot."""
import hashlib
import json
from pathlib import Path
import re
import zipfile

MANIFEST = "runtime-manifest.json"


def json_bytes(value):
    return (json.dumps(value, sort_keys=True, indent=2, ensure_ascii=True) + "\n").encode()


def allowed_file(name):
    parts = Path(name).parts
    if name in {"vinted/pyproject.toml", "vinted/uv.lock", "zxtouch/pyproject.toml", "zxtouch/LICENSE.upstream"}:
        return True
    return (len(parts) >= 3 and parts[0] in {"vinted", "zxtouch"}
            and parts[1] == parts[0] and name.endswith(".py")
            and all(part.isidentifier() and part != "__pycache__" for part in parts[2:-1])
            and Path(parts[-1]).stem.isidentifier())


def fingerprint(manifest):
    return hashlib.sha256(json_bytes({k: v for k, v in manifest.items() if k != "resource_id"})).hexdigest()


def validate(root):
    root = Path(root)
    if root.is_symlink():
        raise ValueError("Runtime source cannot be a symbolic link")
    manifest = json.loads((root / MANIFEST).read_text())
    if set(manifest) != {"format_version", "resource_id", "packages", "files"} or manifest["format_version"] != 1:
        raise ValueError("Unsupported runtime manifest")
    if manifest["resource_id"] != fingerprint(manifest):
        raise ValueError("Runtime manifest fingerprint mismatch")
    if set(manifest["packages"]) != {"vinted", "zxtouch"}:
        raise ValueError("Runtime package set is incomplete")
    for package in manifest["packages"].values():
        if (set(package) != {"version", "revision"}
                or not re.fullmatch(r"[0-9A-Za-z][0-9A-Za-z.+_-]*", package["version"])
                or not re.fullmatch(r"[0-9a-f]{40}", package["revision"])):
            raise ValueError("Invalid package provenance")
    files = manifest["files"]
    required = {"vinted/pyproject.toml", "vinted/uv.lock", "vinted/vinted/rv_bridge.py",
                "zxtouch/pyproject.toml", "zxtouch/zxtouch/__init__.py", "zxtouch/LICENSE.upstream"}
    if not isinstance(files, dict) or not required.issubset(files):
        raise ValueError("Runtime file list is incomplete")
    actual = set()
    for path in root.rglob("*"):
        if path.is_symlink():
            raise ValueError("Runtime contains a symbolic link")
        if path.is_file():
            name = path.relative_to(root).as_posix()
            if name != MANIFEST and not allowed_file(name):
                raise ValueError(f"Unexpected runtime file: {name}")
            actual.add(name)
    if actual != set(files) | {MANIFEST}:
        raise ValueError("Runtime files differ from the manifest")
    for name, digest in files.items():
        if not allowed_file(name) or not re.fullmatch(r"[0-9a-f]{64}", digest):
            raise ValueError("Invalid runtime file entry")
        if hashlib.sha256((root / name).read_bytes()).hexdigest() != digest:
            raise ValueError(f"Runtime source hash mismatch: {name}")
    return manifest


def package(root, output):
    root, output = Path(root), Path(output)
    manifest = validate(root)
    output.mkdir(parents=True, exist_ok=True)
    stem = f"rv-registration-{manifest['packages']['vinted']['version']}-{manifest['resource_id'][:16]}"
    archive = output / (stem + ".zip")
    sidecar = output / (stem + ".json")
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as zipped:
        for name in sorted([*manifest["files"], MANIFEST]):
            info = zipfile.ZipInfo("registration/" + name, date_time=(1980, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            zipped.writestr(info, (root / name).read_bytes())
    sidecar.write_bytes(json_bytes(manifest))
    checksum = output / "SHA256SUMS-registration.txt"
    checksum.write_text("".join(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
                                for path in (archive, sidecar)), encoding="ascii")
    return archive
