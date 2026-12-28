//! `/media/ITEM/NAME`: what Relay serves itself. A file the user gave, with byte
//! ranges; an HLS master cut down to what the headset plays; a live feed as one long answer.
//! Each request asks the core again, so an address stays good as long as its item does and
//! can be opened again at any time. `NAME` is only there for the player.

use std::io::Cursor;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf};
use tokio::sync::{oneshot, watch};
use tokio_util::io::ReaderStream;

use super::{Shared, bearer};
use crate::chat::Follower;
use crate::headset::{Device, Headsets, MediaAccess};
use crate::model::{Failure, ItemId, Notice, Reason, ServedFile, Stream};
use crate::{Feed, log};

const CHUNK: usize = 64 * 1024;

pub(super) async fn serve(
    State(shared): State<Arc<Shared>>,
    Path((item, _name)): Path<(String, String)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let token = bearer(&headers).or_else(|| if shared.lan { None } else { query(&uri, "t") });
    let Some((device, access)) = token.and_then(|token| shared.headsets.media(token)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(id) = ItemId::try_from(item) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let head = method == Method::HEAD;
    // A quality below the best one: the device's limit, lowered to its lines.
    let decode = match query(&uri, "h").and_then(|lines| lines.parse().ok()) {
        Some(lines) => device.decode.within(lines),
        None => device.decode.clone(),
    };
    let stream = shared.asks.serve(&id, &decode).await;
    if !access.current() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match stream {
        Ok(Stream::File(file)) => {
            let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
            serve_file(file, range, head, access).await
        }
        Ok(Stream::Playlist(text)) => (
            [
                (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            text,
        )
            .into_response(),
        Ok(Stream::Feed(feed)) => serve_feed(&shared, device, id, feed, access).await,
        Err(failure) => refused(&failure),
    }
}

/// The value of `name` in an address's query.
pub(super) fn query<'a>(uri: &'a Uri, name: &str) -> Option<&'a str> {
    uri.query()?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn refused(failure: &Failure) -> Response {
    let status = match failure.reason {
        Reason::Gone | Reason::Offline => StatusCode::NOT_FOUND,
        Reason::Unsupported => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        _ => StatusCode::BAD_GATEWAY,
    };
    (status, failure.message.clone()).into_response()
}

/// Which bytes of a file a `Range` header asks for (RFC 9110, section 14). One range only:
/// a request for several gets the whole file, as the RFC allows.
#[derive(Debug, PartialEq, Eq)]
enum Span {
    Whole,
    /// First and last byte, inclusive.
    Part(u64, u64),
    Unsatisfiable,
}

fn span(range: Option<&str>, size: u64) -> Span {
    let Some(range) = range else {
        return Span::Whole;
    };
    let Some((unit, spec)) = range.split_once('=') else {
        return Span::Whole;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return Span::Whole;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return Span::Whole;
    };
    let number = |text: &str| text.trim().parse::<u64>().ok();
    match (first.trim().is_empty(), number(first), number(last)) {
        // The last n bytes.
        (true, _, Some(n)) if n > 0 && size > 0 => Span::Part(size - n.min(size), size - 1),
        (true, _, Some(_)) => Span::Unsatisfiable,
        (false, Some(first), _) if first >= size => Span::Unsatisfiable,
        (false, Some(first), None) if last.trim().is_empty() => Span::Part(first, size - 1),
        (false, Some(first), Some(last)) if last >= first => Span::Part(first, last.min(size - 1)),
        _ => Span::Whole,
    }
}

async fn serve_file(
    served: ServedFile,
    range: Option<&str>,
    head: bool,
    access: MediaAccess,
) -> Response {
    let size = served.size;
    let (status, start, length) = match span(range, size) {
        Span::Whole => (StatusCode::OK, 0, size),
        Span::Part(first, last) => (StatusCode::PARTIAL_CONTENT, first, last - first + 1),
        Span::Unsatisfiable => {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response();
        }
    };
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, file_type(&served.name))
        .header(header::CONTENT_LENGTH, length)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "no-cache");
    if status == StatusCode::PARTIAL_CONTENT {
        response = response.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + length - 1),
        );
    }
    let body = if head {
        Body::empty()
    } else {
        let mut file = tokio::fs::File::from_std(served.file);
        if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
            log::warn(format_args!("reading a sent file: {e}"));
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        media_body(file.take(length), access)
    };
    response
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn file_type(name: &str) -> &'static str {
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        _ => "application/octet-stream",
    }
}

/// A live feed: its container read from its first bytes, its notices passed on to the
/// headset over its connection while the answer lasts.
async fn serve_feed(
    shared: &Shared,
    device: Device,
    id: ItemId,
    feed: Feed,
    access: MediaAccess,
) -> Response {
    let (alive, gone) = oneshot::channel();
    tokio::spawn(pass_notices(
        shared.headsets.clone(),
        device.id.clone(),
        id.clone(),
        feed.notices(),
        gone,
    ));
    let mut feed = Watched {
        feed,
        clock: None,
        _alive: alive,
    };
    // The answer starts with the first bytes, which can be a while: an ad break upstream.
    let mut first = vec![0; CHUNK];
    let read = feed.read(&mut first).await.unwrap_or(0);
    if read == 0 {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    first.truncate(read);
    let kind = container(&first);
    feed.clock = shared.chats.follow(device.id, id, &first);
    let body = Cursor::new(first).chain(feed);
    (
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(kind)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        media_body(body, access),
    )
        .into_response()
}

fn media_body<R: AsyncRead + Unpin + Send + 'static>(reader: R, access: MediaAccess) -> Body {
    Body::from_stream(ReaderStream::with_capacity(
        Authorized { reader, access },
        CHUNK,
    ))
}

struct Authorized<R> {
    reader: R,
    access: MediaAccess,
}

impl<R: AsyncRead + Unpin> AsyncRead for Authorized<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if !self.access.current() {
            return Poll::Ready(Err(std::io::ErrorKind::PermissionDenied.into()));
        }
        Pin::new(&mut self.reader).poll_read(cx, buf)
    }
}

/// MPEG-TS starts with its sync byte; fragmented MP4 with a box whose type is at byte 4.
fn container(start: &[u8]) -> &'static str {
    match (start.first(), start.get(4..8)) {
        (Some(0x47), _) => "video/mp2t",
        (_, Some(b"ftyp" | b"styp" | b"moof" | b"sidx" | b"moov")) => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// A feed whose clock chat can follow, and that tells, by being dropped, that its answer has
/// ended.
struct Watched {
    feed: Feed,
    clock: Option<Follower>,
    _alive: oneshot::Sender<()>,
}

impl AsyncRead for Watched {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let read = Pin::new(&mut self.feed).poll_read(cx, buf);
        if let Some(clock) = &mut self.clock {
            clock.passed(&buf.filled()[before..]);
        }
        read
    }
}

/// Passes a feed's notices to the headset playing it, and takes the last one away when the
/// answer ends.
async fn pass_notices(
    headsets: Headsets,
    device: String,
    id: ItemId,
    mut notices: watch::Receiver<Option<Notice>>,
    mut gone: oneshot::Receiver<()>,
) {
    let mut showing = false;
    loop {
        let notice = notices.borrow_and_update().clone();
        if notice.is_some() || showing {
            showing = notice.is_some();
            headsets.notice(&device, &id, notice);
        }
        tokio::select! {
            changed = notices.changed() => if changed.is_err() { break },
            _ = &mut gone => break,
        }
    }
    if showing {
        headsets.notice(&device, &id, None);
    }
}
