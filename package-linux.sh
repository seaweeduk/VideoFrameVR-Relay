#!/bin/sh
# Build a portable Linux x86-64 archive, or check and pack a supplied binary.
set -eu
if [ "$#" -gt 1 ]; then
    echo "Usage: $0 [EXECUTABLE]" >&2
    exit 1
fi
if [ "$#" -eq 0 ]; then
    target=x86_64-unknown-linux-gnu
    build=${CARGO_TARGET_DIR:-crates/desktop/target}
    cargo zigbuild --release --locked --manifest-path crates/desktop/Cargo.toml \
        --target "$target.2.31" --target-dir "$build"
    binary=$build/$target/release/videoframevr-relay
else
    binary=$1
fi
if ! test -x "$binary"; then
    echo "Expected an executable at $binary." >&2
    exit 1
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
assets=crates/desktop/assets
id=io.github.seaweeduk.VideoFrameVRRelay
install -Dm755 "$binary" "$stage/bin/videoframevr-relay"
install -Dm644 "$assets/$id.desktop" "$stage/share/applications/$id.desktop"
install -Dm644 "$assets/$id.svg" "$stage/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 LICENSE "$stage/share/licenses/videoframevr-relay/LICENSE"
cat packaging/openssl-notices.txt packaging/pairing-notices.txt packaging/dependency-notices.txt \
    packaging/rune-notices.txt packaging/sponsorblock-notice.txt \
    >> "$stage/share/licenses/videoframevr-relay/LICENSE"
install -Dm644 README.md "$stage/share/doc/videoframevr-relay/README.md"
version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' crates/desktop/Cargo.toml)
archive=videoframevr-relay-$version-linux-x64.tar.gz
tar -C "$stage" --owner=0 --group=0 --numeric-owner -czf "$stage/$archive" bin share
python3 packaging/linux/build.py "$stage/$archive" --check-only
mv "$stage/$archive" "$archive"
