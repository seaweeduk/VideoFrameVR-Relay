//! Cutting an HLS master playlist (RFC 8216) down to what one device plays.

use std::collections::HashMap;
use std::ops::Range;

use reqwest::Url;

use crate::model::{Codec, Decode};

/// A master playlist for the best playable size, and the other sizes on offer.
pub struct Filtered {
    pub text: String,
    /// Whether anything was left out or marked. When not, the original plays as it is.
    pub changed: bool,
    /// All playable sizes, tallest first. A lower limit gives the next cut.
    pub steps: Vec<Step>,
}

/// One size of picture a master playlist offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// Lines of the picture's shorter side.
    pub height: u32,
    pub fps: Option<u32>,
    pub codec: Option<Codec>,
    pub(crate) deep: bool,
    pub(crate) bits: u64,
}

#[derive(Default)]
pub(crate) struct Preferences {
    deep_rates: HashMap<(u32, Option<u32>, Codec), u64>,
}

impl Preferences {
    pub(crate) fn new<'a>(steps: impl Iterator<Item = &'a Step>) -> Self {
        let mut result = Self::default();
        for step in steps.filter(|s| s.deep) {
            if let Some(codec) = step.codec {
                let rate = result
                    .deep_rates
                    .entry((step.height, step.fps, codec))
                    .or_default();
                *rate = (*rate).max(step.bits);
            }
        }
        result
    }

    /// Compare at one height only. A known frame rate wins over an unknown
    /// one. Prefer 8-bit at equal fps unless it loses a third of the bits
    /// in the same codec. Never compare bitrates across codecs.
    pub(crate) fn rank(&self, step: &Step) -> (Option<u32>, u8) {
        let deep = step
            .codec
            .and_then(|c| self.deep_rates.get(&(step.height, step.fps, c)));
        let thin = step.bits > 0
            && deep.is_some_and(|bits| bits.saturating_mul(2) >= step.bits.saturating_mul(3));
        (
            step.fps,
            if step.deep {
                1
            } else if thin {
                0
            } else {
                2
            },
        )
    }
}

/// The sound to play unless the viewer picks another, for a master that offers several and
/// marks none of them, or a dub.
pub struct Sound<'a> {
    /// Its `LANGUAGE`.
    pub language: &'a str,
    /// What its `NAME` begins, to tell it from another in its language. May be empty.
    pub described: &'a str,
}

/// Keeps the best playable size and variants without size information, keeps the audio,
/// video and subtitle groups they use and drops the others, and makes every address absolute
/// against `base` (the address the master was finally fetched from) so the result can be
/// served from anywhere. Addresses that are not `http` or `https` are dropped with what they
/// belong to, and so are variants whose absolute address is in `missing`. In each audio group
/// that has `own`, it becomes the default. `None` when the text is not a master playlist, or
/// no variant with a picture is left.
pub fn filter_master(
    text: &str,
    base: &Url,
    decode: &Decode,
    own: Option<&Sound<'_>>,
    missing: &[String],
) -> Option<Filtered> {
    if !text.trim_start_matches('\u{feff}').starts_with("#EXTM3U") {
        return None;
    }
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();

    // First pass: which variants stay, and which renditions groups they use.
    let mut keep_line = vec![true; lines.len()];
    let mut used_groups: Vec<String> = Vec::new();
    let mut pictures = 0;
    let mut sized = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let uri = (index + 1..lines.len())
                .find(|&i| !lines[i].is_empty() && !lines[i].starts_with('#'));
            let there = uri
                .and_then(|uri| absolute(lines[uri], base))
                .is_some_and(|url| !missing.contains(&url));
            if there && plays(attrs, decode) {
                if has_picture(attrs) {
                    pictures += 1;
                }
                if let (Some(step), Some(uri)) = (step(attrs), uri) {
                    sized.push((index, uri, step));
                }
            } else {
                keep_line[index] = false;
                if let Some(uri) = uri {
                    keep_line[uri] = false;
                }
            }
            index = uri.map_or(lines.len(), |uri| uri + 1);
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-I-FRAME-STREAM-INF:") {
            keep_line[index] = plays(attrs, decode);
        }
        index += 1;
    }
    if pictures == 0 {
        return None;
    }

    // The player opens every rendition in the master, including audio groups
    // used only by lower qualities. Keep those out until the viewer asks.
    let steps = steps(&sized, &mut keep_line);
    for (index, line) in lines.iter().enumerate() {
        if keep_line[index]
            && let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:")
        {
            for key in ["AUDIO", "VIDEO", "SUBTITLES"] {
                if let Some(group) = attribute(attrs, key) {
                    used_groups.push(format!("{key}/{group}"));
                }
            }
        }
    }
    let defaults = own.map(|own| defaults(&lines, own)).unwrap_or_default();
    let mut changed = keep_line.contains(&false);

    // Second pass: write what stays, addresses made absolute.
    let mut out = String::with_capacity(text.len());
    for (index, line) in lines.iter().enumerate() {
        if !keep_line[index] {
            continue;
        }
        let mut marked: Option<String> = None;
        if let Some(attrs) = line.strip_prefix("#EXT-X-MEDIA:") {
            let kind = attribute(attrs, "TYPE").unwrap_or_default();
            let group = attribute(attrs, "GROUP-ID").unwrap_or_default();
            let wanted =
                kind == "CLOSED-CAPTIONS" || used_groups.contains(&format!("{kind}/{group}"));
            if !wanted {
                continue;
            }
            if let Some(&default) = defaults.get(&index) {
                let attrs = with_default(attrs, default);
                marked = Some(format!("#EXT-X-MEDIA:{attrs}"));
            }
        }
        let line = marked.as_deref().unwrap_or(line);
        changed |= line != lines[index];
        let written = if line.starts_with('#') {
            absolute_uri_attribute(line, base)
        } else if line.is_empty() {
            Some(String::new())
        } else {
            absolute(line, base)
        };
        match written {
            Some(written) => {
                out.push_str(&written);
                out.push('\n');
            }
            None => changed = true,
        }
    }
    Some(Filtered {
        text: out,
        changed,
        steps,
    })
}

