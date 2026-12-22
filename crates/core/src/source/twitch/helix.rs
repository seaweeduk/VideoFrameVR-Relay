//! Twitch's API (Helix) as the signed-in user. Browsing can refresh the sign-in
//! and retry after a rate limit. Optional playback metadata gets one attempt.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::account::Auth;
use super::encode;
use crate::model::{Failure, Segment};
use crate::{log, text, time};

/// The longest wait for a rate limit to reset before giving up on a request.
const LONGEST_WAIT: i64 = 60;

pub(super) struct Helix {
    http: reqwest::Client,
    auth: Arc<Auth>,
    /// From the last answer's headers: points left, and when the bucket is full again.
    bucket: Mutex<Option<(u64, i64)>>,
}

/// One page of a Helix list.
#[derive(Deserialize)]
pub(super) struct Page<T> {
    pub(super) data: Vec<T>,
    #[serde(default)]
    pub(super) pagination: Pagination,
}

#[derive(Default, Deserialize)]
pub(super) struct Pagination {
    pub(super) cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Stream {
    pub(super) id: String,
    pub(super) user_id: String,
    pub(super) user_login: String,
    pub(super) user_name: String,
    #[serde(default)]
    pub(super) game_id: String,
    #[serde(default)]
    pub(super) game_name: String,
    #[serde(default)]
    pub(super) title: String,
    #[serde(default)]
    pub(super) viewer_count: u64,
    #[serde(default)]
    pub(super) thumbnail_url: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Video {
    pub(super) id: String,
    pub(super) stream_id: Option<String>,
    pub(super) view_count: Option<u64>,
    pub(super) user_name: String,
    #[serde(default)]
    pub(super) title: String,
    pub(super) created_at: String,
    #[serde(default)]
    pub(super) thumbnail_url: String,
    #[serde(default)]
    pub(super) duration: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Followed {
    pub(super) broadcaster_id: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Found {
    pub(super) id: String,
    pub(super) display_name: String,
    #[serde(default)]
    pub(super) thumbnail_url: String,
    pub(super) broadcaster_login: String,
    #[serde(default)]
    pub(super) is_live: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct User {
    pub(super) display_name: String,
}

impl Helix {
    pub(super) fn new(http: reqwest::Client, auth: Arc<Auth>) -> Helix {
        Helix {
            http,
            auth,
            bucket: Mutex::new(None),
        }
    }

    pub(super) async fn page<T: DeserializeOwned>(
        &self,
        path: &str,
        after: &str,
    ) -> Result<Page<T>, Failure> {
        let mut url = path.to_owned();
        if !after.is_empty() {
            url.push_str("&after=");
            url.push_str(&encode(after));
        }
        let mut page: Page<T> = self.get(&url).await?;
        page.pagination.cursor = page
            .pagination
            .cursor
            .filter(|c| !c.is_empty() && c != after);
        Ok(page)
    }

    fn request(&self, path: &str, access: &str) -> reqwest::RequestBuilder {
        let service = self.auth.service();
        self.http
            .get(format!("{}/helix/{path}", service.api_base))
            .header("Client-Id", &service.client_id)
            .bearer_auth(access)
    }

    pub(super) async fn muted_segments(&self, id: &str) -> Option<Vec<Segment>> {
        if self.empty_until().is_some_and(|reset| reset > time::now()) {
            return None;
        }
        let access = self.auth.current_access()?;
        let mut response = self
            .request(&format!("videos?id={id}"), &access)
            .timeout(Duration::from_secs(1))
            .send()
            .await
            .ok()?;
        self.note_bucket(response.headers());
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
        let page: Page<serde_json::Value> = serde_json::from_slice(&body).ok()?;
        let video = page.data.iter().find(|video| video["id"] == id)?;
        let muted = video["muted_segments"].as_array()?;
        Some(
            muted
                .iter()
                .filter_map(|part| {
                    let begin = u32::try_from(part["offset"].as_u64()?).ok()?;
                    let duration = u32::try_from(part["duration"].as_u64()?).ok()?;
                    let end = begin.checked_add(duration)?;
                    (end > begin).then_some(Segment::Muted { begin, end })
                })
                .collect(),
        )
    }

    /// One answer: `path` is what follows `/helix/`, with its query.
    pub(super) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Failure> {
        let mut session = self.auth.session().await?;
        let endpoint = path.split('?').next().unwrap_or_default();
        let mut refreshed = false;
        let mut waited = false;
        loop {
            self.wait_for_bucket().await;
            let response = self
                .request(path, &session.access)
                .send()
                .await
                .map_err(|e| {
                    log::warn(format_args!("twitch {endpoint}: {}", e.without_url()));
                    text::twitch_unreachable()
                })?;
            self.note_bucket(response.headers());
            match response.status() {
                status if status.is_success() => {
                    let body = response
                        .bytes()
                        .await
                        .map_err(|_| text::twitch_unreachable())?;
                    return serde_json::from_slice(&body).map_err(|e| {
                        log::warn(format_args!("twitch {endpoint}: unexpected answer: {e}"));
                        text::twitch_list_failed()
                    });
                }
                StatusCode::UNAUTHORIZED if !refreshed => {
                    refreshed = true;
                    session = self.auth.after_unauthorized(&session.access).await?;
                }
                StatusCode::TOO_MANY_REQUESTS if !waited => {
                    waited = true;
                    log::info(format_args!("twitch {endpoint}: rate limited"));
                    self.wait_for_reset().await;
                }
                status => {
                    log::warn(format_args!("twitch {endpoint}: HTTP {status}"));
                    return Err(if status == StatusCode::TOO_MANY_REQUESTS {
                        text::twitch_busy()
                    } else {
                        text::twitch_list_failed()
                    });
                }
            }
        }
    }

    fn note_bucket(&self, headers: &reqwest::header::HeaderMap) {
        let number = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<i64>().ok())
        };
        if let (Some(remaining), Some(reset)) =
            (number("Ratelimit-Remaining"), number("Ratelimit-Reset"))
        {
            let mut bucket = self.bucket.lock().unwrap_or_else(|p| p.into_inner());
            *bucket = Some((remaining.max(0) as u64, reset));
        }
    }

    fn empty_until(&self) -> Option<i64> {
        let bucket = self.bucket.lock().unwrap_or_else(|p| p.into_inner());
        bucket.and_then(|(remaining, reset)| (remaining == 0).then_some(reset))
    }

    /// Waits for the bucket to fill again when the last answer said it was empty.
    async fn wait_for_bucket(&self) {
        if let Some(reset) = self.empty_until() {
            pause_until(reset).await;
        }
    }

    async fn wait_for_reset(&self) {
        let reset = {
            let bucket = self.bucket.lock().unwrap_or_else(|p| p.into_inner());
            bucket.map(|(_, reset)| reset)
        };
        pause_until(reset.unwrap_or_else(|| time::now() + 1)).await;
    }
}

async fn pause_until(reset: i64) {
    let wait = (reset - time::now()).clamp(0, LONGEST_WAIT);
    if wait > 0 {
        log::info(format_args!("waiting {wait} s for Twitch's rate limit"));
        // Reset is in whole seconds: one more makes sure it has passed.
        tokio::time::sleep(Duration::from_secs(wait as u64 + 1)).await;
    }
}
