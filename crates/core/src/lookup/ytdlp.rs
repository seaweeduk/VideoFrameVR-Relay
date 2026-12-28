//! Asking yt-dlp, and choosing among what it answers. Everything about a site's pages and
//! formats is yt-dlp's job; ours is the arguments, the JSON it prints, and which of its
//! formats suits a device.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Url;
use serde::Deserialize;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::{Priority, Rescue, Tool, Tools};
use crate::hls;
use crate::log;
use crate::model::{
    Channel, Codec, Decode, Failure, Media, Preview, Projection, Quality, Reason, Served, Shape,
};
use crate::spherical;
use crate::text;

const SEARCH_LIMIT: Duration = Duration::from_secs(30);
const LOOKUP_LIMIT: Duration = Duration::from_secs(60);
/// Leave time for the reply inside the player's 30 second details request.
pub(crate) const PLAYBACK_LIMIT: Duration = Duration::from_secs(25);
/// How long a looked-up video is reused, so pressing the same card twice looks up once.
const KEEP: Duration = Duration::from_secs(10 * 60);
const KEEP_LIVE: Duration = Duration::from_secs(60);
/// Signed addresses are never handed out closer than this to their end.
const MARGIN: u64 = 30 * 60;

/// What a lookup reads of a video and its formats: the fields below. For a stream that has just
/// ended yt-dlp's whole answer also lists every piece of it, hundreds of megabytes.
const VIDEO: &str = "%(.{id,title,fulltitle,channel,uploader,channel_id,duration,live_status,\
    thumbnail,thumbnails,uploader_id,extractor_key,ie_key,url,release_timestamp,view_count,\
    start_time,playlist_index})j";
const FORMATS: &str = "%(formats.:.{url,manifest_url,protocol,ext,vcodec,acodec,height,width,fps,\
    tbr,language,language_preference,format_note,quality,dynamic_range,downloader_options,\
    available_at})j";

