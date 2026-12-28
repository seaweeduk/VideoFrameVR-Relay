//! `/vfvr/v1/chat/picture/KEY`: the pictures in a chat's messages.

use std::ops::RangeInclusive;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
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
    let (Some(height), Some(frames)) = (number("height", HEIGHTS), number("frames", FRAMES)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(picture) = shared.chats.picture(&key, height, frames).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = picture.png.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert("x-videoframevr-frames", picture.frames.into());
    if picture.frames > 1 {
        headers.insert("x-videoframevr-step", picture.step.into());
    }
    response
}
