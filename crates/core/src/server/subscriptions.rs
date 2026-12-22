//! A player carries one opaque record. Only the subscription writer can bind a
//! group, merge the record or return a committed answer.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use tokio::sync::oneshot;
use tokio::time::timeout;

use super::Shared;
use crate::source::youtube::{Contribution, Exchange, ExchangeError};

pub(super) async fn exchange(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, StatusCode> {
    let (device, _) = shared.device(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let permission = device.sharing;
    if !permission.current() {
        return Err(StatusCode::FORBIDDEN);
    }
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"));
    if !json || headers.contains_key(header::CONTENT_ENCODING) {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let _slot = shared
        .exchanges
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let bytes = timeout(
        Duration::from_secs(10),
        to_bytes(body, Contribution::MAX_BYTES),
    )
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let incoming = Contribution::decode(&bytes).ok_or(StatusCode::BAD_REQUEST)?;
    let (reply, answer) = oneshot::channel();
    shared.asks.exchange(Exchange {
        incoming,
        permission: permission.clone(),
        reply,
    });
    let committed = answer
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .map_err(|error| match error {
            ExchangeError::Revoked => StatusCode::FORBIDDEN,
            ExchangeError::DifferentGroup => StatusCode::CONFLICT,
            ExchangeError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ExchangeError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        })?;
    let body = serde_json::to_vec(&committed).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if body.len() > Contribution::MAX_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if !permission.current() {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response())
}
