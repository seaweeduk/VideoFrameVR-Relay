# How the app and Relay talk

Version 1. This is the contract between the VideoFrameVR app and Relay on the PC or on the same headset. Both sides change only with it.

## Principles

- **Relay supplies a source directory and pages on request.** A video's details use DeoVR's single-video JSON. Playback state uses the DeoVR remote's five fields with the same names and meanings.
- **The app's DeoVR remote on port 23554 is not part of this and does not change.**
- **The app connects to Relay, never the reverse.** Relay is the server. The headset sleeps, moves and changes address; the PC is the stable end. One connection carries everything that is pushed.
- **Home network only, TLS 1.3.** Relay accepts private addresses (RFC 1918, link-local, unique local IPv6, loopback). Carrier-grade NAT addresses (100.64.0.0/10) are excluded. Never expose Relay to the internet. PC connections use HTTPS and WSS even on loopback. Only the private child described below uses HTTP and WS.

## Starting Relay on the same headset

On Linux the player starts `relay-headless --root DIR child` with a dedicated, private data folder and two anonymous pipes. Only the player holds the write end of stdin and the read end of stdout. Close unused ends and mark the player's ends close-on-exec. Keep stderr separate. Each pipe carries UTF-8 JSON objects, one per line, terminated with LF.

The first stdout line announces a listening server, independently of tool setup:

```json
{"event":"ready","protocol":1,"id":"<relay id>","name":"This Frame","port":41235,"token":"<launch token>","version":"0.1.0"}
```

`version` is the headless build version. Check `protocol` and connect only to `127.0.0.1` at the given port. The child binds `127.0.0.1:0` and never advertises. Its 32-hex-digit `id` is stable in this folder. Each launch has a fresh 64-hex-digit token. Never save or log it, the ready line or URLs containing it. Discard them when the process ends.

Send the normal WebSocket `hello` with that token, the player's device ID and its decode capabilities. The first valid `hello` binds that device ID for this launch. Wait for a WebSocket `ready` with the matching Relay ID before making HTTP requests. A bad token or a different device gets `refused`, never a pairing code. Use the same token for HTTP as below. Media stays authorized across link disconnects and reconnects until the child exits. No saved PC pairing applies here. Connecting to a PC over loopback still requires the usual pairing.

The next stdout line and subsequent changes report the current tool state. `state` is `checking`, `installing`, `ready` or `failed`. Display `message` as supplied. Short-lived steps may be skipped.

```json
{"event":"tools","state":"installing","message":"Getting ready: downloading 2 of 3"}
```

Send `{"action":"retry_tools"}` on stdin to request an immediate tool check after failure. Send `{"action":"shutdown"}` or close stdin to stop. The only other command is optional setup, below. Unknown or malformed lines are ignored. Input over 4096 bytes including LF ends the session. The player must reap the child. Startup failure exits nonzero without `ready`; a tool failure leaves the link running.

### Checking a build before starting it

`relay-headless --version` prints one JSON line and exits 0. It doesn't start Relay or touch any data folder:

```json
{"package":"relay-headless","version":"0.1.0","target":"aarch64-unknown-linux-gnu","protocol":1,"child_protocol":1,"update_key":""}
```

- `package` is `relay-headless`.
- `version` is the build's version, the release tag without its `v`.
- `target` is the Rust target the build is for, such as `aarch64-unknown-linux-gnu`.
- `protocol` is this contract's network version, `v` in `hello` and the TXT record.
- `child_protocol` is the version of the pipe messages above, `protocol` in the child's `ready` line.
- `update_key` is the Ed25519 public key a build checks its own updates against, as 64 lowercase hex digits, or empty. The headless program never updates itself, so it's always empty there.

