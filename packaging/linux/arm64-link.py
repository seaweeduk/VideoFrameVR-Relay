#!/usr/bin/env python3
"""Link the Frame program against glibc 2.17 with Rust's Cortex-A53 fix."""

import shlex
import subprocess
import sys

# Zig 0.15.2's cc driver rejects this rustc flag, but its own LLD accepts it.
# Let cc select the startup files and glibc stubs, then repeat its link with the fix.
zig = [sys.executable, "-m", "ziglang"]
fix = "--fix-cortex-a53-843419"
args = [arg for arg in sys.argv[1:] if arg != "-Wl," + fix]
result = subprocess.run(
    [*zig, "cc", "-target", "aarch64-linux-gnu.2.17", "-fno-sanitize=all", "-v", *args],
    stderr=subprocess.PIPE, text=True,
)
if result.returncode:
    sys.exit(result.stderr)
for line in reversed(result.stderr.splitlines()):
    if line.startswith("ld.lld "):
        sys.exit(subprocess.call([*zig, *shlex.split(line), fix]))
sys.exit("Zig did not print the ARM64 linker command.")
