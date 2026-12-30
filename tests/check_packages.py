"""Check the files users receive, including tar ownership and ZIP entries."""

import os
import platform
import subprocess
import tarfile
import zipfile
from pathlib import Path


def check_paths(name, data):
    for root in (Path.home(), Path.cwd(), "/Users", "/home"):
        if os.fsencode(root) + b"/" in data:
            raise SystemExit(f"Local build path in {name}")


def check_cli():
    version = subprocess.check_output(["rustc", "-vV"], text=True)
    target = next(line.split()[1] for line in version.splitlines() if line.startswith("host:"))
    with tarfile.open(f"dist/hf-torrent-{target}.tar.gz") as archive:
        archive.getmember("hf-torrent")
        for entry in archive:
            if entry.uid or entry.gid or entry.uname or entry.gname:
                raise SystemExit(f"Non-anonymous tar ownership for {entry.name}")
            if entry.isfile():
                check_paths(entry.name, archive.extractfile(entry).read())


def check_app():
    with zipfile.ZipFile(f"dist/HF-Torrent-{platform.machine()}.zip") as archive:
        archive.getinfo("HF Torrent.app/Contents/MacOS/HF Torrent")
        for name in archive.namelist():
            check_paths(name, archive.read(name))


if __name__ == "__main__":
    check_cli()
    if platform.system() == "Darwin":
        check_app()
