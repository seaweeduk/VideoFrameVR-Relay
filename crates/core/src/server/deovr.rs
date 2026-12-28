//! The directory and a video's details. Only details look up playable media.

use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::time::{Instant, sleep_until};

use super::Shared;
use crate::model::{
    Codec, Failure, ItemId, Media, Playable, Projection, Quality, Segment, Served, Shape,
    SponsorBlock, Stereo,
};
use crate::relay::Lookup;
use crate::{DISPLAY_NAME, text, time};

pub(super) async fn lists(
    State(shared): State<Arc<Shared>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if shared.device(&headers).is_none() {
        return unauthorized();
    }
    let snapshot = shared.asks.snapshot();
    let collections = uri
        .query()
        .is_some_and(|q| q.split('&').any(|p| p == "collections=1"));
    let body = serde_json::json!({
        "authorized":"1","videoframevr":{
            "revision":snapshot.catalog.revision,"name":DISPLAY_NAME,
            "sources":super::browse::sources(&snapshot.twitch.account, collections)
        }
    })
    .to_string();
    let etag = if collections {
        // The compiled directory can change without changing the lists revision.
        let mut hash = DefaultHasher::new();
        hash.write(body.as_bytes());
        format!("\"collections-{:x}\"", hash.finish())
    } else {
        format!("\"{:x}\"", snapshot.catalog.revision)
    };
    let unchanged = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|tags| {
            tags.split(',')
                .any(|tag| tag.trim().trim_start_matches("W/") == etag)
        });
    if unchanged {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            (
                header::ETAG,
                HeaderValue::from_str(&etag).unwrap_or(HeaderValue::from_static("\"\"")),
            ),
        ],
        body,
    )
        .into_response()
}

pub(super) async fn details(
    State(shared): State<Arc<Shared>>,
    Path(item): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some((mut device, token)) = shared.device(&headers) else {
        return unauthorized();
    };
    let Some(origin) = shared.origin(&headers) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(id) = ItemId::try_from(item.clone()) else {
        return json(&error(&item, "", &text::item_gone()));
    };
    let card = shared.asks.browser.get().and_then(|b| b.video(&token, &id));
    let sent = uri.query() == Some("sent=1");
    let lookup = if uri.query() == Some("fresh=1") {
        Lookup::Fresh
    } else if method == Method::GET
        && (uri.query().is_none() || sent)
        && !card.as_ref().is_some_and(|c| c.live)
        && headers
            .get_all("x-videoframevr-sponsorblock")
            .iter()
            .eq(["1"])
    {
        Lookup::WithSponsorBlock
    } else {
        Lookup::Normal
    };
    if id.split().0 == crate::source::twitch::NAME {
        device.decode.preferred_height = headers
            .get("x-videoframevr-preferred-height")
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .filter(|&h| h > 0 && device.decode.max_height.is_none_or(|max| h < max));
    }
    let answer_by = Instant::now() + Duration::from_secs(27);
    // The lookup goes on after that, so asking again is quick.
    let result = shared
        .in_time(
            Duration::from_secs(27),
            shared.asks.playable(&id, &device.decode, lookup),
        )
        .await;
    // An app that doesn't say it can wait for the preview reads it once, right away.
    if let Ok(playable) = &result
        && let Some(left) = preview_in(playable)
        && !headers
            .get("x-videoframevr-late-preview")
            .is_some_and(|value| value == "1")
    {
        let ready = Instant::now() + Duration::from_secs(left);
        sleep_until(ready.min(answer_by)).await;
    }
    // A lookup can outlive the pairing, including when refreshing an address.
    if shared.device(&headers).is_none() {
        return unauthorized();
    }
    match result {
        Ok(mut playable) => {
            if !sent {
                playable.start = None;
            }
            if let Some(card) = card {
                playable.picture = card.picture.or(playable.picture);
                if !card.by.is_empty() {
                    playable.by = card.by;
                }
                if playable.live || playable.title.is_empty() {
                    playable.title = card.title;
                }
            }
            json(&write_details(
                &playable,
                &origin,
                (!shared.lan).then_some(token.as_str()),
            ))
        }
        Err(failure) => {
            shared.headsets.unplayable(&device.id, &id, &failure);
            let snapshot = shared.asks.snapshot();
            let title = snapshot
                .catalog
                .lists
                .iter()
                .flat_map(|list| &list.items)
                .find(|i| i.id == id)
                .map_or("", |i| i.title.as_str());
            json(&error(
                id.as_str(),
                card.as_ref().map_or(title, |c| c.title.as_str()),
                &failure,
            ))
        }
    }
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"authorized":"-1"}"#,
    )
        .into_response()
}