/// One video, or a playlist of them, as yt-dlp's JSON describes it.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Video {
    #[serde(default)]
    pub(crate) id: String,
    pub(crate) title: Option<String>,
    /// The title as the site gives it; `title` has the date added for live streams.
    pub(crate) fulltitle: Option<String>,
    pub(crate) channel: Option<String>,
    pub(crate) uploader: Option<String>,
    pub(crate) channel_id: Option<String>,
    pub(crate) duration: Option<f64>,
    pub(crate) live_status: Option<String>,
    pub(crate) thumbnail: Option<String>,
    #[serde(default)]
    pub(crate) thumbnails: Vec<Thumbnail>,
    pub(crate) uploader_id: Option<String>,
    pub(crate) extractor_key: Option<String>,
    pub(crate) ie_key: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) release_timestamp: Option<i64>,
    pub(crate) view_count: Option<u64>,
    pub(crate) start_time: Option<f64>,
    /// Its place in a playlist the link led to.
    playlist_index: Option<u32>,
    #[serde(default)]
    pub(crate) formats: Vec<Format>,
    #[serde(default)]
    pub(crate) entries: Vec<Video>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Thumbnail {
    pub(crate) url: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct Format {
    pub(crate) url: Option<String>,
    pub(crate) manifest_url: Option<String>,
    pub(crate) protocol: Option<String>,
    pub(crate) ext: Option<String>,
    pub(crate) vcodec: Option<String>,
    pub(crate) acodec: Option<String>,
    pub(crate) height: Option<u32>,
    pub(crate) width: Option<u32>,
    pub(crate) fps: Option<f64>,
    pub(crate) tbr: Option<f64>,
    pub(crate) language: Option<String>,
    /// Above zero for the sound a video was made with, below for its dubs.
    pub(crate) language_preference: Option<f64>,
    pub(crate) format_note: Option<String>,
    /// yt-dlp's own rank among a video's formats: higher is better.
    pub(crate) quality: Option<f64>,
    /// `SDR`, or the kind of high dynamic range.
    pub(crate) dynamic_range: Option<String>,
    pub(crate) downloader_options: Option<DownloaderOptions>,
    /// Earliest playback time, in Unix seconds, including any required preroll.
    available_at: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DownloaderOptions {
    /// The most bytes yt-dlp asks this format's site for in one request: longer requests
    /// are slowed down there.
    pub(crate) http_chunk_size: Option<u64>,
}

/// What a status run answered: the videos it read, and those it says cannot be read
/// (private, removed). Any other video asked for got no answer this time.
pub(crate) struct Statuses {
    pub(crate) found: Vec<Video>,
    pub(crate) unreadable: Vec<String>,
    /// YouTube asked Relay to slow down: the run stopped there, and nothing it said
    /// after the first good answers is about the videos.
    pub(crate) throttled: bool,
}

/// yt-dlp's `live_status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LiveStatus {
    NotLive,
    IsLive,
    IsUpcoming,
    WasLive,
    PostLive,
}

impl Video {
    /// A flat file for keyframes, even when the same size plays through HLS.
    /// A VR video's flat render already shows one view, without a stereo crop.
    pub(crate) fn preview(&self) -> Option<Preview> {
        // The widest preview spans 58 cm at 1.46 m, about 23° at 32 pixels/degree.
        const PREVIEW_WIDTH: u32 = 730;
        self.formats
            .iter()
            .filter(|f| web_file(f) && !spherical(self, f))
            .filter(|f| f.vcodec.as_deref() != Some("none"))
            .filter(|f| request_bytes(f).is_none_or(|limit| limit >= 32 * 1024))
            .filter_map(|f| Some((f.width?, f)))
            .min_by_key(|&(w, f)| {
                // Smallest that fits, else largest available. Prefer a light video-only file.
                (
                    w < PREVIEW_WIDTH,
                    w.abs_diff(PREVIEW_WIDTH),
                    f.acodec.as_deref() != Some("none"),
                    f.tbr.unwrap_or(f64::MAX) as u64,
                )
            })
            .and_then(|(_, f)| {
                Some(Preview {
                    url: f.url.clone()?,
                    available_at: f.available_at,
                })
            })
    }

    pub(crate) fn live(&self) -> Option<LiveStatus> {
        serde_json::from_value(serde_json::Value::String(self.live_status.clone()?)).ok()
    }

    pub(crate) fn title(&self) -> Option<&str> {
        self.fulltitle
            .as_deref()
            .or(self.title.as_deref())
            .filter(|t| !t.is_empty())
    }

    pub(crate) fn by(&self) -> Option<&str> {
        self.channel.as_deref().or(self.uploader.as_deref())
    }

    pub(crate) fn length(&self) -> Option<u32> {
        self.duration
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(|d| d.round() as u32)
    }

    pub(crate) fn is_playlist(&self) -> bool {
        self.playlist_index.is_some()
    }

    /// The earliest end of a signed address among the formats, in Unix seconds.
    fn expires(&self) -> Option<u64> {
        self.formats
            .iter()
            .flat_map(|f| [f.url.as_deref(), f.manifest_url.as_deref()])
            .chain([self.url.as_deref()])
            .flatten()
            .filter_map(expiry_in)
            .min()
    }
}

/// `expire=N` in a query, or `/expire/N/` in a path, as YouTube signs its addresses.
fn expiry_in(url: &str) -> Option<u64> {
    let at = url
        .find("expire=")
        .map(|i| i + 7)
        .or_else(|| url.find("/expire/").map(|i| i + 8))?;
    let digits: String = url[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Recent lookups by address, with when they stop being reused.
type Kept = HashMap<String, (Instant, Arc<Video>)>;

#[derive(Clone)]
pub(crate) struct YtDlp {
    tools: Tools,
    http: reqwest::Client,
    kept: Arc<Mutex<Kept>>,
    /// Ids of recordings whose addresses the headset couldn't play.
    renewed: Arc<Mutex<HashSet<String>>>,
}

impl YtDlp {
    pub(crate) fn new(tools: Tools, http: reqwest::Client) -> YtDlp {
        YtDlp {
            tools,
            http,
            kept: Arc::default(),
            renewed: Arc::default(),
        }
    }

    /// Flat playlist positions are one-based and inclusive. Read one extra
    /// entry so the last page doesn't advertise a dead end.
    pub(crate) async fn page(
        &self,
        url: &str,
        offset: usize,
        count: usize,
    ) -> Result<(Vec<Video>, bool), Failure> {
        let mut found = self
            .entries(url, offset + 1, offset + count + 1, &[])
            .await?
            .ok_or_else(text::unsupported_link)?;
        let more = found.len() > count;
        found.truncate(count);
        Ok((found, more))
    }

    /// The first `count` videos on a channel's tab, all of them or a failure. A channel
    /// without that tab has none.
    pub(crate) async fn tab(&self, url: &str, count: usize) -> Result<Vec<Video>, Failure> {
        let complete = ["--extractor-args", "youtube:raise_incomplete_data=1"];
        Ok(self
            .entries(url, 1, count, &complete)
            .await?
            .unwrap_or_default())
    }

    async fn entries(
        &self,
        url: &str,
        first: usize,
        last: usize,
        more: &[&str],
    ) -> Result<Option<Vec<Video>>, Failure> {
        let range = format!("{first}:{last}");
        let list = ["--flat-playlist", "--playlist-items", &range, "-J"];
        let args: Vec<_> = [&list, more, &["--", url]]
            .concat()
            .into_iter()
            .map(String::from)
            .collect();
        let Some(out) = self.call(&args, Priority::Now, SEARCH_LIMIT).await? else {
            return Ok(None);
        };
        Ok(Some(parse::<Video>(&out)?.entries))
    }

    /// Everything about one video, formats included. Reused for a few minutes, and never
    /// past the life of its signed addresses.
    pub(crate) async fn video(&self, url: &str) -> Result<Arc<Video>, Failure> {
        self.try_video(url)
            .await?
            .ok_or_else(text::unsupported_link)
    }

    /// Only an explicit unsupported URL leaves the page to another tool.
    pub(crate) async fn try_video(&self, url: &str) -> Result<Option<Arc<Video>>, Failure> {
        if let Some(video) = self.kept(url) {
            return Ok(Some(video));
        }
        let args = [
            "--print",
            VIDEO,
            "--print",
            FORMATS,
            "--no-playlist",
            "--flat-playlist",
            "--playlist-end",
            "1",
            // For some hours after a stream, YouTube calls its recording incomplete.
            "--extractor-args",
            "youtube:formats=incomplete",
            "--",
            url,
        ]
        .map(String::from);
        let Some(out) = self.call(&args, Priority::Now, LOOKUP_LIMIT).await? else {
            return Ok(None);
        };
        let mut lines = out.split(|&b| b == b'\n').filter(|line| !line.is_empty());
        let (Some(video), Some(formats)) = (lines.next(), lines.next()) else {
            // An empty playlist prints nothing.
            return Err(text::playlist_link());
        };
        let mut video: Video = parse(video)?;
        video.formats = parse(formats)?;
        let video = Arc::new(video);
        self.keep(url, &video);
        Ok(Some(video))
    }

    pub(crate) fn forget_recording(&self, url: &str) {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        if kept
            .get(url)
            .is_some_and(|(_, video)| video.live() != Some(LiveStatus::IsLive))
        {
            log::info(format_args!("Refreshing YouTube playback addresses"));
            kept.remove(url);
        }
    }

    pub(crate) fn renewed(&self) -> MutexGuard<'_, HashSet<String>> {
        self.renewed.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn kept(&self, url: &str) -> Option<Arc<Video>> {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        kept.retain(|_, (until, _)| *until > Instant::now());
        kept.get(url).map(|(_, video)| video.clone())
    }

    fn keep(&self, url: &str, video: &Arc<Video>) {
        let mut keep = if video.live() == Some(LiveStatus::IsLive) {
            KEEP_LIVE
        } else {
            KEEP
        };
        if let Some(expires) = video.expires() {
            let left = expires.saturating_sub(unix_now()).saturating_sub(MARGIN);
            keep = keep.min(Duration::from_secs(left));
        }
        if !keep.is_zero() {
            let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
            kept.insert(url.to_owned(), (Instant::now() + keep, video.clone()));
        }
    }

    /// The quick form: length and live state of many videos, without their formats. A run
    /// that answered for none of them and failed (no network, throttled) is a failure.
    pub(crate) async fn statuses(&self, ids: &[String]) -> Result<Statuses, Failure> {
        let mut args: Vec<String> = [
            "-j",
            "--ignore-errors",
            "--ignore-no-formats-error",
            "--no-warnings",
            "--extractor-args",
            "youtube:skip=hls,dash;player_skip=js",
            "--",
        ]
        .map(String::from)
        .to_vec();
        args.extend(ids.iter().cloned());
        let limit = Duration::from_secs(20 + 10 * ids.len() as u64);
        let (_, ran) = self
            .tools
            .ytdlp_until(&args, Priority::Background, limit, throttled)
            .await?;
        if ran.stopped {
            log::warn(format_args!(
                "YouTube is limiting status lookups: {}",
                ran.stderr
                    .lines()
                    .rev()
                    .find(|l| throttled(l))
                    .unwrap_or_default()
            ));
        }
        if !ran.stderr.trim().is_empty() {
            log::info(format_args!("status lookup said: {}", ran.stderr.trim()));
        }
        let found: Vec<Video> = ran
            .stdout
            .split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice::<Video>(line).ok())
            .filter(|video| video.title.is_some())
            .collect();
        let unreadable: Vec<String> = ids
            .iter()
            .filter(|id| {
                ran.stderr.lines().any(|line| {
                    line.starts_with("ERROR:")
                        && line.contains(&format!(" {id}:"))
                        && !throttled(line)
                        && !matches!(classify(line).0.reason, Reason::Network | Reason::Failed)
                })
            })
            .cloned()
            .collect();
        if found.is_empty() && unreadable.is_empty() && !ran.success && !ran.stopped {
            return Err(classify(&ran.stderr).0);
        }
        Ok(Statuses {
            found,
            unreadable,
            throttled: ran.stopped,
        })
    }

    /// The channel behind a link: a channel page, a handle, or one of its videos.
    pub(crate) async fn channel(&self, url: &str) -> Result<(Channel, Option<String>), Failure> {
        let args = ["-J", "--flat-playlist", "--playlist-end", "1", "--", url].map(String::from);
        let out = self
            .call(&args, Priority::Now, LOOKUP_LIMIT)
            .await?
            .ok_or_else(text::unsupported_link)?;
        let found: Video = parse(&out)?;
        let id = found.channel_id.clone().ok_or_else(text::not_a_channel)?;
        let title = found.by().map(str::to_owned).unwrap_or_else(|| id.clone());
        Ok((Channel { id, title }, found.uploader_id))
    }

    /// One choice per playable size, best first, and whether separate sound was refused.
    /// A file can fill a gap in the playlist or beat it at the same size.
    pub(crate) async fn media(
        &self,
        video: &Video,
        decode: &Decode,
    ) -> Result<(Vec<Quality>, bool), Failure> {
        let mut choices = self.playlists(video, decode).await;
        choices.extend(files(video, decode));
        sort(&mut choices);
        // Where YouTube shows an ad first, it refuses its files until the ad could be over.
        // Its playlists play at once. When one is the best choice, go without the files that
        // aren't ready. A VR video's playlists don't count: they lack the VR picture.
        if choices.first().is_some_and(|c| c.playlist) && !choices.iter().any(|c| c.spherical) {
            let now = unix_now() as f64;
            choices.retain(|c| c.available_at.is_none_or(|at| at <= now));
        } else {
            wait_for_playback(&choices).await?;
        }
        let (refused, shape) = tokio::join!(
            self.sound_refused(video, &choices),
            self.spherical_shape(&choices)
        );
        if refused {
            log::info(format_args!(
                "YouTube refused separate audio; skipping paired files"
            ));
            choices.retain(|c| c.sound().is_none());
            if choices.is_empty() {
                return Err(text::site_refused());
            }
        }
        // A VR video's other files are a flat picture of one eye's view. So are a VR180
        // video's playlists; a 360° video's are left to the headset: YouTube makes some
        // flat and some a stretched sphere.
        if video.formats.iter().any(|f| spherical(video, f)) {
            if shape.is_none() && choices.iter().any(|c| c.spherical) {
                log::info(format_args!(
                    "couldn't read the VR file's header: its sizes go unlabelled"
                ));
            }
            let dome = shape.is_some_and(|s| s.projection == Projection::Dome);
            for c in &mut choices {
                c.shape = if c.spherical {
                    shape
                } else {
                    (!c.playlist || dome).then_some(Shape::FLAT)
                };
            }
        }
        if !choices.is_empty() {
            return Ok((qualities(choices), refused));
        }
        match (&video.url, video.formats.is_empty()) {
            (Some(url), true) => Ok(Quality::only(Media::address(url.clone()))),
            _ => unknown_codec(video, decode)
                .map(|url| Quality::only(Media::address(url)))
                .ok_or_else(text::nothing_plays),
        }
        .map(|qualities| (qualities, false))
    }

    /// Every paired picture uses the same sound file. YouTube can list it yet
    /// refuse the first read. Check once, before a pair can displace a working
    /// playlist at the same height. `choices` are sorted.
    async fn sound_refused(&self, video: &Video, choices: &[Candidate]) -> bool {
        if video.extractor_key.as_deref() != Some("Youtube") {
            return false;
        }
        let Some(url) = choices
            .chunk_by(|a, b| a.step.height == b.step.height)
            .find_map(|size| size[0].sound())
        else {
            return false;
        };
        // Timeouts and network errors say nothing about whether the headset can play it.
        let response = self
            .http
            .get(url)
            .header(reqwest::header::RANGE, "bytes=0-0")
            .timeout(Duration::from_secs(2))
            .send()
            .await;
        if let Ok(r) = &response {
            log::info(format_args!("YouTube audio check: {}", r.status()));
            if !r.status().is_success() {
                self.tools
                    .0
                    .log
                    .record(format!("YouTube audio check: HTTP {}", r.status()));
            }
        }
        response.is_ok_and(refused)
    }

    /// The pictures of an HLS master whose own playlist the site refuses or doesn't have.
    async fn refused_pictures(&self, master: &str) -> Vec<String> {
        let mut tasks = JoinSet::new();
        for url in master
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let ask = self.http.get(url).timeout(Duration::from_secs(2));
            let url = url.to_owned();
            tasks.spawn(async move { ask.send().await.is_ok_and(refused).then_some(url) });
        }
        tasks.join_all().await.into_iter().flatten().collect()
    }

    /// How the tallest VR file's picture wraps around the viewer, from its header. A
    /// video's VR files are made from one upload, so they share it. None when there is no
    /// VR file, or the header can't be read in time or names nothing the headset draws.
    async fn spherical_shape(&self, files: &[Candidate]) -> Option<Shape> {
        const HEADER: usize = 16 * 1024;
        let url = files
            .iter()
            .filter(|c| c.spherical)
            .max_by_key(|c| c.step.height)
            .and_then(|c| match &c.media {
                Media::Address { url, .. } => Some(url),
                Media::Served(_) => None,
            })?;
        let mut response = self
            .http
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes=0-{}", HEADER - 1))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .ok()?;
        // A site that ignores the range would send the whole file.
        let mut head = Vec::with_capacity(HEADER);
        while head.len() < HEADER {
            match response.chunk().await {
                Ok(Some(chunk)) => head.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(_) => return None,
            }
        }
        spherical::shape(&head)
    }

    async fn playlists(&self, video: &Video, decode: &Decode) -> Vec<Candidate> {
        let own = own_sound(video);
        let renewed =
            video.live() != Some(LiveStatus::IsLive) && self.renewed().contains(&video.id);
        for master in masters(video) {
            match self.cut_master(master, decode, own.as_ref(), renewed).await {
                Ok(Some(qualities)) => return qualities,
                Ok(None) => {}
                Err(e) => {
                    if let Some(status) = e.status() {
                        self.tools
                            .0
                            .log
                            .record(format!("HLS master: HTTP {status}"));
                    }
                    log::warn(format_args!("reading an HLS master: {}", e.without_url()));
                }
            }
        }
        Vec::new()
    }

    /// Only the tallest needs its playlist now. Each lower step gets a new cut on demand.
    async fn cut_master(
        &self,
        master: &str,
        decode: &Decode,
        own: Option<&hls::Sound<'_>>,
        renewed: bool,
    ) -> Result<Option<Vec<Candidate>>, reqwest::Error> {
        if Url::parse(master).is_err() {
            return Ok(None);
        }
        let response = self
            .http
            .get(master)
            .timeout(Duration::from_secs(10))
            .send()
            .await?
            .error_for_status()?;
        // Relative addresses are relative to where a redirect led, not to what was asked.
        let base = response.url().clone();
        let text = response.text().await?;
        // YouTube can list a picture that isn't there, and one is enough for the player to
        // give up. Checking takes time, so only once it has.
        let mut missing = Vec::new();
        let filtered = loop {
            let Some(filtered) = hls::filter_master(&text, &base, decode, own, &missing) else {
                return Ok(None);
            };
            let known = missing.len();
            if renewed {
                missing.extend(self.refused_pictures(&filtered.text).await);
            }
            if missing.len() == known {
                break filtered;
            }
        };
        if !missing.is_empty() {
            log::info(format_args!("left out {} HLS pictures", missing.len()));
        }
        let best = if filtered.changed {
            Media::Served(Served::Playlist {
                text: filtered.text,
            })
        } else {
            Media::address(master.to_owned())
        };
        let mut steps = filtered.steps.into_iter();
        let mut qualities = vec![Candidate::playlist(best, steps.next().unwrap_or_default())];
        qualities.extend(steps.map(|step| {
            Candidate::playlist(
                Media::Served(Served::PlaylistAt {
                    height: step.height,
                }),
                step,
            )
        }));
        Ok(Some(qualities))
    }

    /// Runs yt-dlp; when it fails in a way a newer version might fix, updates and tries once
    /// more, or tries the previous version and goes back to it if that one works.
    async fn call(
        &self,
        args: &[String],
        priority: Priority,
        limit: Duration,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let (mut failed, mut ran) = self.tools.ytdlp(args, priority, limit).await?;
        // YouTube does this to some requests of any version. The next one usually works.
        if !ran.success && ran.stderr.contains(TAKEN_FOR_A_BOT) {
            log::info(format_args!("YouTube took yt-dlp for a bot; asking again"));
            (failed, ran) = self.tools.ytdlp(args, priority, limit).await?;
        }
        if ran.success {
            return Ok(Some(ran.stdout));
        }
        if args
            .last()
            .is_some_and(|url| unsupported_url(&ran.stderr, url))
            || error_line(&ran.stderr).contains(NO_SHORTS_TAB)
        {
            return Ok(None);
        }
        let (failure, fixable) = classify(&ran.stderr);
        // What YouTube said of a video, for a bug report. Other errors can repeat what the user
        // searched for or a private link.
        let said = error_line(&ran.stderr).strip_prefix("ERROR: [youtube] ");
        self.tools.0.log.record(format!(
            "yt-dlp: {:?} {:.300}",
            failure.reason,
            said.unwrap_or_default()
        ));
        log::warn(format_args!("yt-dlp: {failure}"));
        if !fixable {
            return Err(failure);
        }
        match self.tools.rescue(Tool::YtDlp, &failed).await {
            Rescue::Updated => {
                let (_, ran) = self.tools.ytdlp(args, priority, limit).await?;
                if ran.success {
                    return Ok(Some(ran.stdout));
                }
                Err(classify(&ran.stderr).0)
            }
            Rescue::TryPrevious(previous) => match self
                .tools
                .run_in(&previous.env, args, limit, |_| false)
                .await
            {
                Ok(ran) if ran.success => {
                    previous.roll_back().await;
                    Ok(Some(ran.stdout))
                }
                _ => Err(failure),
            },
            Rescue::Nothing => Err(failure),
        }
    }
}

fn refused(response: reqwest::Response) -> bool {
    matches!(response.status().as_u16(), 401 | 403 | 404 | 410)
}

fn error_line(stderr: &str) -> &str {
    stderr
        .lines()
        .rev()
        .find(|line| line.starts_with("ERROR:"))
        .unwrap_or(stderr)
}

fn unsupported_url(stderr: &str, url: &str) -> bool {
    let mut errors = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("ERROR: "));
    let Some(error) = errors.next() else {
        return false;
    };
    let error = error.strip_prefix("[generic] ").unwrap_or(error);
    errors.next().is_none() && error.strip_prefix("Unsupported URL: ") == Some(url)
}

