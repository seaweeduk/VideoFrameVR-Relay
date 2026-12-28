//! Words that stand for pictures: the emotes of 7TV and BetterTTV, those that work
//! everywhere and those of one channel.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use reqwest::{Client, StatusCode};
use serde::Deserialize;
use tokio::task::spawn_blocking;
use tokio::time::sleep;

use super::pictures::{BETTER_TTV, Picture, SEVEN_TV, download};
use super::{Part, TEXT_CHARS, clean, lock};
use crate::log;

const PARTS: usize = 100;
/// Also bounds what reading a list takes: its entries are a few times larger in memory.
const LIST_BYTES: usize = 8 * 1024 * 1024;
const LIST_EMOTES: usize = 3_000;
const FIRST_RETRY: Duration = Duration::from_secs(60);
const LAST_RETRY: Duration = Duration::from_secs(60 * 60);

type List = HashMap<String, Picture>;
type Read = fn(&[u8]) -> serde_json::Result<List>;

/// The lists by word, the one that counts first in front.
#[derive(Default)]
pub(super) struct Emotes([List; 4]);

impl Emotes {
    /// Cleans and limits a message's parts, and puts pictures in for the words that have one.
    pub(super) fn parts(&self, read: Vec<Part>) -> Vec<Part> {
        let mut parts = Vec::new();
        let mut room = TEXT_CHARS;
        let mut cleaned = |text: &str| {
            let text = clean(text, room);
            room -= text.chars().count();
            text
        };
        for part in read {
            match part {
                Part::Text(text) => {
                    for (i, word) in cleaned(&text).split(' ').enumerate() {
                        if i > 0 {
                            add_text(&mut parts, " ");
                        }
                        match self.0.iter().find_map(|list| list.get(word)) {
                            Some(picture) => add_picture(&mut parts, picture.clone()),
                            None => add_text(&mut parts, word),
                        }
                    }
                }
                Part::Picture(mut picture) => {
                    picture.text = cleaned(&picture.text);
                    if !picture.text.is_empty() {
                        add_picture(&mut parts, picture);
                    }
                }
            }
        }
        if let Some(Part::Text(last)) = parts.last_mut() {
            last.truncate(last.trim_end().len());
            if last.is_empty() {
                parts.pop();
            }
        }
        parts
    }
}

fn add_text(parts: &mut Vec<Part>, text: &str) {
    match parts.last_mut() {
        Some(Part::Text(last)) => last.push_str(text),
        // A message doesn't start with a space.
        None if text == " " => {}
        _ if text.is_empty() => {}
        _ => parts.push(Part::Text(text.into())),
    }
}

/// Once there are too many parts, the rest of the message is text.
fn add_picture(parts: &mut Vec<Part>, mut picture: Picture) {
    if parts.len() >= PARTS - 1 {
        return add_text(parts, &picture.text);
    }
    if picture.over {
        // The two are neighbours. The space between their words goes into the second one's text,
        // for an app that shows words.
        if matches!(&parts[..], [.., Part::Picture(_), Part::Text(t)] if t.trim().is_empty())
            && let Some(Part::Text(space)) = parts.pop()
        {
            picture.text.insert_str(0, &space);
        }
        picture.over = matches!(parts.last(), Some(Part::Picture(_)));
    }
    parts.push(Part::Picture(picture));
}

/// Fetches the lists for a room, `twitch/ID`, each until it has been had.
pub(super) async fn fetch(http: &Client, room: &str, emotes: &Mutex<Emotes>) {
    let get = |place, address, read: Read| keep(http, emotes, place, address, read);
    tokio::join!(
        get(0, format!("https://7tv.io/v3/users/{room}"), seven_tv_room),
        get(
            1,
            format!("https://api.betterttv.net/3/cached/users/{room}"),
            better_ttv_room,
        ),
        get(
            2,
            "https://7tv.io/v3/emote-sets/global".into(),
            seven_tv_everywhere,
        ),
        get(
            3,
            "https://api.betterttv.net/3/cached/emotes/global".into(),
            better_ttv_everywhere,
        ),
    );
}

