//! Reading a list of YouTube channels from a file the user exported: Google Takeout's
//! `subscriptions.csv` (headers in the user's language, columns in a fixed order), OPML in its
//! several shapes, or JSON (old Takeout exports and other players' exports).

use std::io::{Cursor, Read};

use reqwest::Url;
use serde_json::Value;
use zip::unstable::read::ZipIterable;

use super::membership::MAX_CHANNELS;
use crate::{Failure, text};

pub(crate) const IMPORT_LIMIT: usize = 16 * 1024 * 1024;

/// A channel named in an import file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Imported {
    pub(crate) channel: Named,
    pub(crate) title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Named {
    Id(String),
    /// A legacy `/user/NAME`, to be looked up.
    User(String),
    /// A channel address in another form (`/@handle`, `/c/…`), to be looked up.
    Link(String),
}

/// What a file named: its channels, and how many addresses of other sites it also held.
#[derive(Debug, Default)]
pub(crate) struct Parsed {
    pub(crate) channels: Vec<Imported>,
    pub(crate) elsewhere: usize,
    pub(crate) duplicates: usize,
}

/// Count the directory before reading it. Never decompress another member, even
/// if its contents look like a list of channel ids.
fn takeout(bytes: &[u8]) -> Result<Vec<u8>, Failure> {
    let invalid = |_| text::zip_invalid();
    let mut archive = ZipIterable::try_new(Cursor::new(bytes), Default::default())
        .map_err(invalid)?
        .enforce_header_consistency(true);
    if archive.len() > 4096 {
        return Err(text::zip_too_many());
    }
    let mut candidate = None;
    for entry in archive.files().map_err(invalid)? {
        let entry = entry.map_err(invalid)?;
        let name = entry.name().map_err(invalid)?;
        if !name
            .rsplit(['/', '\\'])
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("subscriptions.csv"))
        {
            continue;
        }
        if !entry.is_file() || entry.enclosed_name().is_none() {
            return Err(text::zip_invalid());
        }
        if candidate.replace(entry).is_some() {
            return Err(text::zip_ambiguous());
        }
    }
    let entry = candidate.ok_or_else(text::zip_missing)?;
    let size = entry.size();
    if size > IMPORT_LIMIT as u64 {
        return Err(text::import_too_big());
    }
    let mut cursor = Cursor::new(bytes);
    let file = entry
        .with_reader(&mut cursor, Default::default())
        .map_err(invalid)?;
    let mut csv = Vec::new();
    file.take(IMPORT_LIMIT as u64 + 1)
        .read_to_end(&mut csv)
        .map_err(|_| text::zip_invalid())?;
    if csv.len() as u64 != size {
        return Err(text::zip_invalid());
    }
    Ok(csv)
}

pub(crate) async fn parse(bytes: Vec<u8>, zip: bool) -> Result<Parsed, Failure> {
    tokio::task::spawn_blocking(move || {
        if bytes.len() > IMPORT_LIMIT {
            return Err(text::import_too_big());
        }
        if zip || bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06") {
            parse_list(&takeout(&bytes)?, true)
        } else {
            parse_list(&bytes, false)
        }
    })
    .await
    .map_err(|_| text::import_unreadable())?
}

fn parse_list(bytes: &[u8], csv: bool) -> Result<Parsed, Failure> {
    let text = decode(bytes);
    if text.len() > IMPORT_LIMIT {
        return Err(text::import_too_big());
    }
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let mut parsed = Parsed::default();
    if !csv && text.starts_with('<') {
        from_opml(text, &mut parsed);
    } else if !csv && (text.starts_with('[') || text.starts_with('{')) {
        from_json(text, &mut parsed);
    } else {
        from_csv(text, &mut parsed)?;
    }
    let count = parsed.channels.len();
    if count > MAX_CHANNELS {
        return Err(text::import_too_many());
    }
    let mut seen = std::collections::HashSet::new();
    parsed
        .channels
        .retain(|imported| seen.insert(imported.channel.clone()));
    parsed.duplicates = count - parsed.channels.len();
    if parsed.channels.is_empty() {
        Err(text::import_no_channels())
    } else {
        Ok(parsed)
    }
}

/// UTF-8, or UTF-16 when the file starts with its byte-order mark.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], little: bool| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if little {
                    u16::from_le_bytes(*pair)
                } else {
                    u16::from_be_bytes(*pair)
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, true),
        [0xfe, 0xff, rest @ ..] => utf16(rest, false),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

pub(crate) fn is_channel_id(text: &str) -> bool {
    text.len() == 24
        && text.starts_with("UC")
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What an address says about a YouTube channel.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Linked {
    /// A YouTube address naming a channel, or to be looked up for one.
    Channel(Named),
    /// A web address on another site.
    Elsewhere,
    /// Not a web address, or a YouTube address that names no channel.
    Nothing,
}

/// The channel a YouTube address names: `/channel/UC…`, `?channel_id=UC…`, `/user/NAME`,
/// `?user=NAME`, or another YouTube address to look up (`/@handle`, `/c/…`, a video). The
/// host is checked before anything else is read.
pub(crate) fn named_by_link(link: &str) -> Linked {
    let Ok(url) = Url::parse(link.trim()) else {
        return Linked::Nothing;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Linked::Nothing;
    }
    if !url.host_str().is_some_and(is_youtube_host) {
        return Linked::Elsewhere;
    }
    let query = |key: &str| {
        url.query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    };
    let mut segments = url.path_segments().into_iter().flatten();
    let first = segments.next().unwrap_or_default();
    let second = segments.next().unwrap_or_default().to_owned();
    let id = match first {
        "channel" => Some(second.clone()),
        _ => query("channel_id"),
    };
    if let Some(id) = id {
        return if is_channel_id(&id) {
            Linked::Channel(Named::Id(id))
        } else {
            Linked::Nothing
        };
    }
    let user = match first {
        "user" => Some(second),
        _ => query("user"),
    };
    match user {
        Some(user) if !user.is_empty() => Linked::Channel(Named::User(user)),
        Some(_) => Linked::Nothing,
        None => Linked::Channel(Named::Link(url.into())),
    }
}

fn is_youtube_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtu.be"
}

