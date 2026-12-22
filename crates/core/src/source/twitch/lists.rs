//! The same item keys and addresses for cards, pasted links and playback.

use super::NAME;
use super::helix::{Stream, Video};
use crate::model::ItemId;
use crate::source::{About, Entry};
use crate::time;

pub(super) fn live_url(login: &str) -> String {
    format!("https://www.twitch.tv/{login}")
}

pub(super) fn video_url(id: &str) -> String {
    format!("https://www.twitch.tv/videos/{id}")
}

pub(super) fn live_entry(stream: &Stream) -> Option<Entry> {
    let login = stream.user_login.to_ascii_lowercase();
    Some(Entry {
        id: ItemId::new(NAME, &format!("live.{login}"))?,
        title: if stream.title.is_empty() {
            stream.user_name.clone()
        } else {
            stream.title.clone()
        },
        by: stream.user_name.clone(),
        picture: picture(&stream.thumbnail_url, "640", "360"),
        length: None,
        live: true,
        about: About::Watching {
            viewers: stream.viewer_count,
            category: stream.game_name.clone(),
        },
        locator: live_url(&login),
    })
}

pub(super) fn past(video: &Video) -> Option<Entry> {
    let at = time::parse_rfc3339(&video.created_at)?;
    let length = length(&video.duration);
    Some(Entry {
        id: ItemId::new(NAME, &format!("video.{}", video.id))?,
        title: video.title.clone(),
        by: video.user_name.clone(),
        picture: picture(&video.thumbnail_url, "320", "180"),
        length,
        live: false,
        about: About::PastBroadcast {
            at,
            length,
            views: video.view_count,
        },
        locator: video_url(&video.id),
    })
}

pub(super) fn picture(template: &str, width: &str, height: &str) -> Option<String> {
    (!template.is_empty()).then(|| {
        template
            .replace("%{", "{")
            .replace("{width}", width)
            .replace("{height}", height)
    })
}

/// Twitch's video length, such as `3h24m10s`, in seconds.
fn length(text: &str) -> Option<u32> {
    let mut total: u32 = 0;
    let mut number: u32 = 0;
    for c in text.chars() {
        if let Some(digit) = c.to_digit(10) {
            number = number.checked_mul(10)?.checked_add(digit)?;
            continue;
        }
        let unit = match c {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return None,
        };
        total = total.checked_add(number.checked_mul(unit)?)?;
        number = 0;
    }
    (total > 0).then_some(total)
}
