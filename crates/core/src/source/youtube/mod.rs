//! YouTube without an account: search and playback through yt-dlp, and subscriptions the
//! relay keeps itself, read from each channel's public feed.

mod browse;
mod feed;
pub(crate) mod import;
mod membership;
mod search;
pub(super) mod sponsorblock;
mod subscriptions;

use std::time::Duration;

use reqwest::Url;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

pub(crate) use self::membership::{Contribution, ExchangeError, Revision};
pub(crate) use self::search::{FORMATS, LENGTHS, PERIODS, SORTS, Search};
pub(crate) use self::subscriptions::Exchange;
use super::link::{self, entry_from};
use super::{About, Entry, Given, Pending, SegmentLookup, Source};
use crate::lookup::ytdlp::{LiveStatus, PLAYBACK_LIMIT, Video, YtDlp};
use crate::model::{Decode, Failure, ItemId, Playable, YouTubeCommand};
use crate::relay::Publish;
use crate::store::Store;
use crate::text;

pub(crate) const NAME: &str = "youtube";

pub(crate) struct YouTube {
    ytdlp: YtDlp,
    sponsorblock: Option<reqwest::Client>,
    subscriptions: mpsc::UnboundedSender<subscriptions::Message>,
}

/// Already reviewed in the private setup session. A single explicit choice
/// can restore a removed subscription. An import must respect removals.
#[cfg(target_os = "linux")]
pub(crate) enum Confirmed {
    Channel {
        channel: crate::Channel,
        revision: String,
    },
    Import(import::Parsed),
}

#[cfg(target_os = "linux")]
impl Confirmed {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Channel { .. } => text::add_job(),
            Self::Import(_) => text::import_job(),
        }
    }
}

impl YouTube {
    /// Publishes the cached lists at once, then keeps them current.
    pub(crate) fn start(
        ytdlp: YtDlp,
        http: reqwest::Client,
        store: Store,
        publish: Publish,
        child: bool,
    ) -> YouTube {
        let subscriptions = subscriptions::start(ytdlp.clone(), http, store, publish, child);
        YouTube {
            ytdlp,
            sponsorblock: sponsorblock::client(),
            subscriptions,
        }
    }

    pub(crate) fn command(&self, command: YouTubeCommand, job: u64) {
        let _ = self
            .subscriptions
            .send(subscriptions::Message::Command(command, job));
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn confirm(&self, choice: Confirmed, job: u64) {
        let _ = self
            .subscriptions
            .send(subscriptions::Message::Confirmed(choice, job));
    }

    pub(crate) fn exchange(&self, request: Exchange) {
        let _ = self
            .subscriptions
            .send(subscriptions::Message::Exchange(request));
    }

    /// Lets the lists' notes and live checks move on.
    pub(crate) fn tick(&self) {
        let _ = self.subscriptions.send(subscriptions::Message::Tick);
    }

    /// The headset couldn't play the addresses it was given.
    pub(crate) fn renew(&self, entry: &Entry) {
        if let (NAME, id) = entry.id.split() {
            self.ytdlp.renewed().insert(id.to_owned());
        }
        self.forget(entry);
    }

    fn forget(&self, entry: &Entry) {
        if !entry.live && entry.id.split().0 == NAME {
            self.ytdlp.forget_recording(&entry.locator);
        }
    }
}

pub(crate) fn watch_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

#[cfg(target_os = "linux")]
pub(crate) use self::browse::{Candidate, Creator, channel_from_result};

/// The 16:9 picture YouTube makes for every video (320×180).
pub(crate) fn picture(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")
}

pub(crate) fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_youtube(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        let host = host.trim_start_matches("www.").trim_start_matches("m.");
        host == "youtu.be"
            || host == "youtube.com"
            || host.ends_with(".youtube.com")
            || host == "youtube-nocookie.com"
    })
}

/// A search result as a card.
fn found(video: &Video) -> Option<Entry> {
    if !is_video_id(&video.id) || video.ie_key.as_deref().is_some_and(|key| key != "Youtube") {
        return None;
    }
    let live = video.live() == Some(LiveStatus::IsLive);
    Some(Entry {
        id: ItemId::new(NAME, &video.id)?,
        title: video.title().unwrap_or_default().to_owned(),
        by: video.by().unwrap_or_default().to_owned(),
        picture: Some(picture(&video.id)),
        length: video.length(),
        live,
        about: match (live, video.view_count) {
            (true, _) => About::LiveNow,
            (false, Some(views)) => About::Views(views),
            (false, None) => About::Nothing,
        },
        locator: watch_url(&video.id),
    })
}

impl Source for YouTube {
    fn name(&self) -> &'static str {
        NAME
    }

    fn takes(&self, given: &Given<'_>) -> bool {
        matches!(given, Given::Link(url) if is_youtube(url))
    }

    fn take<'a>(&'a self, given: &'a Given<'a>) -> Pending<'a, Result<Entry, Failure>> {
        Box::pin(async move {
            let Given::Link(url) = given else {
                return Err(text::unsupported_link());
            };
            let video = self.ytdlp.video(url.as_str()).await?;
            let id = ItemId::new(NAME, &video.id).ok_or_else(text::playlist_link)?;
            let mut entry = entry_from(&video, id, url.as_str())?;
            entry.picture = Some(picture(&video.id));
            Ok(entry)
        })
    }

    fn rebuild(&self, key: &str) -> Option<Entry> {
        if !is_video_id(key) {
            return None;
        }
        Some(Entry {
            id: ItemId::new(NAME, key)?,
            title: String::new(),
            by: String::new(),
            picture: Some(picture(key)),
            length: None,
            live: false,
            about: About::Nothing,
            locator: watch_url(key),
        })
    }

    fn segments<'a>(&'a self, entry: &'a Entry, sponsorblock: bool) -> Option<SegmentLookup<'a>> {
        let id = entry.id.split().1;
        if !sponsorblock || entry.live || !is_video_id(id) {
            return None;
        }
        Some(SegmentLookup {
            fetch: Box::pin(sponsorblock::lookup(self.sponsorblock.as_ref()?, id)),
            wait_after_playback: Some(Duration::from_secs(1)),
        })
    }

    fn playable<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Pending<'a, Result<Playable, Failure>> {
        Box::pin(async move {
            let until = Instant::now() + PLAYBACK_LIMIT;
            let first = link::play(&self.ytdlp, &entry.locator, entry, decode).await;
            let refused = match &first {
                Ok(p) => !p.live && p.audio_fallback,
                Err(e) => *e == text::site_refused(),
            };
            if !refused || entry.live || !decode.separate_audio || Instant::now() >= until {
                return first;
            }
            // The player cannot retry a pair it never received. Give it the first
            // playlist if renewal is slow, leaving any tool update free to finish.
            self.forget(entry);
            let (ytdlp, entry, decode) = (self.ytdlp.clone(), entry.clone(), decode.clone());
            let retry =
                tokio::spawn(
                    async move { link::play(&ytdlp, &entry.locator, &entry, &decode).await },
                );
            match timeout_at(until, retry).await {
                Ok(Ok(Ok(second))) => Ok(second),
                _ => first,
            }
        })
    }
}