fn from_csv(text: &str, parsed: &mut Parsed) -> Result<(), Failure> {
    csv_rows(text, |row| {
        if parsed.channels.len() > MAX_CHANNELS {
            return;
        }
        let field = |i: usize| row.get(i).map(|f| f.trim()).filter(|f| !f.is_empty());
        let channel = match field(0) {
            Some(id) if is_channel_id(id) => Named::Id(id.to_owned()),
            // A header row in any language, or a row without an id: try its address.
            _ => match field(1).map(named_by_link) {
                Some(Linked::Channel(Named::Id(id))) => Named::Id(id),
                Some(Linked::Elsewhere) => {
                    parsed.elsewhere += 1;
                    return;
                }
                _ => return,
            },
        };
        parsed.channels.push(Imported {
            channel,
            title: field(2).map(str::to_owned),
        });
    })
}

/// Only retain the first three fields of one row. Quoted fields may hold
/// commas, doubled quotes and line breaks.
fn csv_rows(text: &str, mut visit: impl FnMut(&[String])) -> Result<(), Failure> {
    let mut row = [String::new(), String::new(), String::new()];
    let mut column = 0;
    let mut quoted = false;
    let mut chars = text.chars().chain(['\n']).peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                if let Some(field) = row.get_mut(column) {
                    field.push('"');
                }
            }
            ('"', true) => quoted = false,
            ('"', false) if row.get(column).is_none_or(String::is_empty) => quoted = true,
            (',', false) => column += 1,
            ('\r', false) => {}
            ('\n', false) => {
                visit(&row);
                row.iter_mut().for_each(String::clear);
                column = 0;
            }
            (c, _) => {
                if let Some(field) = row.get_mut(column) {
                    field.push(c);
                }
            }
        }
    }
    if quoted {
        return Err(text::import_unreadable());
    }
    Ok(())
}

fn from_opml(text: &str, parsed: &mut Parsed) {
    let _ = crate::xml::walk(text, |node| {
        if parsed.channels.len() <= MAX_CHANNELS
            && let crate::xml::Node::Open {
                name: "outline",
                attrs,
            } = node
        {
            let links: Vec<Linked> = ["xmlUrl", "htmlUrl", "url"]
                .iter()
                .filter_map(|key| crate::xml::attr(attrs, key))
                .map(named_by_link)
                .collect();
            let named = links.iter().find_map(|linked| match linked {
                Linked::Channel(named) => Some(named.clone()),
                _ => None,
            });
            if named.is_none() && links.contains(&Linked::Elsewhere) {
                parsed.elsewhere += 1;
            }
            if let Some(channel) = named {
                let title = ["title", "text"]
                    .iter()
                    .filter_map(|key| crate::xml::attr(attrs, key))
                    .find(|t| !t.trim().is_empty())
                    .map(|t| t.trim().to_owned());
                parsed.channels.push(Imported { channel, title });
            }
        }
    });
}

/// Any JSON (or JSON lines) whose objects name channels: Takeout's
/// `snippet.resourceId.channelId`, or a channel `id` (FreeTube) or channel `url` (NewPipe)
/// beside a `title` or `name`. A `channel_id` key is left alone: videos carry one too.
fn from_json(text: &str, parsed: &mut Parsed) {
    if let Ok(value) = serde_json::from_str(text) {
        collect_json(&value, parsed);
    } else {
        for value in text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
        {
            collect_json(&value, parsed);
        }
    }
}

fn collect_json(value: &Value, parsed: &mut Parsed) {
    if parsed.channels.len() > MAX_CHANNELS {
        return;
    }
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_json(item, parsed)),
        Value::Object(object) => {
            let text = |key: &str| object.get(key).and_then(Value::as_str);
            let snippet = object.get("snippet");
            let linked = text("url").map(named_by_link);
            let id = snippet
                .and_then(|s| s.get("resourceId")?.get("channelId")?.as_str())
                .or_else(|| text("id"))
                .filter(|id| is_channel_id(id))
                .map(|id| Named::Id(id.to_owned()))
                .or_else(|| match &linked {
                    Some(Linked::Channel(Named::Id(id))) => Some(Named::Id(id.clone())),
                    _ => None,
                });
            match id {
                Some(channel) => {
                    let title = snippet
                        .and_then(|s| s.get("title")?.as_str())
                        .or_else(|| text("title"))
                        .or_else(|| text("name"))
                        .map(str::to_owned);
                    parsed.channels.push(Imported { channel, title });
                }
                None if linked == Some(Linked::Elsewhere) => parsed.elsewhere += 1,
                None => object.values().for_each(|v| collect_json(v, parsed)),
            }
        }
        _ => {}
    }
}
