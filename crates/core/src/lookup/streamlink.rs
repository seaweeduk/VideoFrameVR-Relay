//! Streamlink: whether a page has a live stream, and its stream as a byte feed.
//!
//! Streamlink does everything about fetching a live stream: its tokens, its playlists, and
//! leaving out the segments Twitch marks as ads. Relay starts it with `--stdout` and
//! passes its bytes on. While it sends nothing because an ad break is being left out, two of
//! its log lines say so, and another names the sizes of picture the channel sends; [`words`]
//! is the one place that reads them.

use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, ReadBuf};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::process::{self, Tree};
use super::{Playing, Rescue, Tool, Tools};
use crate::model::{Codec, Decode, Failure, Notice};
use crate::{log, text};

const CHUNK: usize = 64 * 1024;
/// Chunks waiting for a slow reader, about a second of a 1080p60 stream. When they are full,
/// Streamlink waits too.
const QUEUED: usize = 16;
/// How long [`start`] waits for Streamlink to show that the stream is coming.
const RESOLVE_LIMIT: Duration = Duration::from_secs(15);
const CHECK_LIMIT: Duration = Duration::from_secs(20);
/// Leave room for the reply within a player's 30 second details request.
const WITH_RESCUE: Duration = Duration::from_secs(25);
/// Output stopped this long is a pause, not the gaps between segments.
const PAUSE: Duration = Duration::from_secs(5);
/// How long a stopped Streamlink gets to be reaped.
const REAP_LIMIT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    Twitch,
    Web,
}

/// A channel's live stream, as Streamlink sees it.
pub(crate) enum Channel {
    Live(Metadata),
    Offline,
}

/// What Streamlink's `--json` says about a live stream. Any of it may be missing.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Metadata {
    pub(crate) author: Option<String>,
    pub(crate) title: Option<String>,
}

#[derive(Deserialize)]
struct Answer {
    streams: Option<HashMap<String, serde_json::Value>>,
    #[serde(default)]
    metadata: Option<Metadata>,
    error: Option<String>,
}

/// What Streamlink's `--json` said about a Twitch channel, when it said anything sensible.
pub(crate) enum Answered {
    Streams,
    NoStreams,
}

pub(crate) fn read_twitch(answer: &str) -> Option<Answered> {
    match serde_json::from_str::<Answer>(answer).ok()? {
        Answer {
            streams: Some(streams),
            ..
        } if !streams.is_empty() => Some(Answered::Streams),
        Answer {
            error: Some(error), ..
        } if words::offline(&error) => Some(Answered::NoStreams),
        _ => None,
    }
}

#[derive(Clone, Debug)]
enum Problem {
    Final(Failure),
    Retry(Failure),
}

impl Problem {
    fn failure(self) -> Failure {
        match self {
            Self::Final(failure) | Self::Retry(failure) => failure,
        }
    }
}

/// Keep the environment pinned until `accept` has counted a successful feed. A trial
/// of the previous version holds upkeep instead, so it can roll back before counting.
async fn with_rescue<T, R, F: Future<Output = Result<T, Problem>>>(
    tools: &Tools,
    site: Site,
    args: &[String],
    run: impl Fn(Command, bool) -> F,
    accept: impl Fn(T) -> R,
) -> Result<R, Failure> {
    tools.wait_until_ready(Tool::Streamlink).await?;
    let deadline = Instant::now() + WITH_RESCUE;
    let current = || async {
        let active = tools.0.streamlink.active.read().await;
        let env = &active.as_ref().ok_or_else(text::tools_broken)?.current;
        let result = run(tools.streamlink_command(env, site, args), false)
            .await
            .map(&accept);
        Ok::<_, Failure>((env.name.clone(), result))
    };
    let (failed, problem) = tokio::time::timeout_at(deadline, current())
        .await
        .map_err(|_| text::lookup_timed_out())??;
    let original = match problem {
        Ok(answer) => return Ok(answer),
        Err(Problem::Final(failure)) => return Err(failure),
        Err(Problem::Retry(failure)) => failure,
    };
    let retry = async {
        match tools.rescue(Tool::Streamlink, &failed).await {
            Rescue::Updated => current().await?.1.map_err(Problem::failure),
            Rescue::TryPrevious(previous) => {
                let command = tools.streamlink_command(&previous.env, site, args);
                let answer = run(command, true).await.map_err(|_| original.clone())?;
                previous.roll_back().await;
                Ok(accept(answer))
            }
            Rescue::Nothing => Err(original.clone()),
        }
    };
    tokio::time::timeout_at(deadline, retry)
        .await
        .unwrap_or(Err(original))
}

