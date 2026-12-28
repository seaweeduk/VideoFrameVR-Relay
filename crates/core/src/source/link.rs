//! Pasted links: direct media first, then yt-dlp, then live pages only Streamlink knows.

use std::time::Duration;

use reqwest::Url;
use sha2::{Digest, Sha256};

use super::live::Live;
use super::{About, Entry, Given, Pending, Source};
use crate::hls::{self, Growth};
use crate::lookup::Tools;
use crate::lookup::install::hex;
use crate::lookup::streamlink::Site;
use crate::lookup::ytdlp::{LiveStatus, Video, YtDlp};
use crate::model::{Decode, Failure, ItemId, Media, Playable, Quality, Stream};
use crate::text;

pub(super) const NAME: &str = "link";
/// How long reading an HLS link to tell whether it is live may take, both playlists together.
const GROWTH_LIMIT: Duration = Duration::from_secs(3);
/// A playlist longer than this is not read for whether it is live.
const PLAYLIST_LIMIT: usize = 4 * 1024 * 1024;

/// Address endings that are media already, played without a lookup.
const MEDIA_ENDINGS: [&str; 12] = [
    ".mp4", ".m4v", ".mkv", ".webm", ".mov", ".avi", ".wmv", ".ts", ".m2ts", ".m3u8", ".mpd",
    ".flv",
];

/// A web address from what the user pasted, `https://` assumed when it has no scheme.
pub(crate) fn parse(text: &str) -> Result<Url, Failure> {
    let text = text.trim();
    let url = if text.contains("://") {
        Url::parse(text)
    } else {
        Url::parse(&format!("https://{text}"))
    };
    match url {
        Ok(url)
            if matches!(url.scheme(), "http" | "https")
                && url
                    .host_str()
                    .is_some_and(|h| h.contains('.') || h == "localhost") =>
        {
            Ok(url)
        }
        _ => Err(text::not_a_link()),
    }
}

fn is_media(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase();
    MEDIA_ENDINGS.iter().any(|ending| path.ends_with(ending))
}

/// A stable id from a stable key: the same link or video gives the same id tomorrow.
pub(crate) fn hashed_id(source: &str, key: &str) -> Option<ItemId> {
    ItemId::new(source, &hex(&Sha256::digest(key.as_bytes()))[..16])
}

pub(crate) struct Links {
    ytdlp: YtDlp,
    http: reqwest::Client,
    live: Live,
}

impl Links {
    pub(crate) fn new(ytdlp: YtDlp, http: reqwest::Client, tools: Tools) -> Self {
        Self {
            ytdlp,
            http,
            live: Live::new(tools, Site::Web),
        }
    }
}

// yt-dlp can also return a live video. Only Streamlink items need a feed.
fn needs_feed(entry: &Entry) -> bool {
    let (source, key) = entry.id.split();
    source == NAME && key.starts_with("live.")
}

impl Source for Links {
    fn name(&self) -> &'static str {
        NAME
    }

    fn takes(&self, given: &Given<'_>) -> bool {
        matches!(given, Given::Link(_))
    }

    fn take<'a>(&'a self, given: &'a Given<'a>) -> Pending<'a, Result<Entry, Failure>> {
        Box::pin(async move {
            let Given::Link(url) = given else {
                return Err(text::unsupported_link());
            };
            let mut address = (*url).clone();
            address.set_fragment(None);
            if is_media(url) {
                let name = url
                    .path_segments()
                    .and_then(|mut segments| segments.next_back())
                    .map(percent_decode)
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| address.to_string());
                return Ok(Entry {
                    id: hashed_id(NAME, address.as_str()).ok_or_else(text::unsupported_link)?,
                    title: name,
                    by: url.host_str().unwrap_or_default().to_owned(),
                    picture: None,
                    length: None,
                    live: false,
                    about: About::Nothing,
                    locator: address.to_string(),
                });
            }
            let Some(video) = self.ytdlp.try_video(address.as_str()).await? else {
                let id =
                    hashed_id("link.live", address.as_str()).ok_or_else(text::unsupported_link)?;
                return self
                    .live
                    .take(id, address.to_string(), url.host_str().unwrap_or_default())
                    .await;
            };
            let key = format!(
                "{}:{}",
                video.extractor_key.as_deref().unwrap_or_default(),
                video.id
            );
            let id = hashed_id(NAME, &key).ok_or_else(text::unsupported_link)?;
            entry_from(&video, id, address.as_str())
        })
    }

    fn playable<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Pending<'a, Result<Playable, Failure>> {
        Box::pin(async move {
            if needs_feed(entry) {
                return self.live.playable(entry, decode).await;
            }
            let url = Url::parse(&entry.locator).map_err(|_| text::item_gone())?;
            if is_media(&url) {
                let live = entry.live
                    || url.path().to_ascii_lowercase().ends_with(".m3u8")
                        && tokio::time::timeout(GROWTH_LIMIT, live(&self.http, url))
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or(false);
                let media = Media::address(entry.locator.clone());
                return Ok(entry.playable(Quality::only(media), live, None));
            }
            play(&self.ytdlp, &entry.locator, entry, decode).await
        })
    }

    fn serve<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Option<Pending<'a, Result<Stream, Failure>>> {
        if !needs_feed(entry) {
            return None;
        }
        Some(Box::pin(self.live.serve(entry, decode)))
    }
}

