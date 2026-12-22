# VideoFrameVR Relay for Mac

## Install, update or remove

Open the disk image for your Mac (`arm64` for Apple silicon, `x86_64` for Intel).
Drag **VideoFrameVR Relay** onto **Applications**, eject the disk image and open
Relay from Applications. Allow local network access so your headset can find
this Mac. Relay sets up its video tools when you first open it.

To update, quit Relay first. If it stays in the menu bar, choose **Quit** there.
Drag the newer copy into Applications, choose **Replace** and reopen Relay.
To remove it, quit and move the app to the Trash. Both steps keep your settings,
pairings, subscriptions, history and video tools in your user account. Sign out
in Sources before removal if you want to remove your saved sign-in.

## Build a local test image

Use a native terminal on each Mac with Xcode, Rust 1.100 and CMake. From the
repository root, run:

```sh
packaging/macos/build.sh local ../dist
```

This builds the locked desktop program for the current architecture with a
macOS 13.0 deployment target. The app has an ad hoc signature. Keep the image
in `../dist/test-artifacts/` for local checks only. The bundle and binary use
the same Cargo version.

## Check the image

Use a new version or output directory for each build. In the image folder,
run `shasum -a 256 -c FILE.dmg.sha256` with the checksum file's name, then
follow the install steps above.

Check the Finder and Dock icons, network prompt, discovery and pairing.
Quit, replace the app and confirm that the headset reconnects without a new code.
Remove and reinstall it to check that your data and tools are still there.