fn parse<T: for<'a> Deserialize<'a>>(out: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(out).map_err(|e| {
        log::warn(format_args!("yt-dlp printed something unexpected: {e}"));
        text::tools_broken()
    })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The distinct HLS masters among the formats, in yt-dlp's order.
fn masters(video: &Video) -> Vec<&str> {
    let mut masters: Vec<&str> = Vec::new();
    for format in &video.formats {
        let hls = format
            .protocol
            .as_deref()
            .is_some_and(|p| p.starts_with("m3u8"));
        if let (true, Some(master)) = (hls, format.manifest_url.as_deref())
            && !masters.contains(&master)
        {
            masters.push(master);
        }
    }
    masters
}

/// The sound a video was made with, when its HLS master also offers dubs: the one yt-dlp
/// prefers among them.
fn own_sound(video: &Video) -> Option<hls::Sound<'_>> {
    let preference = |f: &Format| f.language_preference.unwrap_or(0.0);
    video
        .formats
        .iter()
        .filter(|f| f.protocol.as_deref().is_some_and(|p| p.starts_with("m3u8")))
        .filter(|f| f.vcodec.as_deref() == Some("none") && preference(f) > 0.0)
        .max_by(|a, b| preference(a).total_cmp(&preference(b)))
        .and_then(|f| {
            Some(hls::Sound {
                language: f.language.as_deref()?,
                described: f.format_note.as_deref().unwrap_or_default(),
            })
        })
}

