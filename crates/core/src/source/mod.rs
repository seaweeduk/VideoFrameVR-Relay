//! Where videos come from. Each source answers whether a pasted link or a chosen file is
//! its to take, and how a device plays
//! one of its items. Lists a source keeps (subscriptions, follows) it publishes itself.

pub(crate) mod file;
pub(crate) mod link;
pub(crate) mod live;
pub(crate) mod sites;
pub(crate) mod twitch;
pub(crate) mod youtube;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::chat;
use crate::model::{
    Decode, Failure, Item, ItemId, Media, Playable, Quality, Segment, Served, Stream, Target,
};
use crate::text;

pub(crate) type Pending<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(word);
        for i in 0..4 {
            encoded.push(if i > chunk.len() {
                '='
            } else {
                ALPHABET[((bits >> (18 - 6 * i)) & 63) as usize] as char
            });
        }
    }
    encoded
}

/// An item as its source knows it: what a card shows, the facts its note is worded from,
/// and how the source finds it again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) id: ItemId,
    pub(crate) title: String,
    pub(crate) by: String,
    pub(crate) picture: Option<String>,
    pub(crate) length: Option<u32>,
    pub(crate) live: bool,
    pub(crate) about: About,
    /// An address or a path, read only by the item's own source.
    pub(crate) locator: String,
}

/// What the note under a card is worded from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum About {
    Uploaded(i64),
    Streamed(i64),
    LiveNow,
    Views(u64),
    /// A live stream: how many watch it, and its category (may be empty).
    Watching {
        viewers: u64,
        category: String,
    },
    /// A recording of a past live stream: when it began, and its length in seconds.
    PastBroadcast {
        at: i64,
        length: Option<u32>,
        views: Option<u64>,
    },
    Nothing,
}

impl Entry {
    /// Only public source keys identify media in diagnostics. Other keys can describe
    /// private files or links, and a missing title can fall back to the locator.
    pub(crate) fn diagnostic_id(&self) -> &str {
        match self.id.split() {
            (youtube::NAME, key) if youtube::is_video_id(key) => self.id.as_str(),
            (twitch::NAME, key) if twitch::public_key(key) => self.id.as_str(),
            (file::NAME, _) => "file",
            _ => "link",
        }
    }

    pub(crate) fn playback_summary(&self, play: &Playable) -> String {
        use std::fmt::Write;
        let item = self.diagnostic_id();
        let mut line = format!("playback ready {item}");
        let title = play.title.trim();
        if item == self.id.as_str()
            && !title.is_empty()
            && title.len() <= 160
            && title != self.locator
            && title
                .chars()
                .all(|c| c.is_alphanumeric() || " -_!,'():&+[]".contains(c))
        {
            let _ = write!(line, " \"{title}\"");
        }
        if let Some(best) = play.qualities.first() {
            let format = match &best.media {
                Media::Address { sound: Some(_), .. } => "separate-audio",
                Media::Address { .. } => "direct",
                Media::Served(Served::File { .. }) => "file",
                Media::Served(Served::Playlist { .. } | Served::PlaylistAt { .. }) => "HLS",
                Media::Served(Served::Feed { .. }) => "feed",
            };
            let _ = write!(line, " qualities={} best={format}", play.qualities.len());
            if let Some(height) = best.height {
                let _ = write!(line, " {height}p");
            }
            if let Some(fps) = best.fps {
                let _ = write!(line, " {fps}fps");
            }
            if let Some(codec) = best.codec {
                let _ = write!(line, " {codec:?}");
            }
            if let Some(shape) = best.shape {
                let _ = write!(line, " {:?} {:?}", shape.projection, shape.stereo);
            }
        }
        if play.audio_fallback {
            line.push_str(" audio fallback");
        }
        line
    }

    pub(crate) fn item(&self, note: String) -> Item {
        Item {
            id: self.id.clone(),
            title: self.title.clone(),
            by: self.by.clone(),
            picture: self.picture.clone(),
            length: self.length,
            live: self.live,
            note,
        }
    }

    /// A playable description with this entry's card details.
    pub(crate) fn playable(
        &self,
        qualities: Vec<Quality>,
        live: bool,
        start: Option<f64>,
    ) -> Playable {
        Playable {
            key: self.id.clone(),
            title: self.title.clone(),
            by: self.by.clone(),
            picture: self.picture.clone(),
            length: if live { None } else { self.length },
            live,
            resume: !live,
            start,
            segments: Vec::new(),
            sponsorblock: None,
            exact_duration: None,
            audio_fallback: false,
            chat: false,
            preview: None,
            qualities,
        }
    }
}

/// Something the user handed over to play.
pub(crate) enum Given<'a> {
    Link(&'a Url),
    File(&'a Path),
}

#[derive(Default)]
pub(crate) struct Segments {
    muted: Vec<Segment>,
    sponsorblock: youtube::sponsorblock::Submissions,
}

pub(crate) struct SegmentLookup<'a> {
    fetch: Pending<'a, Segments>,
    /// Extra time to wait for a recording once media is ready. None uses the source's own deadline.
    wait_after_playback: Option<Duration>,
}

pub(crate) trait Source: Send + Sync {
    /// Items of this source have ids `<name>.<key>`.
    fn name(&self) -> &'static str;

    /// Whether a pasted link or a chosen file is this source's to take.
    fn takes(&self, given: &Given<'_>) -> bool;

    /// Turns what the user gave into an item.
    fn take<'a>(&'a self, given: &'a Given<'a>) -> Pending<'a, Result<Entry, Failure>>;

    /// An item from its key alone, for sources whose ids say everything (a video id).
    fn rebuild(&self, _key: &str) -> Option<Entry> {
        None
    }

