//! The small pictures in messages: where each one is, and preparing it for a headset.
//! Nothing is fetched until a headset asks for that picture, and nothing is kept.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::imageops::{self, FilterType as Shrink};
use image::{ExtendedColorType, ImageEncoder, ImageReader, Limits};
use reqwest::{Client, StatusCode, redirect};
use serde::Serialize;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use crate::DISPLAY_NAME;

pub(crate) const TWITCH: &str = "twitch";
pub(super) const SEVEN_TV: &str = "7tv";
pub(super) const BETTER_TTV: &str = "bttv";

/// The shape of an emote whose service doesn't tell.
const USUAL: (u32, u32) = (28, 28);
const MOST: u32 = 4096;

const CONNECT: Duration = Duration::from_secs(10);
const DOWNLOAD: Duration = Duration::from_secs(15);
/// A headset gives up a little later.
const ANSWER: Duration = Duration::from_secs(18);
const DOWNLOADS: usize = 4;

const FILE_BYTES: usize = 2 * 1024 * 1024;
const FILE_SIDE: u32 = 1024;
const DECODED_BYTES: u64 = 32 * 1024 * 1024;
/// Up to this height the services' normal size will do.
const NORMAL: u32 = 32;
/// How many times wider than high a prepared picture may be.
const WIDEST: u32 = 4;

/// A picture in a message, as the headset gets it.
#[derive(Clone, Serialize)]
pub(crate) struct Picture {
    /// The service and its id, `7tv.ID`.
    #[serde(rename = "picture")]
    key: String,
    /// The word it stands for.
    pub(super) text: String,
    w: u32,
    h: u32,
    /// Drawn over the picture before it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) over: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) moves: bool,
}

impl Picture {
    /// `None` when the id isn't one that can go into an address.
    pub(crate) fn new(
        service: &str,
        id: &str,
        text: String,
        shape: Option<(u32, u32)>,
    ) -> Option<Picture> {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        if id.is_empty() || id.len() > 80 || !id.bytes().all(plain) {
            return None;
        }
        let sides = 1..=MOST;
        let (w, h) = shape
            .filter(|(w, h)| sides.contains(w) && sides.contains(h))
            .unwrap_or(USUAL);
        Some(Picture {
            key: format!("{service}.{id}"),
            text,
            w,
            h,
            over: false,
            moves: false,
        })
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    /// The file that doesn't move, in the smallest size that is high enough.
    fn address(&self, height: u32) -> Option<String> {
        let (service, id) = self.key.split_once('.')?;
        let size = if height <= NORMAL { 1 } else { 2 };
        // 7TV and BetterTTV have a still file only for emotes that move.
        Some(match (service, self.moves) {
            (SEVEN_TV, false) => format!("https://cdn.7tv.app/emote/{id}/{size}x.webp"),
            (SEVEN_TV, true) => format!("https://cdn.7tv.app/emote/{id}/{size}x_static.webp"),
            (BETTER_TTV, false) => format!("https://cdn.betterttv.net/emote/{id}/{size}x"),
            (BETTER_TTV, true) => {
                format!("https://cdn.betterttv.net/emote/{id}/static/{size}x.webp")
            }
            (TWITCH, _) => {
                format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/static/dark/{size}.0")
            }
            _ => return None,
        })
    }
}

/// For the emote services: HTTPS only, and never on to where an answer points.
pub(super) fn client() -> Option<Client> {
    Client::builder()
        .user_agent(format!("{DISPLAY_NAME}/{}", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(redirect::Policy::none())
        .connect_timeout(CONNECT)
        .timeout(DOWNLOAD)
        .build()
        .ok()
}

/// What an address answers, if that is at most `limit` bytes.
pub(super) async fn download(
    http: &Client,
    address: &str,
    limit: usize,
) -> Option<(StatusCode, Vec<u8>)> {
    let mut response = http.get(address).send().await.ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > limit {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some((response.status(), body))
}

/// Limits what is fetched and prepared at once, for all headsets together.
pub(super) struct Pictures {
    downloads: Semaphore,
    turn: Arc<Semaphore>,
}

impl Pictures {
    pub(super) fn new() -> Pictures {
        Pictures {
            downloads: Semaphore::new(DOWNLOADS),
            turn: Arc::new(Semaphore::new(1)),
        }
    }

    /// The picture as a PNG of `height` rows. `None` when it can't be had.
    pub(super) async fn get(
        &self,
        http: &Client,
        picture: &Picture,
        height: u32,
    ) -> Option<Vec<u8>> {
        let address = picture.address(height)?;
        let prepared = async {
            let _slot = self.downloads.acquire().await.ok()?;
            let (StatusCode::OK, file) = download(http, &address, FILE_BYTES).await? else {
                return None;
            };
            let turn = self.turn.clone().acquire_owned().await.ok()?;
            let work = spawn_blocking(move || {
                let _turn = turn;
                prepare(&file, height)
            });
            work.await.ok()?
        };
        timeout(ANSWER, prepared).await.ok()?
    }
}

fn prepare(file: &[u8], height: u32) -> Option<Vec<u8>> {
    let mut reader = ImageReader::new(Cursor::new(file))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(FILE_SIDE);
    limits.max_image_height = Some(FILE_SIDE);
    limits.max_alloc = Some(DECODED_BYTES);
    reader.limits(limits);
    let mut image = reader.decode().ok()?.into_rgba8();
    // Some moving emotes start with an empty frame. The word says more than that.
    if image.pixels().all(|pixel| pixel[3] == 0) {
        return None;
    }
    let (w, h) = image.dimensions();
    let width = ((w * height + h / 2) / h).clamp(1, WIDEST * height);
    if (w, h) != (width, height) {
        // Clear pixels have a colour too, which must not bleed into the edges.
        for pixel in image.pixels_mut() {
            let [colour @ .., alpha] = &mut pixel.0;
            for c in colour {
                *c = ((u16::from(*c) * u16::from(*alpha) + 127) / 255) as u8;
            }
        }
        image = imageops::resize(&image, width, height, Shrink::Triangle);
        for pixel in image.pixels_mut() {
            let [colour @ .., alpha] = &mut pixel.0;
            let alpha = u16::from(*alpha).max(1);
            for c in colour {
                *c = ((u16::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(&image, width, height, ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}