/// Whether a channel is live, with its title when it is.
pub(crate) async fn channel(tools: &Tools, site: Site, url: &str) -> Result<Channel, Failure> {
    let args = ["--json", "--", url].map(String::from);
    with_rescue(
        tools,
        site,
        &args,
        |command, _| check(tools, site, command),
        std::convert::identity,
    )
    .await
}

async fn check(tools: &Tools, site: Site, command: Command) -> Result<Channel, Problem> {
    let _slot = tools
        .0
        .now
        .acquire()
        .await
        .map_err(|_| Problem::Final(text::tools_broken()))?;
    let ran = process::run(command, CHECK_LIMIT).await.map_err(|e| {
        log::warn(format_args!("streamlink: {e}"));
        match e {
            process::RunError::TimedOut => Problem::Final(text::lookup_timed_out()),
            _ => Problem::Retry(text::tools_broken()),
        }
    })?;
    let answer: Answer = serde_json::from_slice(&ran.stdout).map_err(|e| {
        log::warn(format_args!("streamlink printed something unexpected: {e}"));
        words::diagnostic(site, &ran.stderr).unwrap_or_else(|| Problem::Retry(text::tools_broken()))
    })?;
    match answer {
        Answer {
            streams: Some(streams),
            metadata,
            error: None,
        } if ran.success && !streams.is_empty() => {
            if site == Site::Web {
                web_streams(&streams).map_err(Problem::Final)?;
            }
            Ok(Channel::Live(metadata.unwrap_or_default()))
        }
        Answer {
            error: Some(error), ..
        } if words::offline(&error) => Ok(Channel::Offline),
        Answer { error, .. } => {
            let error = error.unwrap_or_else(|| ran.stderr.trim().to_owned());
            Err(words::problem(site, &error))
        }
    }
}

// DASH can silently lose its audio without a muxer. Allow only types we can
// pass straight through, both here and when opening the page again.
fn web_streams(streams: &HashMap<String, serde_json::Value>) -> Result<(), Failure> {
    let mut failure = text::unsupported_link();
    for stream in streams.values() {
        match stream.get("type").and_then(serde_json::Value::as_str) {
            Some("hls" | "http") => return Ok(()),
            Some("dash" | "hls-multi" | "muxed-stream") => failure = text::separate_streams(),
            _ => {}
        }
    }
    Err(failure)
}

/// A live stream passed on from Streamlink. Read it to the end, or drop it to stop
/// Streamlink and everything it started.
pub struct Feed {
    chunks: mpsc::Receiver<Vec<u8>>,
    current: Vec<u8>,
    at: usize,
    notices: watch::Receiver<Option<Notice>>,
    sizes: Vec<Size>,
    _playing: Playing,
}

/// One size of picture a channel sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Size {
    /// Lines of the picture.
    pub(crate) height: u32,
    /// Pictures a second, when the channel names them.
    pub(crate) fps: Option<u32>,
}

impl Feed {
    /// Every size of picture the channel sends, tallest first, whichever of them this feed
    /// carries. Empty when Streamlink did not name them.
    pub(crate) fn sizes(&self) -> &[Size] {
        &self.sizes
    }

    /// What the viewer should know while nothing arrives, such as an ad break being left out
    /// upstream. `None` while the stream flows.
    pub fn notices(&self) -> watch::Receiver<Option<Notice>> {
        self.notices.clone()
    }
}

impl AsyncRead for Feed {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let feed = &mut *self;
        if feed.at >= feed.current.len() {
            match feed.chunks.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => {
                    feed.current = chunk;
                    feed.at = 0;
                }
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
        let left = &feed.current[feed.at..];
        let n = left.len().min(buf.remaining());
        buf.put_slice(&left[..n]);
        feed.at += n;
        Poll::Ready(Ok(()))
    }
}

