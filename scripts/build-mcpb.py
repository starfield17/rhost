#!/usr/bin/env python3
"""Package the verified rhost release binaries as an MCP bundle."""

import argparse
import hashlib
import json
import re
import stat
import zipfile
from pathlib import Path


REPOSITORY = "https://github.com/starfield17/rhost"
PLATFORMS = ("darwin_amd64", "darwin_arm64", "linux_amd64", "linux_arm64")
LAUNCHER = r"""#!/bin/sh
set -eu

dir=$(CDPATH='' cd -P -- "$(dirname -- "$0")" && pwd)
os=$(uname -s)
case "$os" in
    Darwin) os=darwin ;;
    Linux) os=linux ;;
    *) printf 'rhost MCPB: unsupported OS: %s\n' "$os" >&2; exit 1 ;;
esac
arch=$(uname -m)
case "$arch" in
    arm64|aarch64) arch=arm64 ;;
    x86_64|amd64) arch=amd64 ;;
    *) printf 'rhost MCPB: unsupported architecture: %s\n' "$arch" >&2; exit 1 ;;
esac
exec "$dir/../bin/rhost_${os}_${arch}" mcp "$@"
"""


def json_text(data: dict) -> str:
    return json.dumps(data, indent=2) + "\n"


def manifest(version: str) -> dict:
    return {
        "manifest_version": "0.3",
        "name": "rhost",
        "version": version,
        "description": "Operate SSH Linux hosts over OpenSSH with recoverable runs, CAS file edits, and tmux sessions.",
        "author": {"name": "starfield17", "url": "https://github.com/starfield17"},
        "homepage": REPOSITORY,
        "repository": {"type": "git", "url": REPOSITORY},
        "license": "BSD-3-Clause",
        "compatibility": {"platforms": ["darwin", "linux"]},
        "server": {
            "type": "binary",
            "entry_point": "server/rhost-mcp.sh",
            "mcp_config": {"command": "${__dirname}/server/rhost-mcp.sh", "args": []},
        },
    }


def verified_binary(path: Path) -> bytes:
    binary = path.read_bytes()
    sidecar = path.with_name(path.name + ".sha256")
    record = sidecar.read_text(encoding="utf-8").removesuffix("\n")
    match = re.fullmatch(r"([0-9a-fA-F]{64}) [ *]" + re.escape(path.name), record)
    if match is None:
        raise ValueError(f"{sidecar}: expected a SHA-256 record for {path.name}")
    if hashlib.sha256(binary).hexdigest() != match[1].lower():
        raise ValueError(f"{path}: SHA-256 mismatch")
    return binary


def write_entry(bundle: zipfile.ZipFile, name: str, data: bytes, mode: int) -> None:
    entry = zipfile.ZipInfo(name)
    entry.create_system = 3
    entry.external_attr = (stat.S_IFREG | mode) << 16
    bundle.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True)
    parser.add_argument("--assets-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--server-json", type=Path)
    args = parser.parse_args()

    version = args.version
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?", version):
        parser.error("--version must be a version such as 7.1.1")

    try:
        binaries = {
            platform: verified_binary(args.assets_dir / f"rhost_{version}_{platform}")
            for platform in PLATFORMS
        }
        if args.server_json is not None:
            server = json.loads(args.server_json.read_text(encoding="utf-8"))
            package = server["packages"][0]
            if package["registryType"] != "mcpb":
                raise ValueError(f"{args.server_json}: expected an MCPB package first")

        with zipfile.ZipFile(args.out, "w") as bundle:
            write_entry(bundle, "manifest.json", json_text(manifest(version)).encode(), 0o644)
            write_entry(bundle, "server/rhost-mcp.sh", LAUNCHER.encode(), 0o755)
            for platform, binary in binaries.items():
                write_entry(bundle, f"bin/rhost_{platform}", binary, 0o755)

        with args.out.open("rb") as bundle:
            digest = hashlib.file_digest(bundle, "sha256").hexdigest()
        sidecar = args.out.with_name(args.out.name + ".sha256")
        sidecar.write_text(f"{digest}  {args.out.name}\n", encoding="utf-8")

        if args.server_json is not None:
            server["version"] = version
            package["identifier"] = f"{REPOSITORY}/releases/download/v{version}/rhost_{version}.mcpb"
            package["fileSha256"] = digest
            args.server_json.write_text(json_text(server), encoding="utf-8")
    except (OSError, ValueError, KeyError, IndexError, TypeError) as error:
        parser.exit(1, f"build-mcpb: {error}\n")


if __name__ == "__main__":
    main()
