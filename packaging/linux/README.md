# Linux x86-64 installer

Download `Install-VideoFrameVR-Relay-<version>-x86_64.desktop` and open it.
Your file manager may ask you to allow launching or mark it as executable.
Choose **Install**, then **Open Relay**.

If the file opens as text or nothing happens, open a terminal in the download
folder and run this command with the name of your download:

```sh
gio launch ./Install-VideoFrameVR-Relay-0.1.0-x86_64.desktop
```

You can also mark the file executable and run it directly with `./` before
the filename. The dialogs use Zenity or KDialog. If neither is available,
use the [Linux archive](../../README.md#linux-x64-archive).

To update, quit Relay (including **Quit** in the tray), open the new installer
and choose **Update**. To remove Relay, open the installer again and choose
**Uninstall**, or use **Uninstall VideoFrameVR Relay** in the app's menu of
shortcuts if your desktop shows it. Both operations keep your settings, paired
headsets, sign-ins and video tools. To remove a saved sign-in, sign out in
**Sources** first.

## Build

For Linux x64 distribution, use the [Rust build prerequisites](../../README.md#build-from-source),
Zig 0.15.2, cargo-zigbuild 0.22.1, GNU binutils (`readelf`) and Python 3.11 or newer
on the build machine. From the repository root:

```sh
./package-linux.sh
python3 packaging/linux/build.py videoframevr-relay-0.1.0-linux-x64.tar.gz --output ../dist
```

The first command builds Relay for glibc 2.31 even on newer distributions.
Both commands check the executable inside the archive and reject newer glibc
requirements. To package an existing portable build, pass its executable to
`./package-linux.sh`. A plain `cargo build --release` targets your own system.

Use your build's Cargo version in the archive name. The builder checks the
binary's build identity before embedding the archive in the launcher. The installer
uses Bash, standard GNU utilities, `flock`, tar and gzip. It checks the
archive's SHA-256 before extraction and needs no network. Relay sets up its
video tools when you first open it.

The program goes in `~/.local/bin`. The menu entry, icon, license and
documentation go under `$XDG_DATA_HOME` (normally `~/.local/share`).
`doc/videoframevr-relay` also holds the uninstall script and file checksums.
The installer can take over a matching archive installation. If a file at
one of those paths differs, it stops and tells you which file to move aside.
