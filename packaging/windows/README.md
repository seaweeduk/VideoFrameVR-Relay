# Windows x64 installer

Use the x64 developer shell and Windows build tools from the [build notes](../../README.md#build-from-source), including `rc.exe` from the Windows SDK. Put Inno Setup 7.1.1's `ISCC.exe` on the build shell's `PATH`. From the repository root in PowerShell:

```powershell
cargo build --release --locked --manifest-path crates/desktop/Cargo.toml
ISCC.exe packaging\windows\relay.iss
```

The installer goes in `crates\desktop\target\installer`. Its name and version come from the desktop executable. With a separate build folder, pass `"/DRelayExe=C:\path to\videoframevr-relay.exe"` and `"/OC:\output"` before the script name.

These commands use `x86_64-pc-windows-msvc`. Setup can also package an
`x86_64-pc-windows-gnullvm` executable with the same version resources.
Both targets produce the same Setup filename.

## Check on Windows

After an upgrade, quit Relay and run the saved older Setup. Setup asks once
before changing the installation. Choose **Keep the newer version** and check
that the executable and the version in Installed apps are unchanged. Run Setup
again and choose **Restore** for the older version. Check that
the executable's ProductVersion and Installed apps both show that version.
Reopen Relay and check your settings and paired headsets.

Use a disposable standard user account. Install without elevation. Check that
**Finish** closes Setup and leaves Relay closed. Open **VideoFrameVR Relay**
from **Start**. Check for one window, the VideoFrameVR icon and no console.
Verify that yt-dlp and Streamlink both install and can check for updates.

Try `videoframevr-relay.exe send URL` from the install folder with Relay already open. Close to the tray and run a newer installer. Choose Quit from the tray icon, then Retry. Check the new version under Installed apps, the single Start entry and the saved pairings. Uninstall from Installed apps. The shortcut and program should disappear. Reinstall to confirm the settings, pairings and video tools remain.

Before restoring launch from **Finish**, verify both fresh setup and existing
tools on Windows. [Inno Setup 7.1.1](https://jrsoftware.org/files/is7-whatsnew.htm#7.1.1)
still passes RedirectionGuard to apps started by a per-user installer. Windows
can then block uv's Python junction with error 448.
