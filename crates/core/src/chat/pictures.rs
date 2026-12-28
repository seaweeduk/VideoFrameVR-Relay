//! The small pictures in messages: where each one is, and preparing it for a headset.
//! Nothing is fetched until a headset asks for that picture, and only moving ones are kept, as long
//! as their chat is open.

use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;
use std::{iter, thread};

use image::codecs::gif::GifDecoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPDecoder;
use image::imageops::{self, FilterType as Shrink};
use image::{AnimationDecoder, ExtendedColorType, ImageDecoder, ImageEncoder, ImageReader};
use image::{Limits, RgbaImage};
use reqwest::{Client, StatusCode, redirect};
use serde::Serialize;
use tokio::sync::{Mutex, Semaphore, oneshot};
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
const GIF: &[u8] = b"GIF";
/// Up to this height the services' normal size will do.
const NORMAL: u32 = 32;
/// How many times wider than high a prepared picture may be.
const WIDEST: u32 = 4;

/// A loop is cut after this many milliseconds.
const LONGEST_LOOP: u32 = 6000;
/// ... and after this many pixels, which no usual emote reaches: what decoding may cost.
const MOVING_PIXELS: u32 = 16 * 1024 * 1024;
/// No more than 15 steps a second.
const SHORTEST_STEP: u32 = 66;
const LONGEST_STEP: u32 = 100;
/// All frames of a prepared picture, unpacked. Packed they are never much larger, and a headset
/// takes 4 MiB.
const STACK_BYTES: u32 = 4_000_000;
const KEPT_BYTES: usize = 8 * 1024 * 1024;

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

    /// The file that moves or its first frame, in the smallest size that is high enough.
    fn address(&self, height: u32, still: bool) -> Option<String> {
        let (service, id) = self.key.split_once('.')?;
        let size = if height <= NORMAL { 1 } else { 2 };
        // 7TV and BetterTTV have a still file only for emotes that move.
        Some(match (service, still && self.moves) {
            (SEVEN_TV, false) => format!("https://cdn.7tv.app/emote/{id}/{size}x.webp"),
            (SEVEN_TV, true) => format!("https://cdn.7tv.app/emote/{id}/{size}x_static.webp"),
            (BETTER_TTV, false) => format!("https://cdn.betterttv.net/emote/{id}/{size}x"),
            (BETTER_TTV, true) => {
                format!("https://cdn.betterttv.net/emote/{id}/static/{size}x.webp")
            }
            (TWITCH, _) => {
                let form = if still { "static" } else { "default" };
                format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/{form}/dark/{size}.0")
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

/// A picture as a headset gets it.
#[derive(Clone)]
pub(crate) struct Prepared {
    /// Every frame, each below the one before it.
    pub(crate) png: Vec<u8>,
    pub(crate) frames: u32,
    /// How long each frame shows, in milliseconds.
    pub(crate) step: u32,
}

/// The finished moving pictures of one chat, by key, height and frames, the oldest first.
#[derive(Default)]
pub(super) struct Finished(VecDeque<((String, u32, u32), Prepared)>);

impl Finished {
    fn add(&mut self, asked: (String, u32, u32), prepared: Prepared) {
        self.0.push_back((asked, prepared));
        let bytes = |kept: &Finished| kept.0.iter().map(|(_, p)| p.png.len()).sum::<usize>();
        while bytes(self) > KEPT_BYTES {
            self.0.pop_front();
        }
    }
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

    /// The picture with `height` rows and at most `frames` frames. `None` when it can't be had.
    pub(super) async fn get(
        &self,
        http: &Client,
        kept: &Arc<Mutex<Finished>>,
        picture: &Picture,
        height: u32,
        frames: u32,
    ) -> Option<Prepared> {
        let prepared = async {
            if frames == 1 || !picture.moves {
                let file = self.file(http, picture.address(height, true)?).await?;
                let turn = self.turn.clone().acquire_owned().await.ok()?;
                let work = spawn_blocking(move || {
                    let _turn = turn;
                    still(&file, height)
                });
                let still = work.await.ok()?;
                // Some moving emotes start with an empty frame, which is all their still file has.
                if still.is_some() || !picture.moves {
                    return still;
                }
            }
            self.moving(http, kept, picture, height, frames).await
        };
        timeout(ANSWER, prepared).await.ok()?
    }

    /// Prepares each picture only once: whoever asks for the same meanwhile waits for it, and it
    /// is finished and kept even if nobody does.
    async fn moving(
        &self,
        http: &Client,
        kept: &Arc<Mutex<Finished>>,
        picture: &Picture,
        height: u32,
        frames: u32,
    ) -> Option<Prepared> {
        let mut kept = kept.clone().lock_owned().await;
        let asked = (picture.key.clone(), height, frames);
        if let Some((_, prepared)) = kept.0.iter().find(|(kept, _)| *kept == asked) {
            return Some(prepared.clone());
        }
        let file = self.file(http, picture.address(height, false)?).await?;
        let turn = self.turn.clone().acquire_owned().await.ok()?;
        let (done, prepared) = oneshot::channel();
        let work = move || {
            let _turn = turn;
            // The video comes first. On Linux this counts for the calling thread alone, and can't
            // be taken back: hence a thread for each picture.
            #[cfg(target_os = "linux")]
            let _ = rustix::process::nice(10);
            let prepared = moving(&file, height, frames);
            if let Some(prepared) = &prepared {
                kept.add(asked, prepared.clone());
            }
            let _ = done.send(prepared);
        };
        thread::Builder::new()
            .name("emote".into())
            .spawn(work)
            .ok()?;
        prepared.await.ok()?
    }

    async fn file(&self, http: &Client, address: String) -> Option<Vec<u8>> {
        let _slot = self.downloads.acquire().await.ok()?;
        match download(http, &address, FILE_BYTES).await? {
            (StatusCode::OK, file) if honest(&file) => Some(file),
            _ => None,
        }
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(FILE_SIDE);
    limits.max_image_height = Some(FILE_SIDE);
    limits.max_alloc = Some(DECODED_BYTES);
    limits
}

fn still(file: &[u8], height: u32) -> Option<Prepared> {
    let mut reader = ImageReader::new(Cursor::new(file))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits());
    one(reader.decode().ok()?.into_rgba8(), height)
}

/// A picture of one frame. `None` when there is nothing to see in it.
fn one(image: RgbaImage, height: u32) -> Option<Prepared> {
    if image.pixels().all(|pixel| pixel[3] == 0) {
        return None;
    }
    let width = width(image.dimensions(), height);
    Some(Prepared {
        png: png(&shrink(image, width, height), width, height)?,
        frames: 1,
        step: 0,
    })
}

/// A moving picture in even steps. With `frames` 1 it is the first frame that isn't empty.
fn moving(file: &[u8], height: u32, frames: u32) -> Option<Prepared> {
    let delays = delays(file);
    if delays.len() < 2 {
        return still(file, height);
    }
    let (size, decoder) = if file.starts_with(GIF) {
        let mut gif = GifDecoder::new(Cursor::new(file)).ok()?;
        gif.set_limits(limits()).ok()?;
        (gif.dimensions(), gif.into_frames())
    } else {
        let mut webp = WebPDecoder::new(Cursor::new(file)).ok()?;
        webp.set_limits(limits()).ok()?;
        (webp.dimensions(), webp.into_frames())
    };
    let mut decoded = decoder
        .map_while(|frame| Some(frame.ok()?.into_buffer()))
        .zip(&delays);
    if frames == 1 {
        return decoded.find_map(|(image, _)| one(image, height));
    }

    let length = delays.iter().sum::<u32>().min(LONGEST_LOOP);
    let width = width(size, height);
    let most = frames.min(STACK_BYTES / (width * height * 4));
    let count = (length / SHORTEST_STEP).clamp(1, most);
    let step = length.div_ceil(count).min(LONGEST_STEP);
    let mut stack = Vec::with_capacity((width * height * 4 * count) as usize);
    let mut done = 0;
    let mut end = 0;
    while done < count
        && let Some((image, delay)) = decoded.next()
    {
        end += delay;
        // How many steps begin before this frame ends.
        let due = end.div_ceil(step).min(count);
        if due > done {
            let image = shrink(image, width, height);
            (done..due).for_each(|_| stack.extend_from_slice(&image));
            done = due;
        }
    }
    Some(Prepared {
        png: png(&stack, width, height * done)?,
        frames: done,
        step,
    })
}

/// How long each frame of a moving picture shows, in milliseconds, up to where its loop is cut.
/// Nothing is decoded for it.
fn delays(file: &[u8]) -> Vec<u32> {
    let frames = if file.starts_with(GIF) {
        gif_frames(file)
    } else {
        webp_frames(file)
    };
    let mut length = 0;
    let mut pixels = MOVING_PIXELS;
    let kept = frames.unwrap_or_default().into_iter().map_while(|frame| {
        let (delay, size) = frame;
        pixels = pixels.checked_sub(size)?;
        // As browsers do.
        let delay = if delay <= 10 { 100 } else { delay };
        let kept = (length < LONGEST_LOOP).then_some(delay);
        length += delay;
        kept
    });
    kept.collect()
}

/// Each frame's delay and pixels.
fn gif_frames(file: &[u8]) -> Option<Vec<(u32, u32)>> {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    let mut gif = options.read_info(file).ok()?;
    let screen = u32::from(gif.width()) * u32::from(gif.height());
    let mut frames = Vec::new();
    while let Ok(Some(frame)) = gif.next_frame_info() {
        // It may be larger than the screen.
        let size = u32::from(frame.width) * u32::from(frame.height);
        frames.push((u32::from(frame.delay) * 10, size.max(screen)));
    }
    Some(frames)
}

/// Each frame's delay and pixels.
fn webp_frames(file: &[u8]) -> Option<Vec<(u32, u32)>> {
    let number = |bytes: &[u8], at: usize| {
        let bytes = bytes.get(at..at + 3)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]))
    };
    let mut chunks = chunks(file.get(12..)?);
    let (_, canvas) = chunks.next()?;
    let size = (number(canvas, 4)? + 1).saturating_mul(number(canvas, 7)? + 1);
    let frames = chunks.filter(|(name, _)| *name == b"ANMF");
    frames
        .map(|(_, frame)| Some((number(frame, 12)?, size)))
        .collect()
}

/// The names and contents of a WebP's chunks.
fn chunks(mut file: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    iter::from_fn(move || {
        let (name, rest) = file.split_at_checked(4)?;
        let (size, rest) = rest.split_first_chunk()?;
        let size = u32::from_le_bytes(*size) as usize;
        file = rest.get(size + size % 2..).unwrap_or_default();
        Some((name, &rest[..size.min(rest.len())]))
    })
}

/// Whether no VP8 frame inside a WebP is larger than a file may be. The decoder makes room for
/// what the frame says before it compares that with the size of the whole.
fn honest(file: &[u8]) -> bool {
    // Known by its start code, since the decoder doesn't always look at the chunk's name.
    let fits = |data: &[u8]| {
        let side = |at| match data.get(at..at + 2) {
            Some(side) => u32::from_le_bytes([side[0], side[1] & 0x3f, 0, 0]),
            None => 0,
        };
        data.get(3..6) != Some(&[0x9d, 0x01, 0x2a]) || side(6).max(side(8)) <= FILE_SIDE
    };
    !file.starts_with(b"RIFF")
        || chunks(&file[12.min(file.len())..]).all(|(name, data)| match data.get(16..) {
            // After one of odd length the decoder goes on a byte earlier than `chunks`.
            Some(frame) if name == b"ANMF" => {
                data.len() % 2 == 0 && chunks(frame).all(|(_, data)| fits(data))
            }
            _ => fits(data),
        })
}

fn width((w, h): (u32, u32), height: u32) -> u32 {
    ((w * height + h / 2) / h).clamp(1, WIDEST * height)
}

fn shrink(mut image: RgbaImage, width: u32, height: u32) -> RgbaImage {
    if image.dimensions() == (width, height) {
        return image;
    }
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
    image
}

fn png(pixels: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Adaptive)
        .write_image(pixels, width, height, ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}