/// A variant's size of picture, when it states one.
fn step(attrs: &str) -> Option<Step> {
    let (width, height) = attribute(attrs, "RESOLUTION").and_then(resolution)?;
    let rate = attribute(attrs, "FRAME-RATE").and_then(|r| r.parse::<f64>().ok());
    let video = attribute(attrs, "CODECS").and_then(|codecs| {
        codecs
            .split(',')
            .map(str::trim)
            .find(|c| video_codec(c).is_some())
    });
    let bits = attribute(attrs, "AVERAGE-BANDWIDTH").or_else(|| attribute(attrs, "BANDWIDTH"));
    Some(Step {
        height: width.min(height),
        fps: rate.map(|rate| rate.round() as u32),
        codec: video.and_then(video_codec),
        deep: matches!(
            depth(video.unwrap_or_default(), attribute(attrs, "VIDEO-RANGE")),
            (9.., _) | (_, true)
        ),
        bits: bits.and_then(|s| s.parse().ok()).unwrap_or(0),
    })
}

fn steps(sized: &[(usize, usize, Step)], keep: &mut [bool]) -> Vec<Step> {
    let mut best = std::collections::BTreeMap::new();
    let preference = Preferences::new(sized.iter().map(|s| &s.2));
    for &(_, _, step) in sized {
        let rank = (preference.rank(&step), step.bits);
        let winner = best.entry(step.height).or_insert((rank, step));
        if rank > winner.0 {
            *winner = (rank, step);
        }
    }
    let Some((_, &(_, winner))) = best.last_key_value() else {
        return Vec::new();
    };
    for &(line, uri, step) in sized {
        if step.height != winner.height || step.deep != winner.deep || step.fps != winner.fps {
            keep[line] = false;
            keep[uri] = false;
        }
    }
    best.into_values().rev().map(|(_, step)| step).collect()
}

/// Whether each audio rendition (by line) of a group that has `own` is to be its default:
/// `own` is, the others of its group are not. A group without it is left as it is.
fn defaults(lines: &[&str], own: &Sound<'_>) -> HashMap<usize, bool> {
    let audio: Vec<(usize, &str, &str)> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let attrs = line.strip_prefix("#EXT-X-MEDIA:")?;
            (attribute(attrs, "TYPE") == Some("AUDIO")).then(|| {
                (
                    index,
                    attribute(attrs, "GROUP-ID").unwrap_or_default(),
                    attrs,
                )
            })
        })
        .collect();
    let mut defaults = HashMap::new();
    for (index, group, _) in &audio {
        if defaults.contains_key(index) {
            continue;
        }
        let in_group = || audio.iter().filter(|(_, other, _)| other == group);
        let in_language = || {
            in_group().filter(|(_, _, attrs)| {
                attribute(attrs, "LANGUAGE")
                    .is_some_and(|language| language.eq_ignore_ascii_case(own.language))
            })
        };
        let named = in_language().find(|(_, _, attrs)| {
            attribute(attrs, "NAME")
                .is_some_and(|name| !name.is_empty() && own.described.starts_with(name))
        });
        if let Some((chosen, ..)) = named.or_else(|| in_language().next()) {
            defaults.extend(in_group().map(|(index, ..)| (*index, index == chosen)));
        }
    }
    defaults
}

