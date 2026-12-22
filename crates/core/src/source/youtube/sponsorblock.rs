//! Optional YouTube marks. Only the first five hex digits of the hash leave Relay.

use std::time::Duration;

use reqwest::{Client, Url, redirect, retry};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::lookup::install::hex;
use crate::model::{SponsorBlock, SponsorSegment};
use crate::source::Segments;

const RANGES: [&str; 9] = [
    "sponsor",
    "selfpromo",
    "interaction",
    "intro",
    "outro",
    "preview",
    "hook",
    "filler",
    "music_offtopic",
];
const HIGHLIGHT: &str = "poi_highlight";
const EXCLUSIVE: &str = "exclusive_access";

pub(super) fn client() -> Option<Client> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .retry(retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .ok()
}

pub(super) async fn lookup(client: &Client, id: &str) -> Segments {
    Segments {
        sponsorblock: fetch(client, id).await.unwrap_or_default(),
        ..Segments::default()
    }
}

async fn fetch(client: &Client, id: &str) -> Option<Submissions> {
    let hash = hex(&Sha256::digest(id.as_bytes()));
    let mut url = Url::parse(&format!(
        "https://sponsor.ajay.app/api/skipSegments/{}",
        &hash[..5]
    ))
    .ok()?;
    let categories = [RANGES.as_slice(), &[HIGHLIGHT, EXCLUSIVE]].concat();
    url.query_pairs_mut()
        .append_pair("categories", &serde_json::to_string(&categories).ok()?)
        .append_pair("actionTypes", r#"["skip","poi","full"]"#);
    let mut response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let videos: Vec<Value> = serde_json::from_slice(&body).ok()?;
    let video = videos.iter().find(|video| video["videoID"] == id)?;
    let rows = video["segments"].as_array()?;
    Some(Submissions(
        rows.iter()
            .filter(|row| row.is_object())
            .filter_map(|row| Submission::deserialize(row).ok())
            .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Submission {
    action_type: String,
    category: String,
    segment: [f64; 2],
    video_duration: f64,
}

#[derive(Default)]
pub(crate) struct Submissions(Vec<Submission>);

impl Submissions {
    /// Playback can supply a more recent duration than the card.
    pub(crate) fn for_duration(self, duration: Option<f64>) -> Option<SponsorBlock> {
        let mut marks = SponsorBlock::default();
        for row in self.0 {
            let [begin, end] = row.segment;
            let submitted = row.video_duration;
            if !begin.is_finite()
                || !end.is_finite()
                || begin < 0.0
                || end < begin
                || !submitted.is_finite()
                || submitted < 0.0
                || duration.is_some_and(|d| begin >= d + 1.0)
                || (submitted > 0.0 && duration.is_some_and(|d| (submitted - d).abs() > 1.0))
            {
                continue;
            }
            match (row.action_type.as_str(), row.category.as_str()) {
                ("skip", category)
                    if RANGES.contains(&category) && end > begin && marks.segments.len() < 512 =>
                {
                    marks.segments.push(SponsorSegment {
                        category: row.category,
                        begin,
                        end,
                    });
                }
                ("poi", HIGHLIGHT) if begin == end => {
                    marks.highlight = Some(marks.highlight.map_or(begin, |t| t.min(begin)));
                }
                ("full", EXCLUSIVE) if begin == 0.0 && end == 0.0 => marks.exclusive_access = true,
                _ => {}
            }
        }
        (!marks.segments.is_empty() || marks.highlight.is_some() || marks.exclusive_access)
            .then_some(marks)
    }
}