Start a build only when `package`, `target`, `protocol` and `child_protocol` are what the player expects. For a downloaded build, `version` must also match the signed release it came from (see [Signed releases](#signed-releases)).

### Source setup on the private pipes

Relay sends no setup events until asked. This is for the local child only. Configure a PC in its own window. Send one request at a time, using a fresh unsigned integer `request` for each. Keep draining stdout, including `tools` events.

```json
{"action":"setup","request":1,"command":{"op":"open"}}
{"event":"setup","request":1,"accepted":true,"revision":1,"keep_alive":true,"view":{"title":"Sources","instructions":"Set up sources on this headset.","page":1,"pages":1,"actions":[{"id":"0","label":"YouTube","source":"youtube","note":"11 subscriptions"},{"id":"1","label":"Twitch","source":"twitch","note":"Signed out","role":"signin","button":"Sign in"}],"prompt":null,"operation":null}}
{"action":"setup","request":2,"command":{"op":"submit","revision":1,"id":"0"}}
```

The first setup event matching a request is its reply. Later changes replace the whole view and echo the latest request. Match by child launch, selection and request. Use the latest `revision` and opaque action `id` together. IDs may be reused in another view. Revisions change with the view, permitted actions and relevant membership, not unrelated playback updates. `accepted:false` returns the current state without running anything. Discard the stale action or correct the input. Don't replay it automatically.

Render actions in order. An action can include a secondary `note`. Top-level actions and subpage views use `source` for the stable ID used in the browser, including on transfer pages. Setup can offer a source even when absent from the browser. Page numbers start at one. Up to seven subscription rows per page, 14 actions total, at most 65,536 bytes per setup event including LF.

The optional action `role` is `signin`, `signout`, `add`, `remove`, `guide`, `next`, `previous`, `back`, `cancel`, `file` or `transfer`. Use it for presentation only. Submit the action ID, never the role. A `remove` action includes the channel title in `subject`. Removing a channel needs a second action after the shared-removal explanation.

The Twitch root action keeps `label:"Twitch"` and gives the action text in `button`. `signin` starts sign-in directly. `signout` opens a `source:"twitch"` confirmation view with `signout` and `cancel` actions. Only the confirmation signs out.

Only an action with `input` takes a string `value`. Show `hint` for both kinds. Start `text` empty. A `file` input gives allowed `extensions` without dots. Start the picker at Home and allow other accessible folders. Send the absolute path of a regular file chosen locally, never a URL. Both have `max_bytes:2048` in UTF-8 and still have to fit the 4096-byte JSON line. Empty, blank and NUL-containing values are rejected. Example submissions from separate views:

```json
{"action":"setup","request":3,"command":{"op":"submit","revision":2,"id":"3","value":"@example"}}
{"action":"setup","request":4,"command":{"op":"submit","revision":5,"id":"1","value":"/exports/takeout.zip"}}
```

Add channel looks up a handle or link, or searches for matching channels by name. Wait for the next view. The viewer chooses among matches and confirms the displayed identity. Only confirmation writes the subscription. Offer source options only on cards marked `setup:true` by the local child. To ask about a selected channel or video, open from closed with its exact opaque item ID. Only an eligible item recently returned by this child offers an add action. Never derive an action from the ID or title.

```json
{"action":"setup","request":5,"command":{"op":"open","item":"youtube.AbCdEfGhI12"}}
```

`operation` is null or a job. Match its originating request and job even if another request has since updated the view. `state` is `working`, `done` or `failed`. Show `message`, including counts and recovery instructions. `done` means the local command finished. Use the separate subscription exchange to track sharing. `prompt` is null or an address, code and expiry in Unix seconds. Display it privately until replaced or expired. Never log prompts or setup traffic. Relay owns polling, cancellation, retry and sign-out. Site credentials stay on this Relay. Example fields:

```json
{"operation":{"request":7,"job":12,"state":"working","message":"Signing in to Twitch"},"prompt":{"address":"twitch.tv/activate","code":"ABCD1234","until":1797408000}}
```

Hide the view and clear local inputs immediately on leaving setup, changing selection or locking. Send `close` or `lock` even during an operation. Both cancel a pending sign-in or channel lookup and discard any unconfirmed transfer. Ignore earlier views in flight. On unlock, open again explicitly. The player must keep the child running while opening, while `keep_alive` is true and through the close reply. A closed view is null. Already submitted edits can finish while closed; wait for `keep_alive:false` before releasing this use of the child. Other uses, including playback, are independent.

```json
{"action":"setup","request":8,"command":{"op":"lock"}}
{"event":"setup","request":8,"accepted":true,"revision":10,"keep_alive":false,"view":null}
{"action":"setup","request":9,"command":{"op":"close"}}
```

Desktop, child file and phone imports accept up to 16 MiB of input, 16 MiB expanded CSV, 16 MiB decoded text and 10,000 channel rows before deduplication. A ZIP can contain up to 4,096 entries and must have exactly one regular file named `subscriptions.csv` in any directory, case-insensitive. Relay reads only that CSV in memory. For other layouts choose the CSV directly. Standalone CSV, OPML/XML and JSON exports also work. Imports add to the current list and skip previous removals. Only an explicit single-channel add can restore one.

### Temporary transfer from a phone

The YouTube subscriptions view offers transfer, local file, the Google Takeout guide, add, removals, page controls and Back, in that order. Its instructions give the subscription count. The guide has numbered instructions and Back. Wait for the export before starting a transfer. After the viewer chooses phone or PC import, Relay lists up to eight directly attached private IPv4 networks. Nothing listens until the viewer chooses one. Use trusted home Wi-Fi only. The transfer uses plain HTTP. There is no advertisement, forwarding, external service or access to the main server through this port. If no suitable interface is available, use the file or text action instead.

An example waiting view and the next view after a file arrives:

```json
{"event":"setup","request":15,"accepted":true,"revision":16,"keep_alive":true,"view":{"source":"youtube","title":"Import from phone or PC","instructions":"On your phone or PC, open this address, enter the code and choose the file. Confirm here within five minutes.","page":1,"pages":1,"actions":[{"id":"0","label":"Cancel","role":"cancel"}],"prompt":{"address":"http://192.168.0.10:41236","code":"01234567","until":1797408000},"operation":null}}
{"event":"setup","request":15,"accepted":true,"revision":17,"keep_alive":true,"view":{"source":"youtube","title":"Import from phone or PC","instructions":"Import 2 distinct channel entries? Removed channels stay removed.","page":1,"pages":1,"actions":[{"id":"0","label":"Confirm import"},{"id":"1","label":"Cancel","role":"cancel"}],"prompt":null,"operation":null}}
{"action":"setup","request":16,"command":{"op":"submit","revision":17,"id":"0"}}
```

Relay binds only the selected address on a fresh port and accepts only private IPv4 peers on its subnet. `GET /` serves a self-contained phone browser form. It sends one raw file as `POST /upload` with `Content-Type: application/octet-stream`, `Content-Length` from 1 to 16,777,216, `X-Transfer-Code` with the eight displayed digits and `X-Archive: zip` or `plain`. `Host` must match the displayed address and port. POST also requires the matching `Origin`. No encoding, chunking, redirects, query codes or cookies are needed. Example request headers:

```http
POST /upload HTTP/1.1
Host: 192.168.0.10:41236
Origin: http://192.168.0.10:41236
Content-Type: application/octet-stream
Content-Length: 1024
X-Transfer-Code: 01234567
X-Archive: zip
```

Relay allows four simultaneous headers, 8,192 bytes and five seconds each. Wrong codes return 403 and five end the transfer. Invalid sizes return 413. The first accepted upload consumes the code and closes the listener before the body is read. The phone has 30 seconds to send it. A 200 means receipt only. The phone sees no preview, catalog, pairing or controls.

Relay parses the file in memory. The preview counts distinct entries before looking up links or applying membership rules. Only the confirmation action starts those steps. The same five-minute limit runs from opening the listener through confirmation. A drop during upload, invalid file, cancel, timeout, network change, close, lock or child exit discards the unconfirmed transfer. Relay watches Linux link and IPv4 address notifications through confirmation. A change even on another interface ends the transfer. Retrying requires a new transfer.

## Finding Relay on a PC

Relay advertises a DNS-SD service over mDNS:

- type `_videoframevr._tcp.local.`, port = its HTTPS port
- instance name = the PC's name as the user would recognise it
- TXT: `v=1` (protocol version), `id=<relay id>` (random, made once, stable)

With Relay enabled, the app browses for that type when looking for a connection and while **Settings → Relay** is open, even when connected. It remembers each pairing by Relay `id` and connects to one PC at a time. On startup it tries the selected PC's last address, then looks for that `id`. Choosing another PC doesn't remove any pairing. Version 1 has no manual address entry for networks that block multicast.

## The HTTP server

One port. On a PC the default is 23555, the next free one if taken. Use the advertised port on a PC and the launch port on the same headset.

Discovery is public and unauthenticated. Connect to the private address using the TLS name `<id>.relay.invalid` (32 lower-case hex digits before the suffix) and the advertised port. Keep this authority in `Host` and all returned Relay URLs. Relay creates and saves a self-signed certificate and key automatically. Verify the name, validity, signature and TLS handshake. For every saved PC require the exact certificate enrolled below, even after an address change. Never fall back to plaintext, follow a redirect with credentials, or reuse sessions across trust decisions. A changed identity needs explicit pairing again. Both ends discard pre-encryption pairings.

| Route | What |
|---|---|
| `GET /deovr` | The source directory. Add `?collections=1` to include sources with collections. |
| `POST /vfvr/v1/browse` | One page of results for this headset |
| `GET /vfvr/v1/chat/picture/{key}` | A picture in a chat message: see [Pictures](#pictures) |
| `GET /deovr/video/{item}` | One video's details, resolved when asked |
| `GET /media/...` | Things Relay serves itself: local files (byte ranges, `HEAD`, one range per request), rewritten HLS playlists, live feeds. `h=LINES` in the query asks for a picture of no more than that many lines. A failure answers 404 (gone or offline), 415 (nothing this device plays) or 502 (anything else), with Relay's sentence as plain text, for other clients and logs: a player does not pass the body on, so the app shows its own reason. |
| `GET /vfvr/v1/link` | WebSocket: pairing, then the connection |
| `POST /vfvr/v1/subscriptions` | Optional, approved links only: merge and return subscription membership |

HTTP requests need `Authorization: Bearer <token>` except for the WebSocket upgrade (the app identifies itself in `hello`). This includes every media and range request. Relay gives out `video_url` details links only at its own origin. Send the bearer only to that verified origin. Keep it out of URLs, history and logs. Only the local child accepts a launch token as `?t=` on `/media/`. Without a valid token the answer is 401 with DeoVR's `{"authorized": "-1"}` body on the `/deovr` routes.

Relay lists, searches, inline icons, control messages and media served by this PC travel inside this connection or separately verified HTTPS requests. Provider requests, including direct pictures, media and playlist children, use their own connections and receive no Relay credentials. Phone imports and update signing are separate protocols.

## Directory: `GET /deovr`

```json
{
  "authorized": "1",
  "videoframevr": {
    "revision": 97, "name": "VideoFrameVR Relay",
    "sources": [
      {"id":"youtube","name":"YouTube",
       "filters":[{"id":"","name":"Any format"},{"id":"vr","name":"All VR"},{"id":"360","name":"360°"},
         {"id":"180","name":"VR180"},{"id":"3d","name":"3D"}],
       "search":[
        {"id":"videos","name":"Videos","options":[
          {"id":"format","name":"Format","remembered":true,"choices":[
            {"id":"","name":"Any format"},{"id":"vr","name":"All VR"},{"id":"360","name":"360°"},
            {"id":"180","name":"VR180"},{"id":"3d","name":"3D"}]},
          {"id":"sort","name":"Sort","choices":[{"id":"","name":"Relevance"},{"id":"popular","name":"Popularity"}]},
          {"id":"period","name":"Upload date","choices":[{"id":"","name":"Any time"},{"id":"live","name":"Live now"},
            {"id":"today","name":"Today"},{"id":"week","name":"This week"},{"id":"month","name":"This month"},
            {"id":"year","name":"This year"}]},
          {"id":"length","name":"Length","choices":[{"id":"","name":"Any length"},{"id":"short","name":"Under 3 minutes"},
            {"id":"medium","name":"3 to 20 minutes"},{"id":"long","name":"Over 20 minutes"}]}]},
        {"id":"channels","name":"Channels","options":[]}],
       "sections":[
        {"id":"subs","name":"Subscriptions","scope":"videos"},{"id":"live","name":"Live","scope":"videos"},
        {"id":"channels","name":"Channels","scope":"channels"}]},
      {"id":"twitch","name":"Twitch","search":[
        {"id":"channels","name":"Channels","options":[]},{"id":"live","name":"Live","options":[]},
        {"id":"categories","name":"Categories","options":[]}],"sections":[
        {"id":"following","name":"Following","scope":"channels"},
        {"id":"categories","name":"Categories","scope":"categories","kind":"categories","orders":[
          {"id":"popular","name":"Most viewers"},{"id":"recent","name":"Recently watched"},{"id":"following","name":"Following"}]},
        {"id":"top","name":"Top streams","scope":"live"},{"id":"past","name":"Past broadcasts","scope":"channels"}]}
    ]
  }
}
```

`sources` is required. Show only these sources, sections and choices, in order. Their IDs are opaque strings. Use the section's `scope` to select a default from the source's `search` array, falling back to the first scope. Remember only options marked `remembered`, per Relay and source. Relay omits Twitch while signed out. YouTube search works without subscriptions. `ETag` supports `If-None-Match` and 304. Compare the `lists` push revision with `videoframevr.revision` for equality, not order. Discard stale pages when changing accounts or Relays.

Players that can open collections request `GET /deovr?collections=1` on every directory fetch. Relay appends up to 14 additional sources compiled into that build, after the built-ins. Plain `GET /deovr` keeps the original directory. Older Relays ignore the query. Use the `ETag` for the requested URL only. The `hello` message and protocol version stay the same.

An additional source has a unique ID of up to 64 ASCII letters, digits, `_` or `-`. Each has one to eight sections and up to eight search scopes. Only `searchable:false` disables search. An optional `icon` is a PNG in standard padded base64, without a data URL prefix, at most 24 KiB decoded and at most 256 pixels on either side. Ignore an invalid icon and keep the source usable. For example, a source without search can look like this:

```json
{"id":"archive","name":"Archive","sections":[{"id":"all","name":"All films","scope":""}],"search":[],"searchable":false}
```

## Browsing: `POST /vfvr/v1/browse`

Send `application/json` with the pairing bearer token. No subscription-sharing permission is required. One request gets one response. Neither the query nor its results are published to other players or saved to disk. The client matches replies to its request generation and ignores obsolete replies.

```json
{"source":"youtube","section":"subs","kind":"search","scope":"videos","query":"paris","options":{"format":"vr","sort":"popular","period":"month"}}
```

`source`, `section` and `kind` are required. Keep the original section while visiting a destination. Empty optional strings and arrays mean absent.

- `root`: the section itself. `order` defaults to the first advertised choice. For `kind: "categories"` sections, include up to 28 recently watched category IDs in `recent`, newest first. Relay resolves those in order. Following uses distinct categories from live followed channels. Most viewers uses Twitch's ranking. Top streams takes a `language` like a category.
- `search`: send `query` (up to 2,048 UTF-8 bytes), `scope` and an `options` map of option ID to choice ID. Omitted choices default to the first. Each ID may be up to 64 bytes. Without a scope, older players can still use `filter` from `filters` on YouTube. Their Twitch searches use the section to select channels or categories.
- `channel`: send the channel `id`. Twitch shows the current stream first on page one, grouped as `Live`, followed by completed broadcasts. For All broadcasts, send `scope:"archive"` to show only completed broadcasts. Keep that scope when changing order or paging. Both views return `orders` as `{id,name}` pairs. Set `order` to `""` (Newest), `views` (Most viewed) or `trending` (Trending). The Past broadcasts root reads archives in groups of followed channels, with no global date ranking. YouTube shows the creator's uploads.
- `category`: send the Twitch category `id` from any section. Use `language` from the returned choices to filter streams, or omit for all languages.
- `collection`: send the selected collection's `id` and keep the original `source` and `section`. A collection can contain videos and further collections. Start each destination without a cursor, order or language. A video on an additional source can supply a creator `channel` ID. Send `kind:"channel"` for that action. Relay opens the corresponding collection. Additional sources reject `category`.

Example collection card and the request to open it:

```json
{"kind":"collection","id":"shorts","title":"Short films","note":"12 films","group":"By length"}
{"source":"archive","section":"all","kind":"collection","id":"shorts"}
```

An additional source can return `orders` and `languages` on root and collection pages as arrays of `{id,name}` pairs. Use the returned IDs for `order` (up to 32 choices, 64 bytes per ID) and `language` (up to 64 choices, 16 bytes per ID). An empty ID selects the default. Keep both selections when paging. When either changes, start again without a cursor. A collection or creator ID is opaque, nonempty and at most 200 UTF-8 bytes. A video ID is a stable `source.key` that Relay can resolve again after the page expires. Only Relay translates keys to site addresses.

```json
{"state":"ready","empty":"No results. Try another search.","next":"","items":[
  {"kind":"channel","id":"123","title":"SomeChannel","exact":true,"live":true,"category":"456","note":"Game"},
  {"kind":"video","id":"twitch.live.somechannel","title":"Stream title","by":"SomeChannel","live":true,
   "channel":"123","category":"456","note":"Game","viewers":"12K",
   "details":"https://0123456789abcdef0123456789abcdef.relay.invalid:23555/deovr/video/twitch.live.somechannel"}
]}
```

`state` is `ready`, `loading`, `needs`, `failed`, `partial` or `expired`. `items` is always an array of at most 100 entries. Show `message` and `empty` when supplied. A failed refresh can still include rows. Twitch supplies `languages` on category and Top streams pages as `{id,name}` pairs with the empty ID for all languages.

A reply to anything but a search can carry `options`, the choices for that listing, shaped like a search scope's `options`. The first choice is the default:

```json
"options":[{"id":"shorts","name":"Shorts","choices":[{"id":"all","name":"All videos"},{"id":"hide","name":"No Shorts"}]}]
```

Draw a menu for each, up to 8 with up to 64 choices each. They come with every page, and with a failed one if Relay knows them. Remember what the user picks per Relay, source and option ID, and send it in the request's `options` map for all of the source's listings, from the first page on. Another choice starts the list again without a cursor. YouTube and Twitch ignore option IDs that a listing doesn't have, and take an unknown choice as the first one. A search fails with an unknown choice. An additional source refuses `options` until its pages offer some: forget the choice and ask again.

- `shorts` on YouTube's Subscriptions and channels: `hide` leaves out Shorts. In a channel, only videos on its Shorts tab are left out, and pages have up to 100 uploads minus those.
- `language` on Twitch's category and Top streams pages: the same choices as `languages`, for players that know `options`. Show one menu for the two. It wins over the request's `language`, which older players send.

All VR alternates two YouTube rankings. The `format` hint (`360` or `180`) identifies the ranking that supplied the video. It does not verify the projection or resolution. If one ranking fails, `partial` returns the working cards and no `next`. Keep them on screen and retry the same request with its original cursor, empty for page one. Replace that page on success. `expired` means reopen the list.

Twitch Channels can start with an `exact:true` channel. It carries `live` and, while live, the game ID in `category` and name in `note` when available. The live video and up to four completed videos grouped as `Recent broadcasts` precede other matches. Open the channel for all broadcasts. Recordings can include both age in `note` and a display count in `views` (for example `238K views`). YouTube video view counts appear in `note`.

Every entry has `kind`, `id` and `title`. Select a `channel`, `category` or `collection` to visit that destination. Only a `video` has `details`, an absolute same-origin URL. Its ID is the playback key. Optional fields: `picture`, `note`, `group` for consecutive headings, and for videos `by`, `avatar`, `channel` (a separate creator action), `category` (remember on playback), `live`, `length` in seconds and `viewers` as display text.

Repeat the same request with `cursor` set to the opaque `next` string. Stop when `next` is empty or absent, even if the last page was full. Short or empty pages can have a continuation. Deduplicate changing live results by ID. Cursors are temporary and scoped to this pairing, sign-in and query. If one expires, reopen the list. Never persist cursors. Requests over 16 KiB get 413, invalid input 400, wrong content type or encoding 415 and excess concurrent requests 429.

## Details: `GET /deovr/video/{item}`

The app asks when the user presses a card or Relay sends an `open`. A cold YouTube lookup takes a few seconds. It takes longer when the best picture is a file that YouTube holds back at first. Relay answers within 27 seconds, with an error if the video isn't ready by then. Wait at least 30.

If a recorded YouTube video's media address stops working, ask again with `?fresh=1` to bypass the lookup cache. Retry at the same size and position, at most once a minute. Relay then also leaves out pictures the site refuses or no longer has. Relay ignores `fresh=1` for live streams and other sources.

An app that can take a `videoframevr.preview` which is readable only later sends `X-VideoFrameVR-Late-Preview: 1` on every details request, also with `?fresh=1`. Relay then answers as soon as the video can play, with `videoframevr.previewIn`. Without the header Relay answers once the preview can be read too, but within the same 27 seconds.

On opening a video the player may send `X-VideoFrameVR-Preferred-Height: LINES` for a manual quality choice. Omit it for Best. Relay can start Twitch at the tallest compatible size within that preference, or the smallest if none fits. It still offers every size the device can play.

SponsorBlock is off by default. When the viewer enables it, the player may send exactly one `X-VideoFrameVR-SponsorBlock: 1` header on the authenticated details GET for any source, including an accepted `open`. Treat item IDs as opaque. Omit the header on previews, health checks and address renewals. Consent applies to that request alone. Relay acts only on YouTube recordings, skips known live streams and accepts only a plain details URL or `?sent=1`.

Relay sends [SponsorBlock](https://sponsor.ajay.app/) the first five lowercase hex digits of the SHA-256 hash of the YouTube video ID. It sends no credentials to SponsorBlock and matches the full ID locally. The request runs alongside playback lookup, with a 10-second connection timeout and a 30-second total timeout. Once media is ready, Relay waits at most one more second for the result. Relay omits `videoframevr.sponsorblock` if the lookup fails, no marks match or playback turns out to be live.

The answer:

```json
{
  "authorized": 1,
  "id": "twitch.live.somechannel",
  "title": "Stream title",
  "videoLength": 0,
  "thumbnailUrl": "https://.../640x360.jpg",
  "is3d": false,
  "screenType": "flat",
  "stereoMode": "off",
  "path": "https://.../master.m3u8",
  "videoframevr": {
    "live": true,
    "by": "SomeChannel",
    "key": "twitch.live.somechannel",
    "resume": false
  }
}
```

- A single address uses DeoVR's `path`. For several qualities, or even one that needs `sound` or `requestBytes`, Relay sends `encodings[].videoSources[]`. Each size appears once, best first within each encoding. Encoding names are `h264`, `h265`, `vp9`, `av1`, or empty when unknown. `resolution` counts pixels on the shorter side, or 0 when unknown.
- Best plays the largest picture. A chosen size sets a limit for this and subsequent videos. The app takes the largest picture within that limit, or the smallest available if none fit. Changing quality keeps the position and pause state. A live stream rejoins at the live edge.
- A source can carry our key, each part optional:

```json
{ "resolution": 2160, "url": "https://…/picture.mp4",
  "videoframevr": { "fps": 60, "sound": "https://…/sound.m4a", "requestBytes": 10485760 } }
```

  `fps`: pictures a second. `sound`: the address of the video's sound when the picture's address has none. Relay offers these pairs only when `hello.decode.separateAudio` is true. `requestBytes`: ask each address for at most this many bytes per request to avoid throttling.
- Sources Relay serves itself differ only by `h=LINES` in their query: that request's limit on the picture's lines, within what `hello` said. The app opens the addresses it is given and builds none.
- `screenType` and `stereoMode` use DeoVR's words (`flat`, `dome`, `sphere`, `fisheye`, `mkx200`, `rf52`; `off`, `sbs`, `tb`). When Relay does not know the format it omits all three (`is3d` too) and the app detects it as it does for any link.
- A source can carry its own `screenType` and `stereoMode` under its `videoframevr` key, for videos whose qualities differ: YouTube's VR files are the whole view, its smaller sizes of the same video a flat picture. They apply to that source only, over the top-level fields, and come as a pair. `screenType` adds `eac`, YouTube's equi-angular cubemap: a 3x2 grid of cube faces, each eye of a stereo video turned to 2x3. Relay names a VR file's shape from the file's own header (without it when the header can't be read), and marks a VR video's other files `flat`, and a VR180 video's playlists too. A source without them is detected as any link.
- `videoframevr.key`: a stable identity for this video that outlives the address (signed addresses change at every lookup). The app keys the video's settings and history by it.
- `videoframevr.live`: the stream is live now. `videoframevr.resume`: whether remembering the position makes sense (false for live).
- `videoframevr.start`: optional seconds to start at. Relay includes a sent link's time only on the `?sent=1` URL it supplies in `open`. A card for the same video can still resume.
- `videoframevr.segments`: sections of the video, for example `[{"kind":"muted","begin":120,"end":150}]`. Times are whole seconds from the start of the title, the same for every quality. `begin` is inclusive and `end` exclusive. An absent or empty array means no known sections. The player validates the intervals, ignores unknown kinds, sorts and merges the ranges, and decides whether to skip them. Relay reports sections Twitch muted on recorded videos when signed in and the information is available. A failed lookup never prevents playback.
- `videoframevr.sponsorblock`: optional YouTube marks, for example `{"segments":[{"category":"sponsor","begin":12.3,"end":56.7}],"highlight":754.2,"exclusive_access":true}`. Each field is optional. Times are fractional seconds from the start of the video. `segments` contains up to 512 half-open intervals with category `sponsor`, `selfpromo`, `interaction`, `intro`, `outro`, `preview`, `hook`, `filler` or `music_offtopic`. `highlight` is the earliest `poi_highlight` with equal start and end times. `exclusive_access` labels the whole video. When the video duration is known, Relay drops marks that start at least one second past the end or whose known submission duration differs by more than one second. The player clips marks to the playback duration and decides which ones to show or skip.
- `videoframevr.audioFallback`: true when YouTube refused separate sound and only sources with sound included remain. Tell the viewer that some qualities may be unavailable.
- `videoframevr.chat`: `1` when Relay can supply the chat that goes with this video. Absent otherwise. See [Chat](#chat-optional).
- `videoframevr.preview`: optional signed URL of a flat file for a recorded YouTube video. Relay chooses the smallest flat picture at least 730 pixels wide, or the largest available below that. Use it only for previews and picture checks, one range of at most 32 KiB at a time, when playback has buffered ahead. Replace it with the other addresses on renewal. Never use it as a playback quality.
- `videoframevr.previewIn`: optional whole seconds after the reply before `preview` can be read. Until then YouTube refuses it with 403. Absent when it can be read now. Relay sends it only to an app that asks with `X-VideoFrameVR-Late-Preview`.
- Not in version 1: HTTP headers for the player. Media that needs special headers is served by Relay itself under `/media/`.
- **When the video cannot be found or played**, the HTTP status is 200 and the body is:

```json
{ "authorized": 1, "id": "…", "title": "…", "videoframevr": { "key": "…", "error": { "reason": "offline", "message": "SomeChannel is not live right now." } } }
```

  `message` is a sentence for the user, worded by Relay. `reason` is a code: `offline`, `gone` (removed, private, expired), `blocked` (age, region or sign-in needed), `unsupported` (nothing this device can decode), `tools` (Relay's lookup tools are missing or broken), `network`, `failed` (anything else).

## The connection: `GET /vfvr/v1/link` (WebSocket)

Text frames, one JSON object each, `{"type": "...", ...}`. Unknown types and unknown fields are ignored by both ends. Either end may send WebSocket pings; a connection silent for 30 s is dead.

### Hello (first message on reconnect, after code entry when pairing)

```json
{ "type": "hello", "v": 1, "subscriptions": 1,
  "device": { "id": "<random, made once>", "name": "Steam Frame", "app": "0.12.0", "os": "steamos-arm64" },
  "token": "<present when already paired>",
  "decode": { "codecs": ["h264", "hevc", "av1"], "via": "hardware", "maxHeight": 4320,
              "tenBit": ["hevc", "av1"], "hdr": true, "separateAudio": true } }
```

`decode.codecs` is what the app will play smoothly for ordinary streams on this device, in DeoVR's encoding names where they exist (`h264`, `h265` is written `hevc` here, `vp9`, `av1`). `maxHeight` and `maxFps` are present only when the app knows them; absent means "no stated limit". `maxHeight` is the picture's shorter side in pixels (1080 for 1920×1080 and for a 1080×1920 portrait video alike).

`tenBit` lists the subset of `codecs` also playable at 10 bits. `hdr` means the app can show PQ and HLG correctly, including by tone mapping to SDR. A 10-bit HDR source requires both. Missing lists are empty and missing flags are false. The viewer's quality preference never changes these capabilities.

Relay compares playable pictures at each height separately. Higher frame rate wins, then 8-bit SDR unless its known bitrate is at least a third lower than the 10-bit or HDR alternative at the same frame rate in the same codec. A playlist wins ties to keep its alternate soundtracks.

### Pairing

Start only after the user asks to pair. On a new WSS connection accept a candidate self-signed certificate for this exchange alone. Send only `{"type":"pair"}`. One request can be pending on the PC. A device that keeps asking without pairing gets `refused` until a pause has passed since its last request. The pause grows from two seconds to ten minutes and ends with a successful pairing. Relay replies:

```json
{ "type": "pairing", "relay": { "id": "…", "name": "Living room PC" } }
```

The PC displays a private random six-digit code, including any leading zeros. The user enters it once in the headset. Use OPAQUE (RFC 9807, Ristretto255, TripleDH, SHA-512, identity KSF, default identifiers) with a fresh server setup and local in-memory registration for `VideoFrameVR Relay`. Set the login context on both sides to the 32 bytes of `tls-exporter` (RFC 9266) from this exact WebSocket connection.

1. The app sends the serialized credential request in a binary message (96 bytes). Relay returns the credential response in a binary message (320 bytes). One attempt per code. Never send the code or a registration record.
2. Only after verifying the response, send `hello` with `proof` (the serialized credential finalization as a JSON array of 64 bytes) in place of `token`. Never send a saved token or identify the headset to an unverified PC.
3. After verifying the proof, Relay asks the user to approve this headset on the PC. Approve only if you just entered that code yourself. No approval, no pairing. A failed exchange closes the connection. The user can cancel and start over with a fresh code. After a match, expect one of:

```json
{ "type": "paired", "token": "<opaque>", "relay": { "id": "…", "name": "…" }, "revision": 97, "subscriptions": {"version":1,"approved":false} }
{ "type": "refused", "message": "…" }
```

`paired` also means the connection is up; no `ready` follows it. The entire request expires after two minutes. Relay closes the socket after `refused`. Save the SHA-256 digest of the exact TLS leaf certificate with the PC id, name, last address and token in user-private storage. The PC stores a token hash. Forgetting on the headset drops that local credential. Forgetting or replacing a pairing on the PC closes its link, denies its old token on every route and stops further file and feed reads. Already delivered or buffered data can remain. An unknown token cannot start pairing.

Recheck authorization after a pending lookup, including a refresh or a failed lookup, before returning details.

With a known `token` Relay answers `{ "type": "ready", "relay": {…}, "revision": 97, "subscriptions": {…} }` and the connection is up.

### From Relay to the app

| Message | Meaning |
|---|---|
| `{"type":"lists","revision":98}` | The lists changed. The app fetches `/deovr` again if its Relay page is showing, else next time it shows. |
| `{"type":"open","video_url":"https://…/deovr/video/ITEM?sent=1","request":"r17"}` | Play this now. The app fetches the supplied URL, including any query string, and opens the video. `request` comes back in status. |
| `{"type":"control","playerState":1}` | Pause (1) or play (0): DeoVR's `playerState` values. The controls act on whatever the app is playing, whoever opened it. |
| `{"type":"control","currentTime":123.4}` | Seek to a position in seconds. |
| `{"type":"control","live":true}` | Jump to the live edge, for a live stream; the app ignores it otherwise, and Relay offers it only while the status says `live`. The app seeks when its player still holds it and otherwise opens the same address again; `id` and `request` in the status stay the same. |
| `{"type":"control","stop":true}` | Close the video. |
| `{"type":"notice","id":"ITEM","text":"…","seconds":30}` | A line for the user about the video the app is opening or playing from this relay, worded by Relay: for example that the stream starts when an ad break upstream is over. The app shows it with its loading or buffering sign while `id` is the current video's key (the details' `videoframevr.key`), and drops it when playback moves, when `seconds` (optional) have passed, or on `{"type":"notice","id":"ITEM","text":""}`. |

`chat` messages go only to an app that asked for them: see [Chat](#chat-optional).

Reserved for later, from the app: `focus` (the card being pointed at, so Relay can find its stream before the press; not in v1).

### Live feeds Relay serves itself

Some live streams reach the headset as one long HTTP answer from Relay's `/media/`. The details point at Relay through `path` or the quality addresses and set `videoframevr.live` to true. The player can seek only within its cache. A feed may send nothing for a few minutes during an ad break. To go live the app seeks to the newest cached point if it can, otherwise it opens the same address again. That address must stay good throughout viewing. The answer ending is the stream ending. Relay sets `Content-Type` from the first bytes and the player detects the container, MPEG-TS or fragmented MP4.

### From the app to Relay

Status, sent on every change that matters and at least once a second while a video is open:

```json
{ "type": "status",
  "path": "https://…", "duration": 0, "currentTime": 123.4, "playbackSpeed": 1.0, "playerState": 0,
  "id": "twitch.live.somechannel", "title": "Stream title", "request": "r17",
  "live": true, "atLive": true, "behindLive": 4.2,
  "loading": false, "buffering": false, "failed": false, "reason": null }
```

- The first five fields are the DeoVR remote's, same meaning (`playerState`: 0 playing, 1 paused or not playing, 2 ended). With nothing open the app sends `{"type":"status","playerState":1}`, plus `failed`, `reason`, `request` and `title` when the last thing asked of it failed (a details error, a refusal while locked) until another video opens.
- For media served by Relay, `path` identifies the video without the pairing credential. Both status reports follow this rule. The app keeps the full address for playback and reopening.
- `id` is the details' `videoframevr.key` when the video came from Relay. `request` echoes the `open` that started it, until another video replaces it.
- `failed` with `reason`: the app's own reason code for a failed open (`unreachable`, `refused`, `not_video`, `decoder_refused`, `gpu_memory`, `other`: the names the app's control socket uses), or Relay's `error.reason` passed back when the details said the video could not be found. `locked` when the app refused an `open` or a `control` because it is locked or in its first-run setup.
- `atLive` (live streams only): false when the viewer is behind and "jump to live" is worth offering. It is the app's own judgement and holds through moments when it cannot measure.
- `behindLive` is the app's estimate in seconds of how far behind the viewer is, from what its player has buffered ahead. Present only while that estimate can be trusted: absent just after an open, across a jump in the stream's clock, and after a pause long enough for the player to stop reading. A relay shows it when present and relies on `atLive` otherwise.
- For a live stream `duration` is 0 and `currentTime` is the player's: the stream's own clock, which can jump by hours (at the end of an ad, for one), or the time since the feed's first moment. Relay shows no progress from them.
- `loading`: the video is opening and has shown nothing yet. `currentTime` is 0 until the player knows its position. `buffering`: it has started and is waiting for data. A live stream may buffer for minutes (up to 300 s) without failing; that is not an end.
- `playerState` 2 with `failed` false on a live stream means the stream ended.

A headset card press has no PC `request`. If its details say the item cannot play, the app shows the sentence on the card and keeps any current playback and its status. The PC does not get a failure for a send it did not make.

## Chat (optional)

A video's details carry `videoframevr.chat: 1` when its source has chat. That is the whole negotiation. Without the field the app offers no chat and never sends the message below. An app that doesn't know the field ignores it, and Relay sends chat only to an app that asked.

Relay connects to the site, reads and cleans the messages, finds the emotes and decides which message belongs to which moment of the video. The app lays out, draws and places them. Nothing here says how wide, how big or where chat is shown.

### Asking for it

```json
{"type":"chat","id":"twitch.live.somechannel"}
{"type":"chat"}
```

The first starts chat for the open video, named by its `videoframevr.key`. The second stops it. The app sends a `status` right after either.

- A connection has one chat at a time. A new request replaces the last, also for the same video.
- Chat also ends when the connection closes, or when a status names another video or none.
- The app stops chat when the headset is taken off or asleep, the app is locked, or its first-run setup shows. It also stops chat that is hidden, unless a controller button can show it while held: then the app reads on, so that chat is up to date at once. It asks again afterwards, and after a reconnect.
- An `id` without chat gets the state `none`.

Relay has nothing open for chat until the first request. It keeps a channel for 30 s after its last headset stopped or dropped, then closes the connection to the site and forgets the messages.

### When Relay sends

**Relay sends chat only in answer to a `status`, and at most one message for each.** The app already sends a status every second while a video is open, and at once after a pause or a jump. So chat never wakes the headset's radio on its own, and a headset that stops reading gets nothing more. With nothing to say, Relay sends nothing.

```json
{"type":"chat","id":"twitch.live.somechannel","state":"ready","restart":true,
 "removed":[{"user":"41"}],
 "messages":[
  {"id":"8b1f","user":"77","name":"SomeViewer","colour":"#8A2BE2","at":118.62,
   "parts":["that was close ",{"picture":"7tv.01FHPDFPMG000DWASEV07BSCYM","text":"SteerR","w":64,"h":64}]}
 ]}
```

All fields but `type` and `id` are optional. Ignore a message whose `id` isn't the open video's key. Take the fields in this order: `state`, `restart`, `removed`, `messages`.

**`messages`** come in the order to show them. **Every message has `at`**, its place in the video in seconds on the clock of the status's `currentTime`. It is any finite number, also below zero, and never goes backwards until the next `restart`. Show a message once `currentTime` reaches its `at`, and not while `currentTime` is below it. That is the only rule for showing. Chat therefore pauses with the video and stays with a viewer who falls behind live.

**`restart: true`** means: drop every message held and shown, then take this one. After a request it comes with the first messages or before them. When chat was hidden or the same video opens again, the app can leave the messages it showed in place until as many new ones are there. Some of those can be the same, with the same `id`: show them once.

**`removed`** applies to everything held and shown, before this message's `messages` are added. An entry is `{"id":…}` for one message, `{"user":…}` for all of a person's, or `{"all":true}`. At most 100 entries, more follow with the next answer.

### What Relay sends

Relay keeps the messages. The app holds only what it shows and the next few seconds.

- Relay sends what is due up to 5 s after `currentTime`, each message once.
- It restarts from the viewer's place, with the newest 50 messages up to `currentTime` and then everything after them, when
  - it has a place for the first time since the request, so also after a reconnect,
  - messages get new places, because the video's clock changed or Relay can now tell them better,
  - `currentTime` went back by more than 2 s,
  - or more than 200 unsent messages are already due.
- What doesn't fit in one message follows with the next answer, without another `restart`.
- A removed message that wasn't sent yet is never sent.

**A status with `loading` never gives messages a new place.** While they have none yet, Relay sends only `state`. When the same video opens again, Relay goes on answering by the clock from before. A `currentTime` of 0 then usually brings a `restart` with the wrong messages or none.

- Until the player knows its position, the app ignores `restart` and `messages`, and takes `state` and `removed`. It drops the messages it holds that weren't due yet.
- Once the video plays, Relay sends the messages that belong there. If the clock is still the same, they can come without `restart`.

**A live stream can have two clocks at once.** Relay sees a jump in the stream's clock before the viewer's picture gets there. `at` always belongs to the clock that the picture in the last status is on. Relay moves to the next clock, with a `restart`, only when a status shows that the picture has crossed.

**Relay always gives a place.** When the stream itself doesn't tell, it estimates one: about 5 s after the message arrived, for a viewer at live. The app can't tell the difference and doesn't need to. Until the picture first moves there is no place, and Relay sends only `state`.

### A message

| Field | |
|---|---|
| `id`, `user` | Opaque strings, at most 128 bytes. For `removed`, and `id` also to know a message that comes again. |
| `name` | As the site shows it, 1 to 100 characters. |
| `colour` | `#RRGGBB` as the site gave it. Absent when it gave none. The app adjusts it to its background. |
| `at` | A number, see above. |
| `parts` | 1 to 100, in order. A string is text. An object is a picture, or something newer. At most 500 characters of text in all. |

Relay takes out control and direction characters, and turns line breaks into spaces. The app cleans and limits again, because Relay can be another version.

A picture part has `picture` (its key), `text` (the word it stands for) and `w` and `h`, whole numbers from 1 to 4096 that give its shape. `"over":true` draws it over the picture just before it, bottom edges and centres aligned. Its `text` begins with a space, so that an app without pictures shows two words. An app with pictures doesn't show that space. `"moves":true` says that it may move, so that more than one frame is worth asking for. **Until the app can draw pictures it shows `text`**, and later too whenever a picture can't be had.

Both ends ignore unknown fields. A part of an unknown kind is shown as its `text`, or left out if it has none. A message that breaks these rules is skipped, not the whole answer.

### State

`state` is one of these. The first answer to a request always has it, later answers when it changes.

| | |
|---|---|
| `connecting` | Not connected yet |
| `ready` | Connected |
| `waiting` | Lost, trying again. Messages already there stay |
| `none` | There is no chat to read. Relay sends no more until asked again |

An optional `text` beside it is Relay's sentence for the viewer, in Relay's language, at most 200 characters. Without it the app uses words of its own. It shows in chat, never over the video.

### Limits

| | |
|---|---|
| A `chat` message | 48 KiB. The socket limit stays 64 KiB |
| Messages taken from a site | 60 a second. Above that Relay leaves some out, evenly. This limit is needed: without it the messages for 5 s overrun what the app holds |
| Relay's memory of a channel | The newest 10,000 messages, at most 4 MiB. That is 12 minutes at 13 a second. A viewer further behind finds a gap |
| The app | Holds the newest 1,000 |

### Pictures

`GET /vfvr/v1/chat/picture/{key}?height=64&frames=1`, with the usual `Authorization` header.

| | |
|---|---|
| `key` | A picture part's `picture`: 1 to 100 letters, digits, `.`, `_` and `-` |
| `height` | Rows in one frame, 16 to 128 |
| `frames` | The most frames the app takes, 1 to 60. **`1` asks for a still** |

Both numbers are needed and must be in range, else the answer is `400`. **This is how a headset says what it can take.** Nothing about it is in `hello` or in the details. Relay ignores anything else in the query that it doesn't know.

A good order for the app: ask for a still first. When that is there and the part says `moves`, ask again with more frames, but only for emotes that are on the tablet or soon will be, and not while chat is hidden. The two requests can name different heights.

**The answer is one PNG with all frames stacked, the first at the top, without gaps.** 8 bits a channel, sRGB, not interlaced, with ordinary (not premultiplied) alpha. It may have a palette. Every frame is whole and has the same size.

| Header | |
|---|---|
| `X-VideoFrameVR-Frames` | How many frames, from 1 to the number asked for |
| `X-VideoFrameVR-Step` | How long each frame shows, 20 to 1,000 whole milliseconds. Absent for one frame |

- The PNG is exactly `height` × frames rows high. It is at most four times `height` wide and at most 4 MiB.
- Its shape can differ a little from `w` and `h` in the message. The app fits it into the room it kept.
- **Relay may always send fewer frames than asked for, and never more.** One frame is always a right answer. A Relay that can't do moving pictures sends just that.
- A still of a moving picture is its first frame that isn't empty.
- A picture under one key never changes. The app keeps it under key, height and frames for as long as it likes.

**Other forms later.** PNG is the form that both sides always know. A later app that reads others too can say so with one more field in the query, such as `forms=NAME,NAME`. A Relay that doesn't know the field sends PNG, and one that does may send another form only if the app named it. `Content-Type` says what came. So a form can be added on either side at any time, and no older version notices.

**Moving:** the app shows frame `floor(t / step) mod frames`, over and over. `t` is one clock for all pictures on the tablet, and it runs only while the video does. Relay has no part in it: once a picture is there, nothing is sent for it to move.

Relay answers within 20 s, and only for keys of a chat it has open. Anything that isn't a right answer, whatever the reason, means the same to the app: it keeps showing `text`, and asks again after a minute at the earliest, when a new message uses the picture.

### Old and new together

| | Old Relay | New Relay |
|---|---|---|
| Old app | No chat | Ignores `videoframevr.chat`, never asks, gets no chat messages |
| New app | No field in the details, so no chat is offered | Chat |

An app that can't draw pictures shows their words. A Relay that can't make moving ones sends one frame, whatever the app asks for.

Several headsets can watch the same channel. Relay reads it once, and each headset has its own place in it.

## Sharing subscriptions (optional, v1)

Each PC has one set of video lists visible to every paired headset. Pairing allows playback. Sharing also lets a player carry YouTube subscriptions, including removals, between installations. Only allow it within the same household. The PC user approves each pairing separately in Settings, including existing pairings. The player offers **Share subscriptions** only after PC approval, explains that both lists and future edits will be combined, and saves the user's choice with the pairing. The local child approves its own authenticated player automatically.

### Link negotiation and change hints

Both `v: 1` and `subscriptions: 1` are required in `hello`. Relay refuses a missing or mismatched version. `paired` and `ready` always include a `subscriptions` object. Sharing still needs consent. The socket limit stays 65,536 bytes.

```json
{"type":"hello","v":1,"device":{"id":"player1"},"token":"<pairing or launch token>","subscriptions":1}
{"type":"paired","token":"<pairing token>","relay":{"id":"<relay id>","name":"PC"},"revision":97,"subscriptions":{"version":1,"approved":false}}
{"type":"ready","relay":{"id":"<relay id>","name":"PC"},"revision":97,"subscriptions":{"version":1,"approved":true,"group":null,"revision":"1194e9dededb7dad9be5e0f00ac222a9250490864ad02327326b995075a477a5"}}
{"type":"subscriptions","subscriptions":{"version":1,"approved":true,"group":"0123456789abcdef0123456789abcdef","revision":"1194e9dededb7dad9be5e0f00ac222a9250490864ad02327326b995075a477a5"}}
{"type":"subscriptions","subscriptions":{"version":1,"approved":false}}
```

`type: "subscriptions"` replaces the entire `subscriptions` object. Relay sends it on approval or revocation while connected, and to approved links on group binding and committed membership changes, even a removal that changes no visible row. Changes can coalesce. The nested `revision` is independent of the numeric lists revision. It is 64 lowercase hex digits, the SHA-256 of the compact UTF-8 `record` alone, with keys in the order below, sorted arrays and no whitespace. Compare for equality, never order. `revision: null` means the list isn't available yet or couldn't be read. Wait for a valid revision before exchanging. An unapproved link gets neither revision nor group.

An installation belongs to at most one group. Its ID is 16 random bytes as 32 lowercase hex digits. It identifies the list, never authorizes access. `group: null` with a valid revision means unbound. On confirmation, an unbound player adopts the existing Relay group, or creates a random one if both sides are unbound. Save that choice before sending. A replacement player should recover from a surviving copy before enrolling other copies. An unbound Relay adopts the player's group atomically with its first successful merge. This also applies to a child: send the first exchange promptly, before its initial feed refresh (it waits up to five seconds for the player). If two existing groups differ, stop sharing between them and explain why. Never reset either copy or try a different ID automatically.

### One exchange

`POST /vfvr/v1/subscriptions` at the linked Relay's own origin only. Keep that same capable link open. Use `Authorization: Bearer <token>` and `Content-Type: application/json`, UTF-8, no content encoding, no redirects or token in the URL. Send exactly `group` and `record`. If the player has no saved record yet, send an explicit `null`:

```json
{"group":"0123456789abcdef0123456789abcdef","record":null}
```

Both fields are required. `null` contributes nothing and follows the same group checks and first binding as a record object. A valid record object with no entries is still accepted.

HTTP 200, JSON, `Cache-Control: no-store`. Relay merges against its latest committed record and returns the complete committed union, including any removals. The response `record` is always an object, even when empty:

```json
{"group":"0123456789abcdef0123456789abcdef","revision":"1194e9dededb7dad9be5e0f00ac222a9250490864ad02327326b995075a477a5","record":{"version":1,"collection":"youtube.subscriptions","entries":[]}}
```

The player checks the group, body limit and basic JSON shape, then verifies `revision` against the SHA-256 of the compact canonical `record` alone. Keep the key and array order Relay sent. Save and forward that object unchanged in subsequent requests. The player needs no site names, channel ID rules or known collection names. Relay validates those details and merges the entries.

Example `record` with a present channel, a removal and a deliberate re-add:

```json
{"version":1,"collection":"youtube.subscriptions","entries":[{"id":"UC0000000000000000000001","present":true,"removals":[]},{"id":"UC0000000000000000000002","present":false,"removals":["0123456789abcdef0123456789abcdef"]},{"id":"UC0000000000000000000003","present":true,"removals":["fedcba9876543210fedcba9876543210"]}]}
```

- Limit **each entire HTTP body** to 2,097,152 bytes before buffering, including the envelope. No extra fields or duplicate keys. `version` is integer 1 and `collection` is `youtube.subscriptions`. Up to 10,000 unique `id` values matching `UC[A-Za-z0-9_-]{22}`, including removed entries. `present` is boolean. Each `removals` array contains distinct 32-digit lowercase hex IDs, at most 20,000 IDs across all entries. `false` requires at least one removal. Relay sorts entries by ID and each removal array by case-sensitive ASCII order.
- Only Relay merges. Missing entries contribute nothing. For each channel, union the removal IDs. Keep it present only if a present input already knew that entire union. A deliberate add after observing a removal can restore a channel. Replaying old data cannot. Never infer removals from an empty or incomplete list. Never discard removal IDs.
- No titles, archives, site credentials, searches, history, feeds or tokens in this record. Never log bodies. No record on the WebSocket and no GET.

### Failure and recovery

Only 200 with a valid, bounded response for the expected group and current pairing counts. Errors have no record: 400 invalid contribution (including entry or removal limits), 401 unknown token, 403 no live approved capable link, 408 body took over 10 seconds, 409 group mismatch, 413 body or merged union too large, 415 wrong media type or content encoding, 429 four exchanges already running, 503 unavailable list or storage failure. A failure or disconnect can occur after commit. Replaying the same contribution is safe.

Serialize exchanges outside playback and rendering. Exchange on connection or approval and on a changed revision. Skip a known equal record in the same bound group. Never poll or wake another installation for this. Save the complete valid result atomically in private player storage before another exchange. If a different revision arrived during the POST, reconcile again. Ignore the matching echo. Keep the last good copy on transport, parsing or write failure and while offline. Show unsaved changes as pending and retry on reconnect. Discard stale replies after a switch or revocation.

Stopping sharing blocks future exchange without ending playback. Forgetting or replacing a pairing clears its permission and requires fresh consent. Neither action deletes the group, existing subscriptions or removals. Keep them across updates and restarts.

## Signed releases

Relay is published as GitHub releases of `seaweeduk/VideoFrameVR-Relay`. Anything that installs or updates Relay by itself, such as the player on the headset or the PC program, decides what to download from the release's signed manifest only.

1. Read `https://api.github.com/repos/seaweeduk/VideoFrameVR-Relay/releases/latest`. Use it only when `draft` and `prerelease` are both false and `tag_name` is `v` followed by the version. To get the installed version again for recovery, read `releases/tags/vVERSION` instead.
2. Only a numerically newer version is an update. Never install an older one as an update.
3. Download the release's `relay.json` (at most 64 KiB) and `relay.json.sig` (exactly 64 bytes). Each must be the only asset with that name, come from that release's own download address, and match the size and `sha256:` digest GitHub lists for it.
4. `relay.json.sig` is a raw Ed25519 signature over the exact bytes of `relay.json`. Verify it with Relay's release public key before reading the manifest. Reject the release if it fails, and never fall back to unsigned data.
The manifest looks like this:

```json
{ "schema": 1, "repository": "seaweeduk/VideoFrameVR-Relay", "version": "0.1.0",
  "assets": [
    { "name": "relay-headless-0.1.0-aarch64-unknown-linux-gnu", "kind": "headless",
      "version": "0.1.0", "target": "aarch64-unknown-linux-gnu", "protocol": 1, "child_protocol": 1,
      "size": 10769200, "sha256": "<64 lowercase hex digits>" },
    { "name": "VideoFrameVR-Relay-0.1.0-x64-Setup.exe", "kind": "installer",
      "version": "0.1.0", "target": "x86_64-pc-windows-msvc", "protocol": 1, "child_protocol": 1,
      "size": 16488696, "sha256": "<64 lowercase hex digits>" } ] }
```

5. Require `schema` 1, this `repository`, and a `version` equal to the tag's. Schema 1 has exactly the fields shown. No two assets share a `name`, each `target` and `kind` pair appears once, and every asset's `version` equals the manifest's.
6. `kind` is `headless` (the bare program a headset runs), `installer` (what a person runs on a PC: the Linux `.desktop` installer or the Windows Setup) or `archive` (the Linux `.tar.gz` for manual installs). Pick the one asset for your exact `target` and `kind`. Require its `protocol` and `child_protocol` to be ones you support.
7. Download the release asset with that `name` from the same release. Check that its size and SHA-256 match the manifest before you use it.
8. For a `headless` asset, run `--version` (see [Checking a build](#checking-a-build-before-starting-it)). `package` must be `relay-headless`, `version`, `target`, `protocol` and `child_protocol` must equal the manifest entry's, and `update_key` must be empty.

Relay uses this raw Ed25519 public key to verify releases. Set `RELAY_UPDATE_KEY` to this value when building a client that checks for updates:

```text
a5cdb4b1fb6bc82ae5242c4e06774089c32ec3de49f8afbd11ccb7db354c1f57
```

## Versioning

`v` in `hello` and in the TXT record is 1. A relay that cannot talk to an app's version says so with `refused` and a message telling the user which side to update. New optional fields and message types do not change `v`.
