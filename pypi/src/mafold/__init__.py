"""`uvx mafold`: runs ~/.mafold/mafold, and puts it there first when it is missing.

The same file, in the same place, as install.sh and install.ps1, so it keeps
itself up to date from then on and this package needs no release of its own when
the cli gets one. The npm package `mafold` does the same.
"""

import hashlib
import json
import os
import platform
import subprocess
import sys
import urllib.request
from pathlib import Path

RELEASES = "https://github.com/mafold-lab/mafold-cli/releases"
TARGETS = {
    ("darwin", "arm64"): "aarch64-apple-darwin",
    ("darwin", "x86_64"): "x86_64-apple-darwin",
    ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("win32", "amd64"): "x86_64-pc-windows-msvc",
    # No arm64 build for Windows yet: it runs the x64 one emulated.
    ("win32", "arm64"): "x86_64-pc-windows-msvc",
}

NO_RUN = "the build does not run here (Linux needs glibc 2.34 or newer)"

WIN = sys.platform == "win32"
DIR = Path.home() / ".mafold"
BIN = DIR / ("mafold.exe" if WIN else "mafold")


def _get(url, body=None, timeout=60):
    headers = {"user-agent": "mafold-pypi", "content-type": "application/json"}
    with urllib.request.urlopen(urllib.request.Request(url, body, headers), timeout=timeout) as res:
        return res.read()


def _stable(target):
    """The stable release is the one Mafold's server names. GitHub's own "latest"
    can be one behind it, and is what we take when the server can't be reached."""
    try:
        ask = json.dumps({"target": target, "channel": "stable"}).encode()
        url = json.loads(_get("https://api.mafold.com/api/cliUpdateCheck", ask, 10))["result"]["url"]
        if url.startswith(f"{RELEASES}/download/"):
            return url
    except Exception:
        pass
    return f"{RELEASES}/latest/download/mafold-{target}"


def _install():
    target = TARGETS.get((sys.platform, platform.machine().lower()))
    if not target:
        raise RuntimeError(f"there is no build for {sys.platform} {platform.machine()} yet")
    url = _stable(target)
    print(f"Downloading mafold ({target})…", file=sys.stderr)
    data = _get(url)
    want = _get(f"{url}.sha256").decode().split()[0].lower()
    got = hashlib.sha256(data).hexdigest()
    if want != got:
        raise RuntimeError(f"checksum mismatch (expected {want}, got {got})")

    DIR.mkdir(parents=True, exist_ok=True)
    tmp = DIR / f"mafold.pypi-{os.getpid()}{'.exe' if WIN else ''}"
    try:
        tmp.write_bytes(data)
        tmp.chmod(0o755)
        try:
            says = subprocess.run([str(tmp), "--version"], capture_output=True, text=True)
            broken = says.returncode != 0 and (says.stderr.strip() or says.returncode)
        except OSError as e:  # musl: no loader for a glibc build
            broken = e.strerror
        if broken:
            raise RuntimeError(f"{NO_RUN}: {broken}")
        os.replace(tmp, BIN)
        print(f"{says.stdout.strip()} is in {BIN}", file=sys.stderr)
    finally:
        tmp.unlink(missing_ok=True)


def main():
    try:
        if not BIN.exists():
            _install()
        if not WIN:
            os.execv(BIN, [str(BIN), *sys.argv[1:]])
        sys.exit(subprocess.call([str(BIN), *sys.argv[1:]]))
    except KeyboardInterrupt:
        sys.exit(130)
    except Exception as e:
        sys.exit(f"mafold: {e}\nOther ways to install: https://mafold.com/docs/cli")