struct Candidate {
    step: hls::Step,
    media: Media,
    playlist: bool,
    /// When YouTube starts to serve it and its sound, in Unix seconds.
    available_at: Option<f64>,
    /// A file YouTube marks as VR: a picture of the whole view, not a flat one.
    spherical: bool,
    shape: Option<Shape>,
}

impl Candidate {
    fn playlist(media: Media, step: hls::Step) -> Candidate {
        Candidate {
            step,
            media,
            playlist: true,
            available_at: None,
            spherical: false,
            shape: None,
        }
    }

    fn sound(&self) -> Option<&str> {
        match &self.media {
            Media::Address { sound, .. } => sound.as_deref(),
            Media::Served(_) => None,
        }
    }
}

/// Whether yt-dlp marks a YouTube format as VR: YouTube's projection, `mesh` or `equi…`,
/// among the words of its note.
fn spherical(video: &Video, format: &Format) -> bool {
    video.extractor_key.as_deref() == Some("Youtube")
        && format.format_note.as_deref().is_some_and(|note| {
            note.split(", ")
                .any(|word| word == "mesh" || word.starts_with("equi"))
        })
}

/// A first read before the preroll ends can get a 403 even on a good URL.
/// All sizes go to the player together, including the ones used only on a switch.
async fn wait_for_playback(choices: &[Candidate]) -> Result<(), Failure> {
    let Some(at) = choices
        .iter()
        .filter_map(|c| c.available_at)
        .reduce(f64::max)
    else {
        return Ok(());
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let wait = at - now.as_secs_f64();
    if wait > PLAYBACK_LIMIT.as_secs_f64() {
        return Err(text::lookup_timed_out());
    }
    if wait > 0.0 {
        log::info(format_args!("Waiting {wait:.2}s for YouTube playback"));
        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
    }
    Ok(())
}

/// Tallest first, and at each size the one to offer first.
fn sort(choices: &mut [Candidate]) {
    let preference = hls::Preferences::new(choices.iter().map(|c| &c.step));
    // A VR picture beats a flat one of the same size. When the picture is
    // equivalent, keep the playlist for its dubs and captions. Among files
    // prefer the more efficient codec.
    choices.sort_by_key(|c| {
        let s = &c.step;
        std::cmp::Reverse((
            s.height,
            c.spherical,
            preference.rank(s),
            c.playlist,
            s.codec.map(thrift),
            s.bits,
        ))
    });
}

/// The first of each size among sorted choices.
fn qualities(mut choices: Vec<Candidate>) -> Vec<Quality> {
    choices.dedup_by_key(|c| c.step.height);
    if choices.len() > 1 {
        choices.retain(|c| c.step.height > 0);
    }
    choices
        .into_iter()
        .map(|c| Quality {
            media: c.media,
            height: (c.step.height > 0).then_some(c.step.height),
            fps: c.step.fps,
            codec: c.step.codec,
            shape: c.shape,
        })
        .collect()
}

/// Single files or, where supported, a picture paired with its original sound.
fn files(video: &Video, decode: &Decode) -> Vec<Candidate> {
    // While a YouTube stream is live, its addresses each lead to a few seconds of it.
    if video.extractor_key.as_deref() == Some("Youtube") && video.live() == Some(LiveStatus::IsLive)
    {
        return Vec::new();
    }
    let own = if decode.separate_audio {
        own_sound_file(video)
    } else {
        None
    };
    video
        .formats
        .iter()
        .filter(|f| web_file(f) && fits(f, decode))
        .filter_map(|f| {
            let (codec, deep) =
                hls::playable_codec(f.vcodec.as_deref()?, f.dynamic_range.as_deref(), decode)?;
            let sound = if f.acodec.as_deref()? == "none" {
                Some(own?)
            } else {
                None
            };
            Some(Candidate {
                step: hls::Step {
                    height: lines(f).or(f.height).unwrap_or(0),
                    fps: rate(f),
                    codec: Some(codec),
                    deep,
                    bits: (f.tbr.unwrap_or_default() * 1000.0) as u64,
                },
                media: Media::Address {
                    url: f.url.clone()?,
                    sound: sound.and_then(|s| s.url.clone()),
                    request_bytes: [request_bytes(f), sound.and_then(request_bytes)]
                        .into_iter()
                        .flatten()
                        .min(),
                },
                playlist: false,
                available_at: [f.available_at, sound.and_then(|s| s.available_at)]
                    .into_iter()
                    .flatten()
                    .reduce(f64::max),
                spherical: spherical(video, f),
                shape: None,
            })
        })
        .collect()
}

/// The sound-only file to play beside a picture-only one: the sound the video was made
/// with rather than a dub, then the one yt-dlp ranks best (which leaves out the copies with
/// their loudness evened out), then the most bits.
fn own_sound_file(video: &Video) -> Option<&Format> {
    let rank = |f: &Format| {
        (
            f.language_preference.unwrap_or(0.0),
            f.quality.unwrap_or(0.0),
            f.tbr.unwrap_or(0.0),
        )
    };
    video
        .formats
        .iter()
        .filter(|f| web_file(f))
        .filter(|f| f.vcodec.as_deref() == Some("none"))
        .filter(|f| f.acodec.as_deref().is_some_and(|a| a != "none"))
        .max_by(|a, b| {
            rank(a)
                .partial_cmp(&rank(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// How few bits a codec needs for the same picture: higher needs fewer.
fn thrift(codec: Codec) -> u8 {
    match codec {
        Codec::Av1 => 3,
        Codec::Hevc => 2,
        Codec::Vp9 => 1,
        Codec::H264 => 0,
    }
}

/// Lines of a format's shorter side, when it states its size.
fn lines(format: &Format) -> Option<u32> {
    Some(format.height?.min(format.width?))
}

fn rate(format: &Format) -> Option<u32> {
    format
        .fps
        .filter(|fps| fps.is_finite() && *fps > 0.0)
        .map(|fps| fps.round() as u32)
}

fn request_bytes(format: &Format) -> Option<u64> {
    format.downloader_options.as_ref()?.http_chunk_size
}

/// The best single file that says nothing of its codecs (some sites' plain files), for when
/// no file with a known codec suits the device. MP4 first: its picture is usually H.264.
fn unknown_codec(video: &Video, decode: &Decode) -> Option<String> {
    let unknown = |codec: &Option<String>| codec.as_deref().is_none_or(|c| c == "unknown");
    let mp4 = |f: &Format| matches!(f.ext.as_deref(), Some("mp4" | "m4v" | "mov"));
    video
        .formats
        .iter()
        .filter(|f| web_file(f) && unknown(&f.vcodec) && f.acodec.as_deref() != Some("none"))
        .filter(|f| fits(f, decode))
        .max_by(|a, b| {
            (mp4(a), a.height, a.tbr.unwrap_or(0.0))
                .partial_cmp(&(mp4(b), b.height, b.tbr.unwrap_or(0.0)))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .and_then(|f| f.url.clone())
}

fn web_file(format: &Format) -> bool {
    format.url.as_ref().is_some_and(|url| !url.is_empty())
        && format
            .protocol
            .as_deref()
            .is_some_and(|p| p == "https" || p == "http")
}

/// Whether a format's size and rate are within the device's limits, when it states them.
fn fits(format: &Format, decode: &Decode) -> bool {
    decode
        .max_height
        .is_none_or(|limit| lines(format).or(format.height).is_none_or(|h| h <= limit))
        && decode
            .max_fps
            .is_none_or(|limit| format.fps.is_none_or(|fps| fps <= f64::from(limit) + 0.5))
}

/// Whether a line yt-dlp printed says the site wants fewer requests: HTTP 429, or a prompt
/// to prove Relay is not a bot. Never an answer about a video.
fn throttled(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.contains("http error 429")
        || line.contains("too many requests")
        || line.contains(TAKEN_FOR_A_BOT)
}

/// In yt-dlp's error when YouTube refuses a request as a bot's.
const TAKEN_FOR_A_BOT: &str = "not a bot";
const NO_SHORTS_TAB: &str = "does not have a shorts tab";

/// What a failed run's error means for the user, and whether a newer yt-dlp might fix it.
pub(crate) fn classify(stderr: &str) -> (Failure, bool) {
    let error = error_line(stderr).to_ascii_lowercase();
    let has = |signs: &[&str]| signs.iter().any(|sign| error.contains(sign));
    if has(&["private video"]) {
        (text::gone_private(), false)
    } else if has(&[
        "video unavailable",
        "video is unavailable",
        "has been removed",
        "no longer available",
        "account associated with this video has been terminated",
        "does not exist",
        "recording is not available",
        "http error 404",
    ]) {
        (text::gone(), false)
    } else if has(&[
        "confirm your age",
        "age-restricted",
        "inappropriate for some users",
    ]) {
        (text::blocked_age(), false)
    } else if has(&[
        "available in your country",
        "blocked it in your country",
        "geo restriction",
        "geo-restrict",
    ]) {
        (text::blocked_region(), false)
    } else if has(&[
        "members-only",
        "join this channel",
        "requires payment",
        "premium",
        "rental",
    ]) {
        (text::blocked_paid(), false)
    } else if has(&[
        "drm protected",
        "drm-protected",
        "protected by drm",
        "has drm",
    ]) {
        (text::protected_video(), false)
    } else if has(&[TAKEN_FOR_A_BOT]) {
        (text::blocked_bot(), false)
    } else if has(&["logged-in", "login required", "--cookies", "sign in to"]) {
        (text::blocked_sign_in(), false)
    } else if has(&[
        "live event will begin",
        "premieres in",
        "is offline",
        "not currently live",
        "will begin in",
    ]) {
        (text::offline(), false)
    } else if has(&["http error 403", "http error 406"]) {
        (text::site_refused(), false)
    } else if has(&["unsupported url", "is not a valid url"]) {
        (text::unsupported_link(), false)
    } else if has(&[
        "getaddrinfo",
        "name or service not known",
        "temporary failure in name resolution",
        "network is unreachable",
        "connection refused",
        "timed out",
        "failed to resolve",
    ]) {
        (text::network(), false)
    } else {
        (
            Failure::new(Reason::Failed, text::lookup_failed().message),
            true,
        )
    }
}