/// An `EXT-X-MEDIA` attribute list saying whether its rendition is the default. A default
/// must also be one the player may choose by itself (RFC 8216, 4.3.4.1).
fn with_default(attrs: &str, default: bool) -> String {
    let mut attrs = attrs.to_owned();
    match (attribute_span(&attrs, "DEFAULT"), default) {
        (Some(span), _) => attrs.replace_range(span, if default { "YES" } else { "NO" }),
        (None, true) => attrs.push_str(",DEFAULT=YES"),
        (None, false) => {}
    }
    if default && let Some(span) = attribute_span(&attrs, "AUTOSELECT") {
        attrs.replace_range(span, "YES");
    }
    attrs
}

/// What a playlist says about whether its stream is still growing.
pub(crate) enum Growth {
    /// A master playlist: the answer is in this media playlist, one of its variants.
    Ask(Url),
    Live,
    Ended,
}

/// Reads a playlist for [`Growth`]: a media playlist without `EXT-X-ENDLIST` (RFC 8216,
/// 4.3.3.4) is live, unless it says it is a VOD. `None` when the text is not a playlist.
pub(crate) fn growth(text: &str, base: &Url) -> Option<Growth> {
    if !text.trim_start_matches('\u{feff}').starts_with("#EXTM3U") {
        return None;
    }
    let mut lines = text.lines().map(str::trim);
    let mut media = false;
    while let Some(line) = lines.next() {
        if line.starts_with("#EXT-X-STREAM-INF:") {
            let uri = lines.find(|l| !l.is_empty() && !l.starts_with('#'))?;
            return Some(Growth::Ask(base.join(uri).ok()?));
        }
        if line == "#EXT-X-ENDLIST" || line == "#EXT-X-PLAYLIST-TYPE:VOD" {
            return Some(Growth::Ended);
        }
        media |= line.starts_with("#EXT-X-TARGETDURATION") || line.starts_with("#EXTINF");
    }
    media.then_some(Growth::Live)
}

/// Whether a variant's codecs, resolution and frame rate suit the device. A variant that
/// does not say its codecs is kept: the player can try it.
fn plays(attrs: &str, decode: &Decode) -> bool {
    let range = attribute(attrs, "VIDEO-RANGE");
    if !matches!(range, None | Some("SDR"))
        && (!decode.hdr
            || !matches!(range, Some("PQ" | "HLG"))
            || attribute(attrs, "CODECS").is_none())
    {
        return false;
    }
    if let Some(codecs) = attribute(attrs, "CODECS") {
        for codec in codecs.split(',').map(str::trim).filter(|c| !c.is_empty()) {
            match codec_kind(codec) {
                Kind::Audio => {}
                Kind::Video(_) if playable_codec(codec, range, decode).is_some() => {}
                Kind::Video(_) | Kind::Unknown => return false,
            }
        }
    }
    let size = attribute(attrs, "RESOLUTION").and_then(resolution);
    let rate = attribute(attrs, "FRAME-RATE").and_then(|r| r.parse::<f64>().ok());
    let too_big =
        matches!((decode.max_height, size), (Some(limit), Some((w, h))) if w.min(h) > limit);
    let too_fast = matches!((decode.max_fps, rate), (Some(limit), Some(rate)) if rate > f64::from(limit) + 0.5);
    !too_big && !too_fast
}

/// Whether a variant shows a picture: a video codec, a size, or a video group. One that says
/// nothing of the kind may still have one, and counts.
fn has_picture(attrs: &str) -> bool {
    let codecs = attribute(attrs, "CODECS");
    let video_codec = codecs.is_some_and(|codecs| {
        codecs
            .split(',')
            .any(|codec| !matches!(codec_kind(codec.trim()), Kind::Audio))
    });
    video_codec
        || codecs.is_none()
        || attribute(attrs, "RESOLUTION").is_some()
        || attribute(attrs, "VIDEO").is_some()
}

enum Kind {
    Audio,
    Video(Codec),
    Unknown,
}

