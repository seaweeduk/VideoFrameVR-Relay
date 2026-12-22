# Contributing

VideoFrameVR Relay brings YouTube, Twitch and videos from your PC into
VideoFrameVR. Bug reports, feature requests and pull requests are welcome.
Use the issue forms. Blank issues are off.

## AI use must be disclosed

Human-written issues and pull requests are preferred. If AI wrote or rewrote
any part of yours, code or text, say which parts and name the model and the
harness. We close submissions that hide AI use or look like unreviewed AI output.

## Pull requests

- Open an issue first for anything larger than a small fix.
- Keep each pull request to one change. Say how you tested it and on which devices.
- Keep all test code outside the repository, including scripts, fixtures and test dependencies.
- The maintainer adds the release label.

## Add a video site

You can build a site into your copy of Relay and pair it with a player that
supports [collections](docs/protocol.md#browsing-post-vfvrv1browse). The
player draws the sidebar, tabs, search box and cards. Older players keep
their original list of sources. Only build code you trust: a site runs
inside Relay with the same access to your PC.

1. Add a module in `crates/core/src/source/sites/`. Declare it in `mod.rs`
   and add its `SITE` to `SITES`. The first 14 valid, distinct sites fit
   alongside YouTube and Twitch. Give each site a permanent ID made of
   ASCII letters, digits, `_` and `-`. The IDs `youtube`, `twitch`, `file`
   and `link` are reserved.
2. Define a `Site` with a display name and one or more sections. Each
   section is `(id, name, default_search_scope)`. Supply `(id, name)` pairs
   in `scopes`, or use `&[]` and an empty default scope to hide search.
   Set `icon` to `Some(include_bytes!("icon.png"))` for a PNG up to 256×256
   and 24 KiB, or `None` for the video icon.
3. Implement `listing` with the supplied HTTP client. Return a boxed async
   block that builds a `Listing` for the requested section, search or
   collection. A collection can contain other collections. A video's
   `channel` opens a collection too. Use distinct card IDs within a list.
   Keep each page to 100 cards or fewer. Return the site's next page token
   in `next` and read it from the callback's third argument on continuation.
   Relay handles the player's cursor. Use public HTTP(S) thumbnail URLs
   that the player can fetch without signing in.
4. Implement `address` to turn a video key into a direct media or yt-dlp
   page URL. Return `Some(Address { url, live })`. Set `live` for a live
   stream so the player skips resume. Validate the key and build the URL
   on the site's own host.
   Return `None` for unknown keys. This function also runs while listing
   cards and must work immediately after a restart. Keep it free of I/O.
   Use a permanent key, never an expiring URL. The full `site.key` must fit
   in 200 bytes and can contain ASCII letters, digits, `_`, `-` and `.`.
5. Rebuild the desktop app below. Pair the PC, open the site and check
   paging, Back and playback. Restart Relay and reopen a video to check
   that its key still works.

## Build and check

Install the [build tools](README.md#build-from-source). The root workspace
contains the core and the headless program. The desktop app has its own
workspace and lockfile. Run these commands in both workspaces, first at the
repository root and then in `crates/desktop`:

```sh
cargo build --release --locked
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
```
