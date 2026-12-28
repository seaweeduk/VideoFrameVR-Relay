//! `/vfvr/v1/chat/picture/KEY`: the pictures in a chat's messages.

use std::ops::RangeInclusive;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::Shared;
use super::media::query;

const HEIGHTS: RangeInclusive<u32> = 16..=128;
const FRAMES: RangeInclusive<u32> = 1..=60;

pub(super) async fn picture(
    State(shared): State<Arc<Shared>>,
    Path(key): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if shared.device(&headers).is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let number = |name, allowed: RangeInclusive<u32>| {
        let number = query(&uri, name)?.parse().ok()?;
        allowed.contains(&number).then_some(number)
    };
    let (Some(height), Some(_)) = (number("height", HEIGHTS), number("frames", FRAMES)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match shared.chats.picture(&key, height).await {
        // Always the first frame alone, however many the headset would take.
        Some(png) => (
            [
                (header::CONTENT_TYPE.as_str(), "image/png"),
                ("x-videoframevr-frames", "1"),
            ],
            png,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