/// Whether an HLS address is a live stream, from its playlist (a master's first variant);
/// `None` when that can't be read.
async fn live(http: &reqwest::Client, mut url: Url) -> Option<bool> {
    for _ in 0..2 {
        let (base, text) = playlist(http, &url).await?;
        match hls::growth(&text, &base)? {
            Growth::Live => return Some(true),
            Growth::Ended => return Some(false),
            Growth::Ask(variant) => url = variant,
        }
    }
    None
}

/// A playlist's text and the address it finally came from.
async fn playlist(http: &reqwest::Client, url: &Url) -> Option<(Url, String)> {
    let mut response = http.get(url.clone()).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let base = response.url().clone();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        body.extend_from_slice(&chunk);
        if body.len() > PLAYLIST_LIMIT {
            return None;
        }
    }
    Some((base, String::from_utf8(body).ok()?))
}

/// An item for something yt-dlp looked up.
pub(crate) fn entry_from(video: &Video, id: ItemId, locator: &str) -> Result<Entry, Failure> {
    if video.is_playlist() {
        return Err(text::playlist_link());
    }
    let live = video.live() == Some(LiveStatus::IsLive);
    Ok(Entry {
        id,
        title: video.title().unwrap_or(locator).to_owned(),
        by: video.by().unwrap_or_default().to_owned(),
        picture: video.thumbnail.clone(),
        length: video.length(),
        live,
        about: if live { About::LiveNow } else { About::Nothing },
        locator: locator.to_owned(),
    })
}

/// Looks `url` up (or reuses a recent lookup) and picks what the device plays.
pub(crate) async fn play(
    ytdlp: &YtDlp,
    url: &str,
    entry: &Entry,
    decode: &Decode,
) -> Result<Playable, Failure> {
    let video = ytdlp.video(url).await?;
    if video.is_playlist() {
        return Err(text::playlist_link());
    }
    if video.live() == Some(LiveStatus::IsUpcoming) {
        return Err(text::not_started());
    }
    let live = video.live() == Some(LiveStatus::IsLive);
    let (qualities, audio_fallback) = ytdlp.media(&video, decode).await?;
    let mut playable = entry.playable(qualities, live, video.start_time);
    playable.audio_fallback = audio_fallback;
    if !live && entry.id.split().0 == super::youtube::NAME {
        playable.preview = video.preview();
        // Until a long stream's recording is ready, YouTube plays only the last four hours of it.
        // Times in the whole recording lead elsewhere there.
        if video.live() == Some(LiveStatus::PostLive)
            && video.length().is_some_and(|s| s > 4 * 3600)
        {
            playable.resume = false;
            playable.start = None;
        }
    }
    if let Some(title) = video.title() {
        title.clone_into(&mut playable.title);
    }
    if playable.by.is_empty() {
        playable.by = video.by().unwrap_or_default().to_owned();
    }
    if !live {
        playable.length = video.length().or(entry.length);
        playable.exact_duration = video.duration.filter(|d| d.is_finite() && *d > 0.0);
    }
    Ok(playable)
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex_pair = bytes
            .get(i + 1..i + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok());
        match (
            bytes[i],
            hex_pair.and_then(|pair| u8::from_str_radix(pair, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
