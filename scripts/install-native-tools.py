#!/usr/bin/env python3
"""Install only pinned build tools into a private, caller-selected directory.

No system installation, default toolchain changes, or application updates.
Run from the repository with python3 -I; archives are never a working directory.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import stat
import sys
import tarfile
import urllib.parse
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
MAX_DOWNLOAD = 256 * 1024 * 1024
MAX_EXECUTABLE = 64 * 1024 * 1024
ALLOWED_HOSTS = {
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
}


def checked_url(url):
    parsed = urllib.parse.urlsplit(url)
    if (parsed.scheme != "https" or parsed.hostname not in ALLOWED_HOSTS
            or parsed.username or parsed.password or parsed.port not in (None, 443)):
        raise ValueError("build tools must come from an HTTPS GitHub release")
    return url


class CheckedRedirects(urllib.request.HTTPRedirectHandler):
    max_redirections = 5

    def redirect_request(self, request, response, code, message, headers, new_url):
        checked_url(new_url)
        return super().redirect_request(request, response, code, message, headers, new_url)


def download(url, destination):
    request = urllib.request.Request(checked_url(url), headers={"User-Agent": "pdf-compressor-build/1.0"})
    opener = urllib.request.build_opener(CheckedRedirects())
    with opener.open(request, timeout=30) as response:
        checked_url(response.geturl())
        declared = response.headers.get("Content-Length")
        if declared is not None and int(declared) > MAX_DOWNLOAD:
            raise ValueError("build tool download is too large")
        total = 0
        with destination.open("xb") as output:
            while chunk := response.read(64 * 1024):
                total += len(chunk)
                if total > MAX_DOWNLOAD:
                    raise ValueError("build tool download is too large")
                output.write(chunk)


def safe_member(member):
    path = PurePosixPath(member.name)
    if path.is_absolute() or ".." in path.parts or "\\" in member.name:
        raise ValueError("unsafe tool archive path")
    if not (member.isfile() or member.isdir()):
        raise ValueError("tool archives must not contain links or special files")
    if member.size < 0 or member.size > MAX_EXECUTABLE:
        raise ValueError("tool archive member is too large")


def archive_executable(archive, expected):
    selected = None
    with tarfile.open(archive, "r:gz") as source:
        for index, member in enumerate(source):
            if index >= 4096:
                raise ValueError("too many tool archive members")
            safe_member(member)
            if member.name == expected:
                if selected is not None or not member.isfile():
                    raise ValueError("duplicate or invalid tool executable")
                with source.extractfile(member) as stream:
                    selected = stream.read(MAX_EXECUTABLE + 1)
                if len(selected) != member.size or len(selected) > MAX_EXECUTABLE:
                    raise ValueError("invalid tool executable size")
    if selected is None:
        raise ValueError("expected executable is missing from tool archive")
    return selected


def private_directory(path):
    for ancestor in (path, *path.parents):
        if ancestor.is_symlink():
            raise ValueError("tool destination and its ancestors must not be symlinks")
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    for ancestor in (path, *path.parents):
        if ancestor.is_symlink():
            raise ValueError("tool destination and its ancestors must not be symlinks")
    info = path.stat()
    if not stat.S_ISDIR(info.st_mode):
        raise ValueError("tool destination is not a directory")
    if os.name == "posix" and (info.st_uid != os.geteuid() or info.st_mode & 0o022):
        raise ValueError("tool destination must be owned by the current user and not writable by others")


def validate_host_platform():
    if sys.platform != "linux" or platform.machine() != "x86_64":
        raise ValueError("these pinned build tools target Linux x86_64")


def validate_elf64_x86_64(data):
    if (len(data) < 64 or len(data) > MAX_EXECUTABLE
            or not data.startswith(b"\x7fELF\x02\x01")
            or int.from_bytes(data[18:20], "little") != 62):
        raise ValueError("expected a 64-bit Linux x86_64 ELF build tool")


def install_tool(name, definition, output, fetch=download):
    if not re.fullmatch(r"[a-z][a-z0-9-]*", name):
        raise ValueError("invalid tool name")
    if not re.fullmatch(r"[0-9a-f]{64}", definition["sha256"]):
        raise ValueError("missing pinned SHA256")
    checked_url(definition["url"])
    private_directory(output)
    directory = output / name
    if directory.exists() or directory.is_symlink():
        raise FileExistsError("tool destination already exists; choose a fresh directory")
    directory.mkdir(mode=0o700)
    archive = directory / "download.bin"
    fetch(definition["url"], archive)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if digest != definition["sha256"]:
        raise ValueError("build tool SHA256 mismatch")
    if definition["format"] == "executable":
        data = archive.read_bytes()
    elif definition["format"] == "tar.gz":
        data = archive_executable(archive, definition["member"])
    else:
        raise ValueError("unsupported build tool format")
    validate_elf64_x86_64(data)
    executable = directory / name
    with executable.open("xb") as target:
        target.write(data)
    executable.chmod(0o755)
    return executable


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--group", choices=("appimage", "signing"), required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--github-path", action="store_true")
    args = parser.parse_args()
    output = args.output.absolute()
    if output.resolve() in {Path("/"), ROOT, Path.home()}:
        raise ValueError("choose an isolated build-tool directory")
    validate_host_platform()
    github_path = os.environ.get("GITHUB_PATH") if args.github_path else None
    if args.github_path and not github_path:
        raise ValueError("GITHUB_PATH is not set")
    definitions = json.loads((ROOT / "packaging/native-tools.json").read_text())
    executables = {
        name: str(install_tool(name, definition, output))
        for name, definition in definitions.items()
        if args.group in definition["groups"]
    }
    if not executables:
        raise ValueError("no tools in the requested group")
    if github_path:
        with open(github_path, "a", encoding="utf-8") as target:
            for executable in executables.values():
                target.write(str(Path(executable).parent) + "\n")
    print(json.dumps(executables, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, tarfile.TarError) as error:
        print(str(error), file=sys.stderr)
        sys.exit(1)