fn json(value: &impl Serialize) -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        serde_json::to_vec(value).unwrap_or_default(),
    )
        .into_response()
}

#[derive(Serialize)]
struct Details<'a> {
    authorized: u8,
    id: &'a str,
    title: &'a str,
    #[serde(rename = "videoLength")]
    video_length: u32,
    #[serde(rename = "thumbnailUrl")]
    thumbnail_url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    encodings: Vec<Encoding<'a>>,
    videoframevr: DetailsExtra<'a>,
}

#[derive(Serialize)]
struct Encoding<'a> {
    name: &'static str,
    #[serde(rename = "videoSources")]
    video_sources: Vec<VideoSource<'a>>,
}

#[derive(Serialize)]
struct VideoSource<'a> {
    resolution: u32,
    url: String,
    #[serde(skip_serializing_if = "SourceExtra::is_empty")]
    videoframevr: SourceExtra<'a>,
}

#[derive(Serialize)]
struct SourceExtra<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    fps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sound: Option<&'a str>,
    #[serde(rename = "requestBytes", skip_serializing_if = "Option::is_none")]
    request_bytes: Option<u64>,
    #[serde(rename = "screenType", skip_serializing_if = "Option::is_none")]
    screen_type: Option<&'static str>,
    #[serde(rename = "stereoMode", skip_serializing_if = "Option::is_none")]
    stereo_mode: Option<&'static str>,
}

impl SourceExtra<'_> {
    fn is_empty(&self) -> bool {
        self.fps.is_none()
            && self.sound.is_none()
            && self.request_bytes.is_none()
            && self.screen_type.is_none()
    }
}

/// DeoVR's words for a shape, and ours for YouTube's cubemap, which DeoVR has none for.
fn shape_words(shape: Shape) -> (&'static str, &'static str) {
    let screen = match shape.projection {
        Projection::Flat => "flat",
        Projection::Dome => "dome",
        Projection::Sphere => "sphere",
        Projection::Cubemap => "eac",
    };
    let stereo = match shape.stereo {
        Stereo::Mono => "off",
        Stereo::SideBySide => "sbs",
        Stereo::TopBottom => "tb",
    };
    (screen, stereo)
}

#[derive(Serialize)]
struct DetailsExtra<'a> {
    #[serde(rename = "audioFallback", skip_serializing_if = "std::ops::Not::not")]
    audio_fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview: Option<&'a str>,
    #[serde(rename = "previewIn", skip_serializing_if = "Option::is_none")]
    preview_in: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat: Option<u8>,
    live: bool,
    by: &'a str,
    key: &'a str,
    resume: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    start: Option<f64>,
    #[serde(skip_serializing_if = "<[Segment]>::is_empty")]
    segments: &'a [Segment],
    #[serde(skip_serializing_if = "Option::is_none")]
    sponsorblock: Option<&'a SponsorBlock>,
}

/// Seconds until the preview can be read, if it can't be yet.
fn preview_in(playable: &Playable) -> Option<u64> {
    let at = playable.preview.as_ref()?.available_at?;
    u64::try_from(at.ceil() as i64 - time::now())
        .ok()
        .filter(|&left| left > 0)
}