    /// How a device with these decode abilities plays the item.
    fn playable<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Pending<'a, Result<Playable, Failure>>;

    /// Optional timing information for details only, never for a playlist request.
    fn segments<'a>(&'a self, _entry: &'a Entry, _sponsorblock: bool) -> Option<SegmentLookup<'a>> {
        None
    }

    /// The bytes of an item whose playable description says Relay serves it, when
    /// this source serves them its own way (a file, a live feed). `None` leaves it to
    /// [`Sources::serve`], which serves a cut-down playlist from a new playable description.
    fn serve<'a>(
        &'a self,
        _entry: &'a Entry,
        _decode: &'a Decode,
    ) -> Option<Pending<'a, Result<Stream, Failure>>> {
        None
    }

    /// Reads the chat that goes with a video, for as long as somebody watches it. See
    /// [`crate::chat`].
    fn chat(&self, _entry: &Entry, _to: chat::Writer) -> Option<Pending<'static, Option<String>>> {
        None
    }
}

/// A source shared with whoever sends it its own commands.
impl<S: Source> Source for std::sync::Arc<S> {
    fn name(&self) -> &'static str {
        (**self).name()
    }

    fn takes(&self, given: &Given<'_>) -> bool {
        (**self).takes(given)
    }

    fn take<'a>(&'a self, given: &'a Given<'a>) -> Pending<'a, Result<Entry, Failure>> {
        (**self).take(given)
    }

    fn rebuild(&self, key: &str) -> Option<Entry> {
        (**self).rebuild(key)
    }

    fn playable<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Pending<'a, Result<Playable, Failure>> {
        (**self).playable(entry, decode)
    }

    fn segments<'a>(&'a self, entry: &'a Entry, sponsorblock: bool) -> Option<SegmentLookup<'a>> {
        (**self).segments(entry, sponsorblock)
    }

    fn serve<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Option<Pending<'a, Result<Stream, Failure>>> {
        (**self).serve(entry, decode)
    }

    fn chat(&self, entry: &Entry, to: chat::Writer) -> Option<Pending<'static, Option<String>>> {
        (**self).chat(entry, to)
    }
}

/// Every source, in the order they are asked whether a link is theirs.
pub(crate) struct Sources(Vec<Box<dyn Source>>);

impl Sources {
    pub(crate) fn new(sources: Vec<Box<dyn Source>>) -> Sources {
        Sources(sources)
    }

    fn by_name(&self, name: &str) -> Option<&dyn Source> {
        self.0.iter().find(|s| s.name() == name).map(|s| &**s)
    }

    pub(crate) async fn take(&self, target: &Target) -> Result<Entry, Failure> {
        let url;
        let given = match target {
            Target::Link { url: text } => {
                url = link::parse(text)?;
                Given::Link(&url)
            }
            Target::File { path } => Given::File(path),
            Target::Item { .. } => return Err(text::item_gone()),
        };
        let source = self
            .0
            .iter()
            .find(|source| source.takes(&given))
            .ok_or_else(text::unsupported_link)?;
        source.take(&given).await
    }

    pub(crate) fn rebuild(&self, id: &ItemId) -> Option<Entry> {
        let (name, key) = id.split();
        self.by_name(name)?.rebuild(key)
    }

    pub(crate) async fn playable(
        &self,
        entry: &Entry,
        decode: &Decode,
        sponsorblock: bool,
    ) -> Result<Playable, Failure> {
        let source = self
            .by_name(entry.id.split().0)
            .ok_or_else(text::item_gone)?;
        let mut play = source.playable(entry, decode);
        let Some(mut lookup) = source.segments(entry, sponsorblock) else {
            return play.await;
        };
        // Check for a cached live stream before starting an optional request.
        let (mut playable, segments) = tokio::select! {
            biased;
            result = &mut play => {
                let playable = result?;
                let segments = match lookup.wait_after_playback {
                    Some(_) if playable.live => return Ok(playable),
                    Some(wait) => tokio::time::timeout(wait, lookup.fetch).await.unwrap_or_default(),
                    None => lookup.fetch.await,
                };
                (playable, segments)
            }
            found = &mut lookup.fetch => (play.await?, found),
        };
        if !playable.live {
            playable.segments = segments.muted;
            let duration = playable.exact_duration.or(playable.length.map(f64::from));
            playable.sponsorblock = segments.sponsorblock.for_duration(duration);
        }
        Ok(playable)
    }

    pub(crate) fn chat(
        &self,
        entry: &Entry,
        to: chat::Writer,
    ) -> Option<Pending<'static, Option<String>>> {
        self.by_name(entry.id.split().0)?.chat(entry, to)
    }

    /// What Relay serves for an item. A playlist is cut again from a new lookup
    /// (or a recent one), so its address can be opened again at any time: it is the best
    /// playlist among the item's qualities for `decode`.
    pub(crate) async fn serve(&self, entry: &Entry, decode: &Decode) -> Result<Stream, Failure> {
        let source = self
            .by_name(entry.id.split().0)
            .ok_or_else(text::item_gone)?;
        if let Some(served) = source.serve(entry, decode) {
            return served.await;
        }
        // This request is for the playlist itself. Don't check separate sound
        // files again or let a paired file win over the requested playlist.
        let mut playlist = decode.clone();
        playlist.separate_audio = false;
        let qualities = source.playable(entry, &playlist).await?.qualities;
        qualities
            .into_iter()
            .find_map(|quality| match quality.media {
                Media::Served(Served::Playlist { text }) => Some(Stream::Playlist(text)),
                _ => None,
            })
            .ok_or_else(text::not_served)
    }
}