/// Where a starting feed has got to.
#[derive(Clone, Debug)]
enum Stage {
    /// Check for a missing muxer before accepting any of the picture-only bytes.
    CheckingTracks,
    Starting,
    /// Streamlink waits through an ad break before the first bytes.
    Waiting,
    Flowing,
    /// Streamlink ended before sending anything.
    Ended(Problem),
}

async fn read_log(
    site: Site,
    stderr: impl AsyncRead + Unpin,
    stage: watch::Sender<Stage>,
    notices: watch::Sender<Option<Notice>>,
    sizes: watch::Sender<Vec<Size>>,
) {
    let mut lines = BufReader::new(stderr).lines();
    let mut failure = None;
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(found) = words::sizes(&line) {
            sizes.send_replace(found);
        }
        match site {
            Site::Twitch => {
                log::info(format_args!("streamlink: {line}"));
                if let Some(seconds) = words::ad_wait(&line) {
                    notices.send_replace(Some(text::ad_break(seconds)));
                    stage.send_if_modified(|s| match s {
                        Stage::Starting => {
                            *s = Stage::Waiting;
                            true
                        }
                        _ => false,
                    });
                }
            }
            Site::Web if words::opening(&line) => {
                stage.send_if_modified(|s| match s {
                    Stage::CheckingTracks => {
                        *s = Stage::Starting;
                        true
                    }
                    _ => false,
                });
            }
            Site::Web => {}
        }
        // Keep draining stderr through recoverable segment errors after startup.
        if !matches!(*stage.borrow(), Stage::Flowing) {
            if let Some(why) = words::feed_failure(site, &line) {
                failure = Some(why);
                break;
            }
            // A plugin may recover. Use its last error only if startup ends here.
            if let Some(why) = words::plugin_error(site, &line) {
                let stop = site == Site::Web && matches!(why, Problem::Final(_));
                failure = Some(why);
                if stop {
                    break;
                }
            }
        }
    }
    stage.send_if_modified(|s| match s {
        Stage::CheckingTracks | Stage::Starting | Stage::Waiting => {
            *s = Stage::Ended(failure.unwrap_or_else(|| Problem::Final(text::stream_failed())));
            true
        }
        _ => false,
    });
}

/// Starts Streamlink for a live stream at the requested quality, and waits
/// until the stream is coming: its first bytes, or Streamlink saying it waits for an ad
/// break to end. An offline channel fails here, before any bytes.
pub(crate) async fn start(
    tools: &Tools,
    site: Site,
    url: &str,
    decode: &Decode,
) -> Result<Feed, Failure> {
    let args = feed_args(site, url, decode)?;
    with_rescue(
        tools,
        site,
        &args,
        |command, trial| open(site, command, trial),
        |opened| Feed {
            chunks: opened.chunks,
            current: Vec::new(),
            at: 0,
            notices: opened.notices,
            sizes: opened.sizes,
            _playing: tools.hold_feed(),
        },
    )
    .await
}

struct Opened {
    chunks: mpsc::Receiver<Vec<u8>>,
    notices: watch::Receiver<Option<Notice>>,
    sizes: Vec<Size>,
}