/// An RFC 6381 codec string's family.
fn codec_kind(codec: &str) -> Kind {
    let family = codec
        .split('.')
        .next()
        .unwrap_or(codec)
        .to_ascii_lowercase();
    match family.as_str() {
        "avc1" | "avc3" => Kind::Video(Codec::H264),
        "hvc1" | "hev1" => Kind::Video(Codec::Hevc),
        "vp09" | "vp9" => Kind::Video(Codec::Vp9),
        "av01" => Kind::Video(Codec::Av1),
        "mp4a" | "ac-3" | "ec-3" | "opus" | "flac" | "alac" | "mp3" => Kind::Audio,
        _ => Kind::Unknown,
    }
}

/// The family of a codec string as yt-dlp and HLS write it, if it is a video codec we know.
fn video_codec(codec: &str) -> Option<Codec> {
    match codec_kind(codec) {
        Kind::Video(codec) => Some(codec),
        _ => None,
    }
}

// AV1 and VP9 codec strings put bit depth in field four. Short VP9
// names give only the profile. Transfer 16 is PQ, 18 is HLG.
fn depth(codec: &str, range: Option<&str>) -> (u8, bool) {
    let mut fields = codec.split('.');
    let family = fields.next().unwrap_or_default().to_ascii_lowercase();
    let profile = fields.next().unwrap_or_default();
    let mut hdr = range.is_some_and(|r| r != "SDR");
    let bits = match family.as_str() {
        "av01" | "vp09" => {
            let bits = fields.nth(1).and_then(|n| n.parse().ok());
            let transfer = fields.nth(if family == "av01" { 3 } else { 2 });
            hdr |= matches!(transfer, Some("16" | "18"));
            bits
        }
        "vp9" if matches!(profile, "2" | "3") => Some(10),
        "hvc1" | "hev1" if profile == "2" => Some(10),
        "avc1" | "avc3" if profile.starts_with("6e") || profile.starts_with("6E") => Some(10),
        _ => None,
    };
    (bits.unwrap_or(if hdr { 10 } else { 8 }), hdr)
}

pub(crate) fn playable_codec(
    codec: &str,
    range: Option<&str>,
    decode: &Decode,
) -> Option<(Codec, bool)> {
    let family = video_codec(codec)?;
    if family == Codec::Av1 && codec.split('.').nth(1).is_some_and(|p| p != "0") {
        return None; // only Main profile
    }
    let (bits, hdr) = depth(codec, range);
    if !decode.codecs.contains(&family)
        || !matches!(
            range,
            None | Some("SDR" | "PQ" | "HLG" | "HDR10" | "HDR10+")
        )
        || (hdr && !decode.hdr)
        || !(bits == 8 || (bits == 10 && decode.ten_bit.contains(&family)))
    {
        return None;
    }
    Some((family, bits > 8 || hdr))
}

fn resolution(value: &str) -> Option<(u32, u32)> {
    let (width, height) = value.split_once(['x', 'X'])?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

/// One attribute's value from an RFC 8216 attribute list, without its quotes.
fn attribute<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let value = &attrs[attribute_span(attrs, key)?];
    let unquoted = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
    Some(unquoted.unwrap_or(value))
}

/// Where one attribute's value is in an RFC 8216 attribute list, quotes included.
fn attribute_span(attrs: &str, key: &str) -> Option<Range<usize>> {
    let mut at = 0;
    while at < attrs.len() {
        let equals = at + attrs[at..].find('=')?;
        let after = &attrs[equals + 1..];
        let length = match after.strip_prefix('"') {
            Some(quoted) => quoted.find('"')? + 2,
            None => after.find(',').unwrap_or(after.len()),
        };
        let value = equals + 1..equals + 1 + length;
        if attrs[at..equals].trim() == key {
            return Some(value);
        }
        at = value.end;
        at += attrs[at..].len() - attrs[at..].trim_start_matches(',').len();
    }
    None
}

/// `uri` against `base`, when the result is a web address.
fn absolute(uri: &str, base: &Url) -> Option<String> {
    let url = base.join(uri).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.into())
}

/// Rewrites a tag's `URI="…"` attribute, if it has one, against `base`; `None` when it is not
/// a web address.
fn absolute_uri_attribute(line: &str, base: &Url) -> Option<String> {
    let Some(start) = line.find("URI=\"") else {
        return Some(line.to_owned());
    };
    let value_start = start + "URI=\"".len();
    let length = line[value_start..].find('"')?;
    let value = &line[value_start..value_start + length];
    Some(format!(
        "{}{}{}",
        &line[..value_start],
        absolute(value, base)?,
        &line[value_start + length..]
    ))
}
