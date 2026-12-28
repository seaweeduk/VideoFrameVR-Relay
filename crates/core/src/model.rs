//! The plain data a front end sees and sends: [`Snapshot`], [`Command`] and what they hold.
//! Everything here serialises, so a front end in another process reads the same shapes.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Everything the core knows, as one value. A new one replaces the old whole.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Goes up by one on every change; only for telling snapshots apart.
    pub revision: u64,
    pub tools: Tools,
    pub catalog: Catalog,
    pub youtube: YouTube,
    pub twitch: Twitch,
    /// Whether headsets can reach Relay.
    pub server: Server,
    /// Paired headsets, and the ones asking to pair.
    pub headsets: Vec<Headset>,
    /// What the user asked for recently and how it went, newest first.
    pub jobs: Vec<Job>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Server {
    /// Not started: this front end serves no headsets.
    #[default]
    Off,
    Listening {
        port: u16,
        discovery: Discovery,
    },
    Failed {
        message: String,
    },
}

/// Whether headsets on the network find Relay by themselves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Discovery {
    Off,
    Advertised,
    Unavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Headset {
    /// The headset's own id, made once by its app.
    pub id: String,
    pub name: String,
    /// The app's version.
    pub app: String,
    /// What it plays, as it said when it last connected.
    pub decode: Decode,
    /// Permission on this Relay. The player still has to opt in.
    #[serde(default)]
    pub share_subscriptions: bool,
    pub state: HeadsetState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum HeadsetState {
    /// Enter `code` in the headset. Only a verified login clears it and allows confirmation.
    Asking {
        request: u64,
        code: Option<String>,
        until: i64,
    },
    /// Paired and connected, with what it plays as it last said, once it has.
    Connected { status: Option<Status> },
    /// Paired, not connected; last seen at `seen` (Unix seconds).
    Away { seen: i64 },
}

/// What a headset plays, as its app reports it (`PROTOCOL.md`, "status"): the DeoVR remote's
/// five fields and ours.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Status {
    pub path: Option<String>,
    pub duration: Option<f64>,
    pub current_time: Option<f64>,
    pub playback_speed: Option<f64>,
    pub player_state: PlayerState,
    /// The item's key, when the video came from this relay.
    pub id: Option<String>,
    pub title: Option<String>,
    /// The `open` that started it.
    pub request: Option<String>,
    pub live: bool,
    pub at_live: Option<bool>,
    pub behind_live: Option<f64>,
    pub loading: bool,
    pub buffering: bool,
    pub failed: bool,
    pub reason: Option<String>,
}

/// DeoVR's `playerState`: 0 playing, 1 paused or nothing playing, 2 ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum PlayerState {
    Playing,
    #[default]
    Paused,
    Ended,
}

impl TryFrom<u8> for PlayerState {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(PlayerState::Playing),
            1 => Ok(PlayerState::Paused),
            2 => Ok(PlayerState::Ended),
            _ => Err(format!("not a player state: {value}")),
        }
    }
}

impl From<PlayerState> for u8 {
    fn from(state: PlayerState) -> u8 {
        match state {
            PlayerState::Playing => 0,
            PlayerState::Paused => 1,
            PlayerState::Ended => 2,
        }
    }
}

/// The outside programs Relay runs (yt-dlp and its helpers).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tools {
    pub state: ToolsState,
    /// What the tools are doing, in the user's words.
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ToolsState {
    #[default]
    Checking,
    /// Getting them for the first time: step `step` of `of`.
    Installing {
        step: u8,
        of: u8,
    },
    Ready {},
    Failed {
        failure: Failure,
    },
}