async fn open(site: Site, command: Command, trial: bool) -> Result<Opened, Problem> {
    let (mut tree, stdout, stderr) = Tree::start(command).map_err(|e| {
        log::warn(format_args!("can't start streamlink: {e}"));
        Problem::Retry(text::tools_broken())
    })?;
    let (chunks_in, chunks) = mpsc::channel(QUEUED);
    let (notices_in, notices) = watch::channel(None);
    let (stage_in, mut stage) = watch::channel(match site {
        Site::Web => Stage::CheckingTracks,
        Site::Twitch => Stage::Starting,
    });
    let (sizes_in, sizes) = watch::channel(Vec::new());

    tokio::spawn(read_log(
        site,
        stderr,
        stage_in.clone(),
        notices_in.clone(),
        sizes_in,
    ));

    tokio::spawn(async move {
        tokio::select! {
            () = chunks_in.closed() => {}
            () = forward(stdout, &chunks_in, stage_in, notices_in) => {}
        }
        tree.kill();
        let _ = tokio::time::timeout(REAP_LIMIT, tree.wait()).await;
    });

    let resolved =
        stage.wait_for(|stage| !matches!(stage, Stage::CheckingTracks | Stage::Starting));
    let stage = match tokio::time::timeout(RESOLVE_LIMIT, resolved).await {
        Ok(Ok(stage)) => stage.clone(),
        // Let a slow Twitch start continue, but never roll back on silence.
        _ if trial || site == Site::Web => return Err(Problem::Final(text::lookup_timed_out())),
        _ => Stage::Starting,
    };
    match stage {
        Stage::Ended(failure) => Err(failure),
        Stage::CheckingTracks => Err(Problem::Final(text::stream_failed())),
        Stage::Starting | Stage::Waiting | Stage::Flowing => Ok(Opened {
            chunks,
            notices,
            sizes: sizes.borrow().clone(),
        }),
    }
}

async fn forward(
    mut stdout: impl AsyncRead + Unpin,
    chunks: &mpsc::Sender<Vec<u8>>,
    stage: watch::Sender<Stage>,
    notices: watch::Sender<Option<Notice>>,
) {
    // stderr and stdout arrive independently. A muxer warning must win
    // even when the first video bytes are already in the pipe.
    let mut tracks = stage.subscribe();
    let ready = tracks
        .wait_for(|s| !matches!(s, Stage::CheckingTracks))
        .await;
    if !ready.is_ok_and(|s| !matches!(*s, Stage::Ended(_))) {
        return;
    }
    let mut buf = vec![0; CHUNK];
    let mut last = None;
    while let Ok(n @ 1..) = stdout.read(&mut buf).await {
        stage.send_if_modified(|stage| {
            let first = matches!(stage, Stage::Starting | Stage::Waiting);
            if first {
                *stage = Stage::Flowing;
            }
            first
        });
        // Streamlink announces an ad a little before its output pauses.
        // The first bytes after the pause clear the notice.
        let after_pause = last.is_none_or(|at: Instant| at.elapsed() >= PAUSE);
        last = Some(Instant::now());
        notices.send_if_modified(|notice| after_pause && notice.take().is_some());
        if chunks.send(buf[..n].to_vec()).await.is_err() {
            break;
        }
    }
}

fn feed_args(site: Site, url: &str, decode: &Decode) -> Result<Vec<String>, Failure> {
    let mut args = vec![String::from("--stdout")];
    match site {
        Site::Twitch => {
            if !decode.codecs.contains(&Codec::H264) {
                return Err(text::nothing_plays());
            }
            // Reload every 2 s segment instead of every 6 s, so ordinary gaps
            // in Twitch output stay shorter than PAUSE.
            args.extend(
                [
                    "--twitch-supported-codecs",
                    "h264",
                    "--hls-playlist-reload-time",
                    "segment",
                ]
                .map(String::from),
            );
        }
        Site::Web => args.extend(["--stream-types", "hls,http"].map(String::from)),
    }
    if let Some(height) = decode.preferred_height.or(decode.max_height) {
        // Streamlink weighs a quality by its lines plus its frame rate: "720p60" is 780.
        args.push("--stream-sorting-excludes".into());
        args.push(format!(">{height}p{}", decode.max_fps.unwrap_or(60)));
    }
    let quality = match decode.preferred_height {
        Some(_) => "best,worst-unfiltered",
        None => "best",
    };
    args.extend(["--".into(), url.to_owned(), quality.into()]);
    Ok(args)
}

/// Streamlink's own wording, read nowhere else.
mod words {
    use super::{Failure, Problem, Site, Size, text};