async fn keep(http: &Client, emotes: &Mutex<Emotes>, place: usize, address: String, read: Read) {
    let mut retry = FIRST_RETRY;
    loop {
        let list = match download(http, &address, LIST_BYTES).await {
            // The service doesn't know the channel.
            Some((StatusCode::NOT_FOUND, _)) => return,
            Some((StatusCode::OK, body)) => {
                let list = spawn_blocking(move || read(&body)).await;
                list.ok().and_then(Result::ok)
            }
            _ => None,
        };
        if let Some(list) = list {
            lock(emotes).0[place] = list;
            return;
        }
        log::info(format_args!("no emotes from {address}"));
        sleep(retry).await;
        retry = LAST_RETRY.min(retry * 2);
    }
}

fn seven_tv_room(body: &[u8]) -> serde_json::Result<List> {
    let user: SevenTvUser = serde_json::from_slice(body)?;
    Ok(seven_tv(user.emote_set.unwrap_or_default()))
}

fn seven_tv_everywhere(body: &[u8]) -> serde_json::Result<List> {
    Ok(seven_tv(serde_json::from_slice(body)?))
}

fn seven_tv(set: SevenTvSet) -> List {
    let emotes = set.emotes.into_iter().take(LIST_EMOTES);
    let picture = |emote: SevenTvEmote| {
        let mut files = emote.data.host.files.iter();
        let shape = files
            .find(|file| file.name == "2x.webp")
            .map(|file| (file.width, file.height));
        let mut picture = Picture::new(SEVEN_TV, &emote.data.id, emote.name.clone(), shape)?;
        picture.over = emote.flags & 1 != 0;
        picture.moves = emote.data.animated;
        Some((emote.name, picture))
    };
    emotes.filter_map(picture).collect()
}

fn better_ttv_room(body: &[u8]) -> serde_json::Result<List> {
    let mut room: BetterTtvRoom = serde_json::from_slice(body)?;
    room.channel_emotes.append(&mut room.shared_emotes);
    Ok(better_ttv(room.channel_emotes))
}

fn better_ttv_everywhere(body: &[u8]) -> serde_json::Result<List> {
    Ok(better_ttv(serde_json::from_slice(body)?))
}

fn better_ttv(emotes: Vec<BetterTtvEmote>) -> List {
    let emotes = emotes.into_iter().filter(|emote| !emote.modifier);
    let picture = |emote: BetterTtvEmote| {
        let shape = emote.width.zip(emote.height);
        let mut picture = Picture::new(BETTER_TTV, &emote.id, emote.code.clone(), shape)?;
        picture.moves = emote.animated;
        Some((emote.code, picture))
    };
    emotes.take(LIST_EMOTES).filter_map(picture).collect()
}

#[derive(Deserialize)]
struct SevenTvUser {
    emote_set: Option<SevenTvSet>,
}

#[derive(Default, Deserialize)]
struct SevenTvSet {
    #[serde(default)]
    emotes: Vec<SevenTvEmote>,
}

#[derive(Deserialize)]
struct SevenTvEmote {
    name: String,
    #[serde(default)]
    flags: u32,
    data: SevenTvData,
}

#[derive(Deserialize)]
struct SevenTvData {
    /// Not the id beside `name`, which stays the old one when an emote is merged into another.
    id: String,
    animated: bool,
    host: SevenTvHost,
}

#[derive(Deserialize)]
struct SevenTvHost {
    files: Vec<SevenTvFile>,
}

#[derive(Deserialize)]
struct SevenTvFile {
    name: String,
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BetterTtvRoom {
    channel_emotes: Vec<BetterTtvEmote>,
    shared_emotes: Vec<BetterTtvEmote>,
}

#[derive(Deserialize)]
struct BetterTtvEmote {
    id: String,
    code: String,
    animated: bool,
    /// Changes the emote after it, and is no picture itself.
    #[serde(default)]
    modifier: bool,
    width: Option<u32>,
    height: Option<u32>,
}
