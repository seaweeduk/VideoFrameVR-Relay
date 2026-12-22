"""Assemble and sign an offline release in a new directory."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib

sys.dont_write_bytecode = True
from linux.build import DESKTOP, VERSION, check_archive, identity, installer

ROOT = DESKTOP.parents[1]
LIMIT = 256 * 1024 * 1024


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--key", required=True, type=Path, help="External Ed25519 private key file")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--linux", type=Path, metavar="ARCHIVE")
    parser.add_argument("--headless", type=Path, metavar="ARM64_ELF")
    parser.add_argument("--windows", nargs=2, type=Path, metavar=("SETUP", "EXE"))
    for arch in ("arm64", "x86_64"):
        parser.add_argument(f"--mac-{arch}", nargs=2, type=Path, metavar=("DMG", "BINARY"))
    args = parser.parse_args()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    if (not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version)
            or any(int(n) > 65535 or str(int(n)) != n for n in version.split("."))
            or version != VERSION or args.tag != "v" + version):
        parser.error("Match the numeric vMAJOR.MINOR.PATCH tag and both Cargo versions.")
    if args.output.exists() or args.key.resolve().is_relative_to(ROOT):
        parser.error("Use a new output folder and keep the signing key outside this repository.")
    return args


def signing_key(key):
    pin = os.getenv("RELAY_UPDATE_KEY", "")
    if not re.fullmatch("[0-9a-f]{64}", pin) or int(pin, 16) == 0:
        raise SystemExit("Set RELAY_UPDATE_KEY to the build's raw Ed25519 public key in lowercase hex.")
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    # RFC 8410 SubjectPublicKeyInfo for Ed25519, followed by exactly 32 bytes.
    if public.hex() != "302a300506032b6570032100" + pin:
        raise SystemExit("The signing key doesn't match RELAY_UPDATE_KEY.")
    return pin


def assemble(args, out, pin):
    assets = []
    source = (ROOT / "crates/core/src/protocol.rs").read_text()
    wire, child = (int(re.search(rf"const {name}: u32 = (\d+);", source)[1])
                   for name in ("PROTOCOL", "CHILD_PROTOCOL"))

    def add(path, kind, build):
        if (build["protocol"], build["child_protocol"]) != (wire, child):
            raise SystemExit("Rebuild Relay with the current protocols.")
        size = path.stat().st_size
        if not 0 < size <= LIMIT:
            raise SystemExit(f"Unexpected size for {path.name}.")
        with path.open("rb") as f:
            digest = hashlib.file_digest(f, "sha256").hexdigest()
        assets.append(dict(name=path.name, kind=kind, version=VERSION, target=build["target"],
                           protocol=wire, child_protocol=child, size=size, sha256=digest))

    if args.linux:
        archive = out / f"videoframevr-relay-{VERSION}-linux-x64.tar.gz"
        shutil.copyfile(args.linux, archive)
        payload = archive.read_bytes()
        entry, = (DESKTOP / "assets").glob("*.desktop")
        build = check_archive(payload, entry)
        add(archive, "archive", build)
        add(installer(payload, entry, out), "installer", build)
    if args.headless:
        raw = out / f"relay-headless-{VERSION}-aarch64-unknown-linux-gnu"
        shutil.copyfile(args.headless, raw)
        raw.chmod(0o755)
        binary = raw.read_bytes()
        if binary[:6] != b"\x7fELF\x02\x01" or binary[18:20] != b"\xb7\0":
            raise SystemExit("Expected an ARM64 Linux executable.")
        add(raw, "headless", identity(binary, "relay-headless", ("aarch64-unknown-linux-gnu",), ""))
    for pair, targets, suffix in (
        (args.windows, ("x86_64-pc-windows-msvc", "x86_64-pc-windows-gnullvm"), "x64-Setup.exe"),
        (args.mac_arm64, ("aarch64-apple-darwin",), "arm64.dmg"),
        (args.mac_x86_64, ("x86_64-apple-darwin",), "x86_64.dmg"),
    ):
        if pair:
            package, binary = pair
            if package.name != f"VideoFrameVR-Relay-{VERSION}-{suffix}":
                raise SystemExit(f"Expected VideoFrameVR-Relay-{VERSION}-{suffix}.")
            build = identity(binary.read_bytes(), "relay-desktop", targets, pin)
            shutil.copyfile(package, out / package.name)
            add(out / package.name, "installer", build)
    if not assets:
        raise SystemExit("Supply at least one platform.")
    return dict(schema=1, repository="seaweeduk/VideoFrameVR-Relay", version=VERSION, assets=assets)


def main():
    args = arguments()
    pin = signing_key(args.key)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as work:
        out = Path(work) / "release"
        out.mkdir()
        manifest = out / "relay.json"
        manifest.write_bytes((json.dumps(assemble(args, out, pin), indent=2) + "\n").encode())
        signature = out / "relay.json.sig"
        subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", args.key,
                        "-in", manifest, "-out", signature], check=True)
        subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-inkey", args.key,
                        "-in", manifest, "-sigfile", signature], check=True)
        out.rename(args.output)


if __name__ == "__main__":
    main()
