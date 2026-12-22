#!/bin/bash
# Build one native disk image on a Mac.
set -euo pipefail

fail() {
    echo "$*" >&2
    exit 1
}

usage="Usage: $0 local|release OUTPUT_DIRECTORY"
[[ $# -eq 2 ]] || fail "$usage"
mode=$1
out=$2
[[ -n $out ]] || fail "$usage"
case "$mode" in
    local) out=$out/test-artifacts ;;
    release)
        [[ -n ${RELAY_UPDATE_KEY:-} ]] || fail "Set RELAY_UPDATE_KEY before building a release."
        [[ ${DEVELOPER_ID_APPLICATION:-} == "Developer ID Application: "?* ]] ||
            fail "Set DEVELOPER_ID_APPLICATION to the full Developer ID Application identity."
        [[ -n ${NOTARY_PROFILE:-} ]] || fail "Set NOTARY_PROFILE to a notarytool keychain profile."
        ;;
    *) fail "$usage" ;;
esac

[[ $(uname -s) == Darwin ]] || fail "Build on a Mac with the macOS SDK."
arch=$(uname -m)
case "$arch" in
    arm64) target=aarch64-apple-darwin ;;
    x86_64) target=x86_64-apple-darwin ;;
    *) fail "Unsupported Mac architecture: $arch" ;;
esac

root=$(cd "$(dirname "$0")/../.." && pwd)
manifest=$root/crates/desktop/Cargo.toml
version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' "$manifest")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Use a version like 0.1.0."
name="VideoFrameVR Relay"
id=io.github.seaweeduk.VideoFrameVRRelay
exe=videoframevr-relay
image=${name// /-}-$version-$arch.dmg
mkdir -p "$out"
out=$(cd "$out" && pwd)
[[ ! -e $out/$image && ! -e $out/$image.sha256 ]] || fail "Choose a new output directory or version."

cd "$root"
SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
export SDKROOT MACOSX_DEPLOYMENT_TARGET=13.0
build=${CARGO_TARGET_DIR:-crates/desktop/target}
cargo build --release --locked --manifest-path "$manifest" --bin "$exe" \
    --target "$target" --target-dir "$build"
binary=$build/$target/release/$exe
[[ $(lipo -archs "$binary" | xargs) == "$arch" ]] || fail "Expected a single $arch executable."

stage=$(mktemp -d "$out/.relay.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app=$stage/volume/$name.app
resources=$app/Contents/Resources
mkdir -p "$app/Contents/MacOS" "$resources"
install -m 755 "$binary" "$app/Contents/MacOS/$exe"
install -m 644 LICENSE "$resources/LICENSE"
cat packaging/openssl-notices.txt packaging/pairing-notices.txt packaging/dependency-notices.txt \
    packaging/rune-notices.txt packaging/sponsorblock-notice.txt >> "$resources/LICENSE"
ln -s /Applications "$stage/volume/Applications"

icons=$stage/Relay.iconset
mkdir "$icons"
for points in 16 32 128 256 512; do
    for scale in 1 2; do
        px=$((points * scale))
        suffix=
        if [[ $scale == 2 ]]; then suffix=@2x; fi
        png=$icons/icon_${points}x$points$suffix.png
        if [[ -f crates/desktop/assets/icon-$px.png ]]; then
            cp "crates/desktop/assets/icon-$px.png" "$png"
        else
            sips -z "$px" "$px" crates/desktop/assets/icon-512.png --out "$png" >/dev/null
        fi
    done
done
iconutil -c icns "$icons" -o "$resources/Relay.icns"

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleName</key><string>Relay</string>
    <key>CFBundleDisplayName</key><string>$name</string>
    <key>CFBundleIdentifier</key><string>$id</string>
    <key>CFBundleExecutable</key><string>$exe</string>
    <key>CFBundleIconFile</key><string>Relay.icns</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>Your headset uses the local network to find this Mac, pair with Relay and stream videos.</string>
    <key>NSBonjourServices</key><array><string>_videoframevr._tcp</string></array>
</dict>
</plist>
EOF
plutil -lint "$app/Contents/Info.plist"

cd "$stage"
if [[ $mode == release ]]; then
    codesign --force --sign "$DEVELOPER_ID_APPLICATION" --options runtime --timestamp "$app"
else
    codesign --force --sign - "$app"
fi
codesign --verify --strict --verbose=2 "$app"
hdiutil create -srcfolder volume -volname "$name" -format UDZO -fs HFS+ "$image"
if [[ $mode == release ]]; then
    codesign --sign "$DEVELOPER_ID_APPLICATION" --identifier "$id.dmg" --timestamp "$image"
    if ! xcrun notarytool submit "$image" --keychain-profile "$NOTARY_PROFILE" --wait \
        --output-format plist > submission.plist; then
        cat submission.plist >&2
        fail "Notarization failed."
    fi
    plutil -p submission.plist
    [[ $(plutil -extract status raw -o - submission.plist) == Accepted ]] ||
        fail "Apple did not accept this image. Check the submission log with notarytool."
    xcrun stapler staple "$image"
    xcrun stapler validate "$image"
    codesign --verify --strict --verbose=2 "$image"
    spctl --assess --type open --context context:primary-signature --verbose=2 "$image"
else
    echo "Local test only. This disk image is not for distribution."
fi
hdiutil verify "$image"
shasum -a 256 "$image" > "$image.sha256"
shasum -a 256 -c "$image.sha256"
mv "$image" "$image.sha256" "$out/"
echo "$out/$image"