/// Local lists for the front end, and the revision advertised to headsets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    /// Changes when the directory or subscription feeds change.
    pub revision: u64,
    pub lists: Vec<List>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct List {
    pub id: ListId,
    pub name: String,
    /// Changes only when this list's content changes.
    pub revision: u64,
    pub status: ListStatus,
    pub items: Vec<Item>,
    /// What to show when `items` is empty.
    pub empty: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ListId {
    #[serde(rename = "youtube.subscriptions")]
    YouTubeSubscriptions,
    #[serde(rename = "youtube.live")]
    YouTubeLive,
    #[serde(rename = "sent")]
    Sent,
}

impl ListId {
    pub fn as_str(self) -> &'static str {
        match self {
            ListId::YouTubeSubscriptions => "youtube.subscriptions",
            ListId::YouTubeLive => "youtube.live",
            ListId::Sent => "sent",
        }
    }
}

/// A list's own state. The items it holds stay shown while it loads again or after it fails.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ListStatus {
    #[default]
    Ready,
    Loading,
    /// Something the user has to do first, such as importing subscriptions.
    Needs {
        message: String,
    },
    Failed {
        failure: Failure,
    },
}

/// One video, stream or file as a card shows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Item {
    pub id: ItemId,
    pub title: String,
    /// Who it is by: a channel, an uploader, a site.
    pub by: String,
    pub picture: Option<String>,
    /// Seconds, when known.
    pub length: Option<u32>,
    pub live: bool,
    /// A short third line: age, views, "Live now", "Sent 3 hours ago".
    pub note: String,
}

/// An item's lasting identity: `<source>.<key>`, using only letters, digits, `-`, `_` and
/// `.`. The same video has the same id tomorrow, so the headset can remember it by it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ItemId(String);

impl ItemId {
    pub(crate) fn new(source: &str, key: &str) -> Option<ItemId> {
        ItemId::try_from(format!("{source}.{key}")).ok()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The source part and the key part.
    pub(crate) fn split(&self) -> (&str, &str) {
        self.0.split_once('.').unwrap_or((&self.0, ""))
    }
}

impl TryFrom<String> for ItemId {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        let (source, key) = value.split_once('.').unwrap_or(("", ""));
        if source.is_empty() || key.is_empty() || value.len() > 200 || !value.chars().all(allowed) {
            return Err(format!("not an item id: {value}"));
        }
        Ok(ItemId(value))
    }
}

impl From<ItemId> for String {
    fn from(id: ItemId) -> String {
        id.0
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why something cannot be found or played, as `PROTOCOL.md`'s reason codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Offline,
    Gone,
    Blocked,
    Unsupported,
    Tools,
    Network,
    Failed,
}

/// A failure with one sentence for the user.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Failure {
    pub reason: Reason,
    pub message: String,
}

