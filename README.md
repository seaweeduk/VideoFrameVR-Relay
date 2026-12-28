<h1 align="center">
  <img src=".github/readme/hero.png" alt="VideoFrameVR Relay. Blue and green light trails connect the play symbol to a VR headset.">
</h1>

<p align="center">
  <a href="https://github.com/seaweeduk/VideoFrameVR-Relay/releases/latest"><b>Download for PC</b></a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#get-help">Get help</a>
</p>

<p align="center">
  <a href="https://seaweeduk.github.io/VideoFrameVR/discord/">
    <img src="https://img.shields.io/badge/Join%20the%20Discord-5865F2?style=for-the-badge&amp;logo=discord&amp;logoColor=white" alt="Join the Discord">
  </a>
</p>

Watch **YouTube and Twitch** in [VideoFrameVR](https://github.com/seaweeduk/VideoFrameVR).
Search in your headset, catch up on subscriptions or see who's live.
Read a live Twitch stream's chat, emotes included.
Steam Frame can run Relay on its own. For PC VR, use the Windows or Linux
app below.

<p align="center">
  <img src=".github/readme/connected.webp" width="640" alt="Relay Home with a Steam Frame connected, ready to send a video link or drop a file.">
</p>

Relay searches YouTube, checks public channel feeds and plays videos without
signing in to your Google account or using your browser's cookies.

## Why a separate app?

Relay keeps online video support optional for those who don't want it and
allows yt-dlp and Streamlink to update independently of VideoFrameVR.

Next up is plugin support, so anyone can build and share new video sources
without needing changes to VideoFrameVR itself.

## Get started

Relay needs [VideoFrameVR 1.0 or later](https://github.com/seaweeduk/VideoFrameVR/releases/latest).
For live Twitch chat, **No Shorts** on YouTube and a saved Twitch language
filter, use VideoFrameVR 1.1.0 or later with Relay 0.2.0 or later.

In VideoFrameVR, open **Settings → Relay** and turn on **Use Relay**.
Relay downloads both tools on first use and keeps them up to date.

## Steam Frame

**Set up Relay entirely inside VideoFrameVR.** You don't need to use a PC,
visit GitHub or download any files yourself.

1. In **Settings → Relay**, choose **Set up** beside **This Frame**.
2. Choose **Install**. VideoFrameVR downloads and installs Relay for you.
3. Choose **Use this Frame** to start Relay. Allow about 350 MiB for the video tools.

Open **Relay** in the sidebar to search YouTube.
In **Sources**, add channels or sign in to Twitch.

## Windows or Linux PC

Use a PC you trust on the same home network. The connection is encrypted.
The PC can see what's playing, including local file paths, and control playback.
Each paired headset can browse the PC's Relay lists.

1. [Download Relay](https://github.com/seaweeduk/VideoFrameVR-Relay/releases/latest)
   for your PC.
   - **Windows x64:** Run the installer ending in `x64-Setup.exe`. Choose
     **Install**, then **Finish**. Open **VideoFrameVR Relay** from **Start**.
   - **Linux x64:** Open the `.desktop` installer. Allow launching if asked.
     Choose **Install**, then **Open Relay**.
2. In the headset, choose **Settings → Relay → Add PC**, then **Pair** beside
   your computer.
3. Enter the PC's six-digit code in the headset. Choose **Pair** in the
   headset, then **Pair** on the PC. Keep the code private.

Leave Relay running. Drop a link or video file onto its window, or browse
**Relay** in the headset. Add channels and sign in to Twitch in **Sources**
on the PC. VideoFrameVR reconnects next time.

## Chat and filters

During a live Twitch stream, choose **Show chat** on the playback bar and look
down to your right. Point at the panel, hold grip and move your hand until
the panel follows. Keep holding grip and push the stick sideways to resize
the panel or up and down to change its distance. With the menu open, you
can also use the trigger to drag the panel or resize it by a corner.
Choose **Chat text size** beside the chat button to change the lettering.

To find 360° and VR180 videos, search YouTube, open **Any format** and choose
**All VR**, **VR180** or **360°**. This works on Steam Frame without a PC.

Choose **No Shorts** in your YouTube subscriptions or on a channel's page. You can
search YouTube by length, and filter Twitch's **Top streams** by language.

## Get help

[Join the Discord](https://seaweeduk.github.io/VideoFrameVR/discord/) ·
[Report a problem](https://github.com/seaweeduk/VideoFrameVR-Relay/issues/new?template=bug_report.yml)

<details>
<summary>My PC is missing or videos won't play</summary>

Keep both devices on the same home network. Check that Relay is open and
your firewall allows it on private networks. Guest Wi-Fi can block discovery.

Check **Sources** on the PC and choose **Retry** if setup failed.
Some sites require a sign-in or use copy protection.

</details>

<details>
<summary>Import YouTube subscriptions, share channels or sign in to Twitch</summary>

Open **Sources** where Relay is running.

**YouTube:** Add a channel link or `@handle`, or import your subscriptions
with Google Takeout. On **This Frame**, a channel's name works too. You sign
in to Google in your browser. Relay gets a copy of the list and can't change
your subscriptions on YouTube.

1. Open [Google Takeout](https://takeout.google.com/settings/takeout/custom/youtube)
   and click your profile picture in the top right. Choose the account or
   channel you use on YouTube. One Google account can have several channels.
2. Under **YouTube and YouTube Music**, click **All YouTube data included**.
   "1 of 1 selected" still includes your videos and watch history.
3. In the dialog, click **Deselect all**, select **Subscriptions** only,
   then click **OK**.
4. Choose **Next step**, **Export once** and **.zip**, then **Create export**.
   Download the ZIP when Google emails you.
5. In **Sources → YouTube**, import the ZIP or the `subscriptions.csv` inside it.
   On your PC, choose **Import subscriptions**. On **This Frame**, choose
   **Import a file on this headset** or **Import from phone or PC**.

The phone or PC transfer to **This Frame** is **unencrypted**. Use trusted
home Wi-Fi and confirm the import in the headset.

To share YouTube subscriptions within your household, choose **Allow sharing**
beside your headset in Relay's PC settings. Connect to that PC in VideoFrameVR.
In **Settings → Relay**, choose **Manage** beside the PC, then **Share subscriptions**.
This combines the lists and syncs future additions and removals when you connect.
**Stop sharing** keeps both copies.

**Twitch:** Sign in separately on each Relay to search Twitch and see who
you follow. You can send public Twitch links from a PC and read live chat
without signing in. For chat's emotes, Relay sends [7TV](https://7tv.app) and
[BetterTTV](https://betterttv.com) the channel's Twitch ID and downloads the
pictures from them.

</details>

<details>
<summary>Tray, startup, multiple PCs and playback controls</summary>

In **Settings** on the PC, choose what happens when you close the window.
If there's no tray icon, closing it quits Relay. **Start Relay in the tray
when I sign in** is off by default.

Pair another PC the same way. In **Settings → Relay**, choose **Connect**
to switch, or **Manage → Try this PC first** to set your preference.

Use **Now playing** on the PC to pause, seek, stop or **Go to live**.
`videoframevr-relay send URL` sends a link through the running app.

</details>

<details>
<summary>Update, restore or remove Relay</summary>

**Steam Frame:** VideoFrameVR shows **Update available**. Choose it, then
**Update now**. The new version starts next time. To update without being asked,
turn on **Update Relay automatically** in **Settings → Relay**.
With VideoFrameVR 1.0.1 or older, open **Settings → Relay**, choose **Manage**
beside **This Frame**, then **Check for updates → Update**.
**Remove from this Frame** removes Relay, its tools and local sign-ins.
You keep your subscriptions and paired PCs.

**PC:** Relay checks for updates when it starts. Choose **Update** and Relay
installs it when you quit, including from the tray. To install straight away,
stop playback and choose **Install now** in **Settings**. To go back, run the
previous installer from the `updates` folder:
`%LOCALAPPDATA%\io.github.seaweeduk.VideoFrameVRRelay\updates` on Windows or
`~/.local/share/videoframevrrelay/updates` on Linux.

Uninstall through **Installed apps** on Windows or reopen the installer on
Linux. Both keep your settings, pairings and tools. To remove your Twitch
sign-in, sign out in **Sources** first.

</details>

<details>
<summary>Send a private support report</summary>

Share only the report code in your issue. Keep logs, private links, pairing
codes and sign-in codes out of public posts.

- **PC:** In Relay, open **Settings → Share logs → Send to developer**,
  then choose **Copy code**.
- **Steam Frame:** In VideoFrameVR, open **Settings → General → Help →
  Share logs → Send to developer**.

Logs can include titles, video IDs and channels, even if playback failed.
On Steam Frame, **Share logs** includes available Relay logs unless you've
hidden Relay with **App lock** or the report would be too large.
Send PC logs from the PC. Only the developer can read the encrypted report.
It expires in 7 days. **Save locally** on the PC saves plain text.

</details>

<details>
<summary>Linux requirements and manual installation</summary>

Use a Wayland or X11 desktop with glibc 2.31 or newer, xkbcommon, fontconfig,
a Vulkan loader and a graphics driver. Browser links use `xdg-open` and the
file picker uses the desktop portal. Tray mode needs a StatusNotifierItem host.
Saving a Twitch sign-in needs a Secret Service keyring.

If your file manager opens the installer as text, open a terminal in the
download folder and run `gio launch` followed by the file's name.
The installer needs Zenity or KDialog. If neither is available, use the archive.

### Linux x64 archive

Quit Relay, including the tray icon. Download
`videoframevr-relay-<version>-linux-x64.tar.gz` into an empty folder.
Run these commands there to install or update:

```sh
mkdir -p "$HOME/.local"
tar -xzf videoframevr-relay-*-linux-x64.tar.gz -C "$HOME/.local"
touch "$HOME/.local/share/icons/hicolor"
"$HOME/.local/bin/videoframevr-relay"
```

For the menu entry, include `$HOME/.local/bin` in your desktop session's
`PATH`. Archive installs use manual updates. To remove an archive install:

```sh
cd "$HOME/.local" || exit 1
id=io.github.seaweeduk.VideoFrameVRRelay
rm -f bin/videoframevr-relay "share/applications/$id.desktop" \
  "share/icons/hicolor/scalable/apps/$id.svg" \
  share/licenses/videoframevr-relay/LICENSE share/doc/videoframevr-relay/README.md
touch share/icons/hicolor
```

</details>

## Build from source

<details>
<summary>Desktop and Steam Frame build instructions</summary>

Use Rust 1.100.0 with Cargo and CMake.

- **Linux:** Install a C/C++ toolchain, pkg-config, Make and Perl.
- **Windows:** Use an x64 developer shell with the MSVC Rust toolchain,
  Visual Studio Build Tools with Desktop development with C++, the Windows
  SDK, NASM and Strawberry Perl.

Build the desktop app from the repository root:

```sh
cargo build --release --locked --manifest-path crates/desktop/Cargo.toml
```

Run `videoframevr-relay` from `crates/desktop/target/release`.
To cross-compile `relay-headless` for Steam Frame, use the
`aarch64-unknown-linux-gnu` Rust target, Zig 0.15.2 and cargo-zigbuild 0.22.1.
See the [release workflow](.github/workflows/release.yml) for the linker and commands.

[Linux packaging](packaging/linux/README.md#build) ·
[Windows Setup](packaging/windows/README.md) ·
[Linux ARM64](packaging/README.md#linux-arm64) ·
[Player protocol](docs/protocol.md)

</details>

## License

VideoFrameVR Relay is free software under the [MIT license](LICENSE).

If you turn on [SponsorBlock](https://sponsor.ajay.app/), Relay sends it the
first five hex digits of a hash of the YouTube video ID to look up skip times.
Relay and VideoFrameVR filter the data and convert the times for playback.
The data and these adaptations are licensed under
[CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/).
