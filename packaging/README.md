# Build Relay packages locally

Install the [build tools](../README.md#build-from-source), then follow the
instructions for your platform:

- [Linux x64 archive and installer](linux/README.md#build)
- [Windows x64 Setup](windows/README.md)
- [Mac disk image for local testing](macos/README.md#build-a-local-test-image)

Packages use the Cargo version. Keep `workspace.package.version` in the root
`Cargo.toml` and `package.version` in `crates/desktop/Cargo.toml` identical.
Use three decimal numbers from 0 to 65535 without leading zeros. Keep both
lockfiles in sync. Local builds use manual updates.

## Linux ARM64

To build the headless program on ARM64 Linux, run these commands from the
repository root:

```sh
cargo build --release --locked -p relay-headless
target/release/relay-headless --version
```

The second command prints the build identity as JSON without starting Relay.
Check for `relay-headless`, `aarch64-unknown-linux-gnu` and the Cargo version.
