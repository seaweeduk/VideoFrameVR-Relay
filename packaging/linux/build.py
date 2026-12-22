"""Wrap the archive from package-linux.sh in a local desktop entry."""

import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import tomllib


HERE = Path(__file__).resolve().parent
DESKTOP = HERE.parents[1] / "crates/desktop"
VERSION = tomllib.loads((DESKTOP / "Cargo.toml").read_text())["package"]["version"]
GLIBC = (2, 31)


def identity(binary, package, targets, pin):
    record = re.search(rb'\{"package":"relay-[^{}]{1,512}\}', binary)
    if record is None:
        raise SystemExit("Missing Relay build identity.")
    build = json.loads(record.group())
    if (build["target"] not in targets
            or (build["package"], build["version"], build["update_key"]) != (package, VERSION, pin)):
        expected = " or ".join(targets)
        raise SystemExit(f"Expected {package} {VERSION} for {expected} with the selected update key.")
    return build


def check_executable(source):
    # Check the actual imports, including libm. A native release build can
    # link newer symbols even when its architecture and Rust target match.
    with tempfile.NamedTemporaryFile() as binary:
        header = source.read(20)
        if header[:6] != b"\x7fELF\x02\x01" or header[18:] != b">\0":
            raise SystemExit("Expected an executable for Linux x86-64.")
        contents = header + source.read()
        build = identity(contents, "relay-desktop", ("x86_64-unknown-linux-gnu",),
                         os.getenv("RELAY_UPDATE_KEY", ""))
        binary.write(contents)
        binary.flush()
        try:
            info = subprocess.check_output(
                ["readelf", "--wide", "--version-info", binary.name],
                env={**os.environ, "LC_ALL": "C"}, text=True,
            )
        except (OSError, subprocess.CalledProcessError) as error:
            raise SystemExit(f"Cannot check the Linux executable with readelf: {error}")
    versions = re.findall(r"Name: GLIBC_(\S+)", info)
    if not versions or any(not re.fullmatch(r"\d+(?:\.\d+)+", v) for v in versions):
        raise SystemExit("Cannot verify the executable's glibc requirements.")
    newest = max(tuple(map(int, v.split("."))) for v in versions)
    if newest > GLIBC:
        required = ".".join(map(str, newest))
        baseline = ".".join(map(str, GLIBC))
        raise SystemExit(f"Relay requires glibc {required}, above the Linux baseline of {baseline}. "
                         "Run ./package-linux.sh without a binary to build a portable release.")
    return build


def check_archive(payload, entry):
    files = {
        "bin/videoframevr-relay",
        f"share/applications/{entry.name}",
        f"share/icons/hicolor/scalable/apps/{entry.stem}.svg",
        "share/doc/videoframevr-relay/README.md",
        "share/licenses/videoframevr-relay/LICENSE",
    }
    expected = files.copy()
    with tarfile.open(fileobj=io.BytesIO(payload), mode="r:gz") as archive:
        for item in archive:
            if item.isdir() and any(path.startswith(item.name + "/") for path in files):
                continue
            if not item.isfile() or item.name not in expected:
                raise SystemExit(f"Unexpected archive member: {item.name}")
            expected.remove(item.name)
            if item.name.startswith("bin/"):
                if not item.mode & 0o111:
                    raise SystemExit("Relay is missing its executable permission.")
                build = check_executable(archive.extractfile(item))
            if item.name.endswith(".desktop"):
                if archive.extractfile(item).read() != entry.read_bytes():
                    raise SystemExit("The archive and desktop entry must come from the same build.")
        if expected:
            raise SystemExit(f"Missing archive members: {sorted(expected)}")
    return build


def quote_exec(value):
    # Exec quoting is decoded after desktop string escapes.
    quoted = re.sub(r'(["`$\\])', r"\\\1", value)
    return '"' + quoted.replace("\\", "\\\\").replace("%", "%%") + '"'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--output", type=Path)
    mode.add_argument("--check-only", action="store_true", help="Validate the archive without building an installer.")
    args = parser.parse_args()

    entry, = (DESKTOP / "assets").glob("*.desktop")
    payload = args.archive.read_bytes()
    check_archive(payload, entry)
    if args.check_only:
        return
    print(installer(payload, entry, args.output))


def installer(payload, entry, output):
    name = next(line[5:] for line in entry.read_text().splitlines() if line.startswith("Name="))
    script = (HERE / "install.sh").read_text()
    script = script.replace("@NAME@", name).replace("@ID@", entry.stem)
    script = script.replace("@VERSION@", VERSION).replace("@SHA256@", hashlib.sha256(payload).hexdigest())

    # %k is a separate argument. Some launchers supply a local file URI.
    run = r'''exec bash -c "$(sed -n "s/^#|//p; /^#:/q" -- "$0")" "$0" install'''
    launch = r'''f=$0; if [[ $f == file:///* ]]; then f=${f:7}; printf -v f %b "${f//%/\\x}"; fi; '''
    launch += run.replace("$0", "$f")
    header = f"""#!/usr/bin/env -S bash -c '{run}'
[Desktop Entry]
Type=Application
Name=Install {name} {VERSION}
Comment=Install, update or uninstall {name} for your account
Icon={entry.stem}
Exec=bash -c {quote_exec(launch)} %k
Terminal=false
"""
    output.mkdir(parents=True, exist_ok=True)
    path = output / f"Install-{name.replace(' ', '-')}-{VERSION}-x86_64.desktop"
    with path.open("wb") as out:
        out.write(header.encode())
        for line in script.splitlines():
            out.write(f"#|{line}\n".encode())
        for start in range(0, len(payload), 3072):
            out.write(b"#:" + base64.b64encode(payload[start:start + 3072]) + b"\n")
    path.chmod(0o755)
    return path


if __name__ == "__main__":
    main()