    /// The sizes in the line that lists a channel's streams (`160p30 (worst), 720p60,
    /// 1080p60 (best)`), tallest first. Names that are not a size
    /// (`audio_only`) are not streams with a picture.
    pub(super) fn sizes(line: &str) -> Option<Vec<Size>> {
        let names = line.split("Available streams: ").nth(1)?;
        let mut sizes: Vec<Size> = names
            .split(", ")
            .filter_map(|name| {
                let name = name.split(' ').next()?;
                let (height, fps) = name.split_once('p')?;
                Some(Size {
                    height: height.parse().ok()?,
                    fps: match fps {
                        "" => None,
                        fps => Some(fps.parse().ok()?),
                    },
                })
            })
            .collect();
        sizes.sort_by(|a, b| b.cmp(a));
        Some(sizes)
    }

    /// `Some` for a line saying output waits for an ad break to end, with its length when
    /// the line gives one.
    pub(super) fn ad_wait(line: &str) -> Option<Option<u32>> {
        if line.contains("Waiting for pre-roll ads to finish") {
            return Some(None);
        }
        let rest = line.split("Detected advertisement break of ").nth(1)?;
        let seconds = rest.split(' ').next()?.parse().ok()?;
        Some(Some(seconds))
    }

    // HLS with external audio still reports type "hls" when FFmpeg is
    // missing. Streamlink warns during discovery, before opening the stream.
    pub(super) fn opening(line: &str) -> bool {
        line.contains("Opening stream: ")
    }

    pub(super) fn feed_failure(site: Site, line: &str) -> Option<Problem> {
        if site == Site::Web
            && (line.contains("Muxing streams is unsupported")
                || line.contains("No valid FFmpeg binary"))
        {
            return Some(Problem::Final(text::separate_streams()));
        }
        if let Some(error) = line.strip_prefix("error: ") {
            return Some(problem(site, error));
        }
        None
    }

    pub(super) fn plugin_error(site: Site, line: &str) -> Option<Problem> {
        let (_, error) = line.split_once("[error] ")?;
        Some(problem(site, error))
    }

    pub(super) fn diagnostic(site: Site, stderr: &str) -> Option<Problem> {
        stderr.lines().find_map(|line| {
            let message = line
                .strip_prefix("error: ")
                .or_else(|| line.split_once("[error] ").map(|(_, s)| s))
                .unwrap_or(line);
            failure(site, message).map(Problem::Final)
        })
    }

    pub(super) fn problem(site: Site, error: &str) -> Problem {
        match failure(site, error) {
            Some(failure) => Problem::Final(failure),
            None => Problem::Retry(text::lookup_failed()),
        }
    }

    fn failure(site: Site, error: &str) -> Option<Failure> {
        if offline(error) {
            return Some(text::offline());
        }
        if error.starts_with("No plugin can handle URL") {
            return Some(text::unsupported_link());
        }
        if error.contains("could not be found") {
            return Some(text::nothing_plays());
        }
        let error = error.to_ascii_lowercase();
        let has = |signs: &[&str]| signs.iter().any(|sign| error.contains(sign));
        if has(&[
            "nameresolutionerror",
            "connectionerror",
            "timeout",
            "timed out",
            "failed to establish a new connection",
            "temporary failure in name resolution",
            "network is unreachable",
            "connection refused",
            "connection reset",
            "network error",
            "certificate verify failed",
        ]) {
            Some(match site {
                Site::Twitch => text::twitch_unreachable(),
                Site::Web => text::network(),
            })
        } else if has(&[
            "drm",
            "copy-protected",
            "protected video",
            "unable to decrypt cipher",
        ]) {
            Some(text::protected_video())
        } else if has(&[
            "geo-block",
            "geo-restrict",
            "geoblock",
            "georestrict",
            "not available in your country",
            "not available in your region",
        ]) {
            Some(text::blocked_region())
        } else if has(&[
            "login required",
            "requires a login",
            "sign in",
            "401 client error",
        ]) {
            Some(text::blocked_sign_in())
        } else if has(&[
            "403 client error",
            "406 client error",
            "password protected",
            "subscriber-only",
            "subscribers only",
        ]) {
            Some(text::site_refused())
        } else if has(&[
            "404 client error",
            "410 client error",
            "server error:",
            "too many requests",
        ]) {
            Some(text::lookup_failed())
        } else {
            None
        }
    }

    pub(super) fn offline(error: &str) -> bool {
        error.starts_with("No playable streams found")
    }
}