impl Failure {
    pub(crate) fn new(reason: Reason, message: impl Into<String>) -> Failure {
        Failure {
            reason,
            message: message.into(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// The YouTube subscriptions Relay keeps, without an account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct YouTube {
    pub channels: Vec<Channel>,
    /// The last refresh of the channels' latest videos.
    pub refresh: Activity,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// YouTube's channel id (`UC…`).
    pub id: String,
    pub title: String,
}

/// The Twitch account Relay reads the user's lists with.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Twitch {
    pub account: TwitchAccount,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum TwitchAccount {
    /// Just after start, while the kept sign-in is read.
    #[default]
    Loading,
    SignedOut,
    SigningOut,
    /// The saved sign-in could not be read or removed.
    SavedSignInError {
        failure: Failure,
    },
    /// Waiting for the user to enter `code` at `address`, which works until `until` (Unix
    /// seconds).
    Waiting {
        code: String,
        address: String,
        until: i64,
    },
    SignedIn {
        name: String,
    },
    /// The last sign-in did not work, or one that worked has ended.
    Failed {
        failure: Failure,
    },
}

/// Background work's state, worded for the user.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Activity {
    #[default]
    Idle,
    Working {
        message: String,
    },
    Failed {
        failure: Failure,
    },
}

/// Something the user asked for and how it went.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// The number [`crate::Relay::send`] returned for the command.
    pub command: u64,
    /// What was asked, in the user's words: "Adding a link", "Importing subscriptions".
    pub what: String,
    pub state: JobState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum JobState {
    Working,
    Done { message: String },
    Failed { failure: Failure },
}

/// What a front end asks the core to do. Sending one never blocks; its effects show in later
/// snapshots, most as a [`Job`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// Put something in the Sent list and play it on the headset: the one named by `to`, or
    /// the only one connected.
    Send {
        what: Target,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    #[serde(rename = "youtube")]
    YouTube(YouTubeCommand),
    Twitch(TwitchCommand),
    Headset(HeadsetCommand),
    /// Look for newer versions of the tools now.
    UpdateTools,
    /// Stop showing a finished job.
    Dismiss {
        command: u64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// An item from one of the lists.
    Item { id: ItemId },
    /// A web link the user pasted.
    Link { url: String },
    /// A video file the user chose or dropped.
    File { path: PathBuf },
}

pub const SUBSCRIPTION_EXTENSIONS: &[&str] = &["zip", "csv", "opml", "json", "xml"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YouTubeCommand {
    /// Add the channels in a Google Takeout ZIP or `subscriptions.csv`, an OPML file or an old
    /// Takeout JSON file.
    Import {
        path: PathBuf,
    },
    /// Add one channel by its link, its handle (`@name`) or its id.
    AddChannel {
        link: String,
    },
    RemoveChannel {
        id: String,
    },
    /// Fetch every channel's latest videos now.
    Refresh,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TwitchCommand {
    /// Get a code for the user to enter on Twitch's site, and wait for him to.
    SignIn,
    CancelSignIn,
    /// Forget the sign-in here and end it at Twitch.
    SignOut,
}

/// Answer the exact request in [`HeadsetState::Asking`]. Paired headsets use [`Headset::id`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadsetCommand {
    /// Approve the headset after it proves it knows the PC's code.
    Confirm {
        request: u64,
    },
    Refuse {
        request: u64,
    },
    /// Unpair a headset: its sign-in stops working at once.
    Forget {
        device: String,
    },
    /// Allow or stop exchanging YouTube subscriptions with this pairing.
    ShareSubscriptions {
        device: String,
        allow: bool,
    },
    /// Act on what the headset plays, whoever opened it: the one named, or the only one
    /// connected.
    Control {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device: Option<String>,
        action: Control,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Pause,
    Resume,
    Seek {
        seconds: f64,
    },
    /// Jump to the live edge of a live stream.
    GoLive,
    Stop,
}

/// What a device decodes, with an optional preference for this open.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Decode {
    pub codecs: Vec<Codec>,
    /// Can play a separate audio file alongside a picture-only file.
    #[serde(default)]
    pub separate_audio: bool,
    /// Codecs that also play at 10 bits per component.
    #[serde(default)]
    pub ten_bit: Vec<Codec>,
    /// Can display PQ and HLG, including by tone mapping to SDR.
    #[serde(default)]
    pub hdr: bool,
    /// Lines of the picture's shorter side, when the device states a limit.
    pub max_height: Option<u32>,
    pub max_fps: Option<u32>,
    #[serde(skip)]
    pub preferred_height: Option<u32>,
}

impl Decode {
    /// The same abilities, for pictures of no more than `height` lines.
    #[must_use]
    pub fn within(&self, height: u32) -> Decode {
        Decode {
            max_height: Some(self.max_height.map_or(height, |limit| limit.min(height))),
            ..self.clone()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    H264,
    Hevc,
    Vp9,
    Av1,
}

/// A half-open interval in whole seconds from the start of the video.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Segment {
    Muted { begin: u32, end: u32 },
}

/// Community marks in fractional seconds from the start of a YouTube video.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SponsorBlock {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<SponsorSegment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive_access: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SponsorSegment {
    pub category: String,
    pub begin: f64,
    pub end: f64,
}

/// How to play an item on one device: what `PROTOCOL.md`'s details need.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Playable {
    /// The lasting identity the headset keys history by. Never a signed address.
    pub key: ItemId,
    pub title: String,
    pub by: String,
    pub picture: Option<String>,
    pub length: Option<u32>,
    pub live: bool,
    /// Whether remembering the position makes sense.
    pub resume: bool,
    /// Seconds to start at, from a link with a time in it.
    pub start: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<Segment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sponsorblock: Option<SponsorBlock>,
    /// Compare submissions before rounding the length to whole seconds.
    #[serde(skip)]
    pub(crate) exact_duration: Option<f64>,
    /// Separate audio was refused, so only sources with sound included remain.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audio_fallback: bool,
    /// The source has chat to go with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat: bool,
    /// A flat file for seek previews and picture checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    /// Every quality the device can play it in, best first. Never empty.
    pub qualities: Vec<Quality>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preview {
    pub url: String,
    /// When the site starts to serve it, in Unix seconds.
    pub available_at: Option<f64>,
}

/// One quality an item plays in on a device: where it comes from, and its picture.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Quality {
    pub media: Media,
    /// Lines of the picture's shorter side, when known.
    pub height: Option<u32>,
    /// Pictures a second, when known.
    pub fps: Option<u32>,
    /// The picture's codec, when known.
    pub codec: Option<Codec>,
    /// How the picture wraps around the viewer, when known. Qualities of one video can
    /// differ: YouTube's smaller sizes of a VR video are an ordinary flat picture.
    pub shape: Option<Shape>,
}

impl Quality {
    /// The one quality of something whose picture Relay knows nothing about.
    pub(crate) fn only(media: Media) -> Vec<Quality> {
        vec![Quality {
            media,
            height: None,
            fps: None,
            codec: None,
            shape: None,
        }]
    }
}

/// How a picture wraps around the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shape {
    pub projection: Projection,
    pub stereo: Stereo,
}

impl Shape {
    pub const FLAT: Shape = Shape {
        projection: Projection::Flat,
        stereo: Stereo::Mono,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Projection {
    /// An ordinary picture on a screen.
    Flat,
    /// The front half of a sphere, equirectangular (VR180).
    Dome,
    /// The whole sphere, equirectangular.
    Sphere,
    /// The whole sphere as YouTube's equi-angular cubemap.
    Cubemap,
}

/// How the two eyes' pictures share the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stereo {
    Mono,
    SideBySide,
    TopBottom,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Media {
    /// An address the device plays directly: an HLS playlist or a file.
    Address {
        url: String,
        /// The sound's address, when the picture's file has none.
        sound: Option<String>,
        /// The most bytes to ask these addresses for in one request, when their site slows
        /// longer requests down to about the speed the video plays at.
        request_bytes: Option<u64>,
    },
    Served(Served),
}

impl Media {
    pub(crate) fn address(url: String) -> Media {
        Media::Address {
            url,
            sound: None,
            request_bytes: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Served {
    /// A file the user gave, served with byte ranges. `name` is its file name, for the
    /// address the headset opens; the file itself comes from [`crate::Relay::serve`].
    File { name: String },
    /// An HLS master playlist cut down to what the device plays, its addresses made absolute.
    Playlist { text: String },
    /// A lower cut of the same master, made only if requested.
    PlaylistAt { height: u32 },
    /// A live stream, optionally capped below the device's best quality.
    Feed { within: Option<u32> },
}

/// The bytes Relay serves for an item, from [`crate::Relay::serve`].
pub enum Stream {
    File(ServedFile),
    Playlist(String),
    Feed(crate::Feed),
}

/// A file the user gave, opened and checked to be the same regular file that was sent.
/// Serve this handle: the path may name something else by now.
pub struct ServedFile {
    pub file: std::fs::File,
    pub size: u64,
    pub name: String,
}

/// A line for the viewer about a live feed while nothing arrives, worded for him.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub text: String,
    /// How long the wait should last, when known.
    pub seconds: Option<u32>,
}