fn write_details<'a>(playable: &'a Playable, origin: &str, launch: Option<&str>) -> Details<'a> {
    let key = playable.key.as_str();
    // Where the device gets a quality, and what it must know beyond the address.
    let source = |quality: &'a Quality| -> (String, SourceExtra<'a>) {
        let (screen_type, stereo_mode) = quality.shape.map(shape_words).unzip();
        let mut extra = SourceExtra {
            fps: quality.fps,
            sound: None,
            request_bytes: None,
            screen_type,
            stereo_mode,
        };
        let url = match &quality.media {
            Media::Address {
                url,
                sound,
                request_bytes,
            } => {
                extra.sound = sound.as_deref();
                extra.request_bytes = *request_bytes;
                url.clone()
            }
            Media::Served(what) => {
                let (name, within) = match what {
                    Served::File { name } => (segment(name), None),
                    Served::Playlist { .. } => ("master.m3u8".into(), None),
                    Served::PlaylistAt { height } => ("master.m3u8".into(), Some(*height)),
                    Served::Feed { within } => ("live".into(), *within),
                };
                let mut url = format!("{origin}/media/{key}/{name}");
                if let Some(token) = launch {
                    url.push_str(&format!("?t={token}"));
                }
                if let Some(lines) = within {
                    url.push(if launch.is_some() { '&' } else { '?' });
                    url.push_str(&format!("h={lines}"));
                }
                url
            }
        };
        (url, extra)
    };
    let mut path = None;
    let mut encodings: Vec<Encoding<'a>> = Vec::new();
    match playable.qualities.as_slice() {
        // One quality that is only an address: DeoVR's `path`.
        [only]
            if only.shape.is_none()
                && !matches!(
                    &only.media,
                    Media::Address { sound: Some(_), .. }
                        | Media::Address {
                            request_bytes: Some(_),
                            ..
                        }
                ) =>
        {
            path = Some(source(only).0);
        }
        // Grouped by codec, each group in the order given: best first.
        qualities => {
            for quality in qualities {
                let name = quality.codec.map_or("", codec_name);
                let (url, videoframevr) = source(quality);
                let source = VideoSource {
                    resolution: quality.height.unwrap_or(0),
                    url,
                    videoframevr,
                };
                match encodings.iter_mut().find(|e| e.name == name) {
                    Some(encoding) => encoding.video_sources.push(source),
                    None => encodings.push(Encoding {
                        name,
                        video_sources: vec![source],
                    }),
                }
            }
        }
    }
    Details {
        authorized: 1,
        id: key,
        title: &playable.title,
        video_length: if playable.live {
            0
        } else {
            playable.length.unwrap_or(0)
        },
        thumbnail_url: playable.picture.as_deref().unwrap_or_default(),
        path,
        encodings,
        videoframevr: DetailsExtra {
            audio_fallback: playable.audio_fallback,
            preview: playable.preview.as_ref().map(|p| p.url.as_str()),
            preview_in: preview_in(playable),
            chat: playable.chat.then_some(1),
            live: playable.live,
            by: &playable.by,
            key,
            resume: playable.resume,
            start: playable.start,
            segments: &playable.segments,
            sponsorblock: playable.sponsorblock.as_ref(),
        },
    }
}

/// The details of a video that cannot be found or played: the reason is the protocol's
/// code, which [`crate::Reason`] spells. The key is the item's id, as in playable details.
fn error<'a>(id: &'a str, title: &'a str, failure: &'a Failure) -> serde_json::Value {
    serde_json::json!({
        "authorized": 1,
        "id": id,
        "title": title,
        "videoframevr": { "key": id, "error": failure },
    })
}

/// DeoVR's encoding names: HEVC is `h265` here, unlike in `hello`.
fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "h264",
        Codec::Hevc => "h265",
        Codec::Vp9 => "vp9",
        Codec::Av1 => "av1",
    }
}

/// A file name as one segment of an address.
fn segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    if out.is_empty() || out == "." || out == ".." {
        "file".into()
    } else {
        out
    }
}
