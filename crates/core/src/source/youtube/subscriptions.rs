//! The channels the user follows on YouTube, kept by Relay, and the two lists made
//! from them: latest videos and live now.
//!
//! Each channel's public feed gives its latest uploads but no length and no live state. Each
//! new upload gets one quick status lookup through yt-dlp, a few at a time, kept for good;
//! uploads older than a few days when first seen are not looked up. What is live is looked
//! up again now and then until it is not. Feeds, statuses and channels are kept on disk, so
//! the lists are there at once on start.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;

use super::feed::{self, FeedVideo};
use super::import::{self, IMPORT_LIMIT, Linked, Named};
use super::membership::{Committed, Contribution, ExchangeError, Record, Saved};
use super::{NAME, picture, watch_url};
use crate::browse::{Card, Page};
use crate::headset::Permission;
use crate::log;
use crate::lookup::ytdlp::{LiveStatus, Statuses, YtDlp};
use crate::model::{
    Activity, Channel, Failure, ItemId, ListId, ListStatus, YouTube, YouTubeCommand,
};
use crate::relay::Publish;
use crate::source::{About, Entry};
use crate::store::{Place, Store};
use crate::text::{self, browse as words};
use crate::time;

const FEEDS: &str = "youtube-feeds.json";
const VIDEOS: &str = "youtube-videos.json";

/// A feed is fetched again no sooner than this, or the server's `max-age` if longer.
const FRESH_AT_LEAST: i64 = 15 * 60;
const RETRY_FAILED: i64 = 5 * 60;
/// With no connection, as when a computer has just woken up, all are tried again after this,
/// doubling up to `RETRY_FAILED`.
const RETRY_OFFLINE: i64 = 15;
/// A channel YouTube says it does not have is asked about again this long after: its feed can
/// be missing for a while and come back.
const RETRY_GONE: i64 = 60 * 60;
const FETCHES_AT_ONCE: usize = 24;
/// Uploads older than this when first seen get no status lookup.
const LOOK_UP_WITHIN: i64 = 3 * 24 * 60 * 60;
const RECHECK_LIVE: i64 = 5 * 60;
const RECHECK_UPCOMING: i64 = 10 * 60;
const RECHECK_ENDED_STREAM: i64 = 30 * 60;
/// A video missing from a status answer is asked again this long after, doubling each time,
/// and after this many tries is left without length or live state.
const MISSING_GAP: i64 = 10 * 60;
const MISSING_TRIES: u8 = 3;
/// A status run that failed (no network, throttled) is retried after this, doubling up to
/// `FAILED_GAP_MAX`. It never counts as an answer.
const FAILED_GAP: i64 = 2 * 60;
const FAILED_GAP_MAX: i64 = 60 * 60;
/// When YouTube asks for fewer requests (HTTP 429, a bot prompt), no status lookup starts for
/// this long, doubling while it keeps asking, up to `THROTTLED_GAP_MAX`.
const THROTTLED_GAP: i64 = 10 * 60;
const THROTTLED_GAP_MAX: i64 = 4 * 60 * 60;
/// What a status lookup said is kept this long after the feeds stop listing the video, so a
/// video that drops off a feed and comes back is not asked again.
const KNOWN_GRACE: i64 = 30 * 24 * 60 * 60;
const BATCH: usize = 8;
const BATCHES_AT_ONCE: usize = 3;
const RESOLVES_AT_ONCE: usize = 4;
const MAX_LINK_BYTES: usize = 8192;
const PREVIEW: usize = 60;

pub(crate) struct Exchange {
    pub(crate) incoming: Contribution,
    pub(crate) permission: Permission,
    pub(crate) reply: oneshot::Sender<Result<Committed, ExchangeError>>,
}

pub(super) enum Message {
    Command(YouTubeCommand, u64),
    #[cfg(target_os = "linux")]
    Confirmed(super::Confirmed, u64),
    Exchange(Exchange),
    Browse {
        list: ListId,
        offset: usize,
        hide_shorts: bool,
        reply: oneshot::Sender<Page>,
    },
    FirstRefresh,
    Tick,
    Fetched(Arc<Saved>, Vec<(String, Fetch)>),
    Checked {
        asked: Vec<String>,
        found: Result<Statuses, Failure>,
    },
    Added {
        job: u64,
        seen: Option<Arc<Saved>>,
        result: Result<Added, Failure>,
    },
}

pub(super) struct Added {
    channels: Vec<Channel>,
    duplicates: usize,
    unresolved: usize,
    /// Addresses of other sites in an imported file, left out.
    elsewhere: usize,
    feeds: Vec<(String, Fetch)>,
}

pub(super) enum Fetch {
    Fresh {
        title: Option<String>,
        videos: Vec<FeedVideo>,
        fresh_until: i64,
        etag: Option<String>,
        modified: Option<String>,
    },
    Unchanged {
        fresh_until: i64,
    },
    /// YouTube answered that it has no such channel: closed, removed, or never there.
    Gone,
    /// No answer worth the name: YouTube in trouble.
    Failed(String),
    /// No connection.
    Unreached(String),
}

/// One channel's feed as last fetched.
#[derive(Default, Serialize, Deserialize)]
struct FeedState {
    title: Option<String>,
    fresh_until: i64,
    etag: Option<String>,
    modified: Option<String>,
    videos: Vec<FeedVideo>,
}

/// What a status lookup said about one upload.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Known {
    length: Option<u32>,
    live: Option<LiveStatus>,
    checked: i64,
    starts: Option<i64>,
}

/// When a video's status may be asked again after a run that did not answer for it.
#[derive(Clone, Copy, Default)]
struct Retry {
    missing: u8,
    failed: u8,
    after: i64,
}

struct State {
    ytdlp: YtDlp,
    http: reqwest::Client,
    store: Store,
    publish: Publish,
    inbox: mpsc::UnboundedSender<Message>,
    membership: Arc<Saved>,
    channels: Vec<Channel>,
    feeds: HashMap<String, FeedState>,
    known: HashMap<String, Known>,
    // Positions in channels and their feeds, rebuilt together with the previews.
    order: HashMap<ListId, Vec<(usize, usize)>>,
    refresh: Refresh,
    /// How many refreshes in a row had no connection.
    offline: u8,
    refresh_jobs: Vec<u64>,
    checking: HashSet<String>,
    retry: HashMap<String, Retry>,
    batches: usize,
    /// How many runs in a row YouTube throttled, and when lookups may start again.
    throttled: (u8, i64),
    known_changed: bool,
}

#[derive(PartialEq, Eq)]
enum Refresh {
    WaitingForPlayer,
    Idle,
    Running { again: bool },
    Failed(Failure),
}

pub(super) fn start(
    ytdlp: YtDlp,
    http: reqwest::Client,
    store: Store,
    publish: Publish,
    child: bool,
) -> mpsc::UnboundedSender<Message> {
    let (inbox, mut messages) = mpsc::unbounded_channel();
    let membership = match Saved::open(&store).and_then(|saved| Ok((saved.revision()?, saved))) {
        Ok((revision, saved)) => {
            publish.subscriptions.send_replace(Some(revision));
            Arc::new(saved)
        }
        Err(failure) => {
            tokio::spawn(unavailable(publish, messages, failure));
            return inbox;
        }
    };
    let mut state = State {
        membership,
        channels: Vec::new(),
        feeds: store.load(Place::Cache, FEEDS).unwrap_or_default(),
        known: store.load(Place::Cache, VIDEOS).unwrap_or_default(),
        order: HashMap::new(),
        ytdlp,
        http,
        store,
        publish,
        inbox: inbox.clone(),
        refresh: if child {
            Refresh::WaitingForPlayer
        } else {
            Refresh::Idle
        },
        offline: 0,
        refresh_jobs: Vec::new(),
        checking: HashSet::new(),
        retry: HashMap::new(),
        batches: 0,
        throttled: (0, 0),
        known_changed: false,
    };
    tokio::spawn(async move {
        state.update_channels();
        state.publish_all();
        if child {
            // Give the first exchange a chance to remove stale channels before
            // fetching feeds. Older players never send one.
            let inbox = state.inbox.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let _ = inbox.send(Message::FirstRefresh);
            });
        } else {
            state.start_refresh(false);
            state.start_checks();
        }
        while let Some(message) = messages.recv().await {
            state.handle(message);
        }
    });
    inbox
}

/// Keep an unreadable document out of every write path, including feed updates.
async fn unavailable(
    publish: Publish,
    mut messages: mpsc::UnboundedReceiver<Message>,
    failure: Failure,
) {
    let view = YouTube {
        channels: Vec::new(),
        refresh: Activity::Failed {
            failure: failure.clone(),
        },
    };
    let lists = [ListId::YouTubeSubscriptions, ListId::YouTubeLive].map(|id| {
        (
            id,
            ListStatus::Failed {
                failure: failure.clone(),
            },
            Vec::new(),
        )
    });
    publish.youtube(Some(view), lists.into());
    while let Some(message) = messages.recv().await {
        match message {
            Message::Command(_, job) => publish.job(job, Err(failure.clone())),
            #[cfg(target_os = "linux")]
            Message::Confirmed(_, job) => publish.job(job, Err(failure.clone())),
            Message::Exchange(request) => {
                let _ = request.reply.send(Err(ExchangeError::Unavailable));
            }
            _ => {}
        }
    }
}

impl State {
    fn handle(&mut self, message: Message) {
        match message {
            Message::Command(command, job) => self.command(command, job),
            Message::Browse {
                list,
                offset,
                hide_shorts,
                reply,
            } => {
                let all = self.order.get(&list).map(Vec::as_slice).unwrap_or_default();
                let kept: Vec<_> = all
                    .iter()
                    .filter(|&&index| !(hide_shorts && self.is_short(index)))
                    .copied()
                    .collect();
                let mut page = Page::slice(&kept, offset, |&index| {
                    let (entry, id) = self.row(index)?;
                    Some(Card::video(entry, format!("{NAME}.{id}")))
                });
                page.empty = if kept.len() < all.len() {
                    words::ONLY_SHORTS.into()
                } else {
                    text::list_empty(list)
                };
                let _ = reply.send(page);
            }
            #[cfg(target_os = "linux")]
            Message::Confirmed(choice, job) => match choice {
                super::Confirmed::Import(parsed) => self.import(async { Ok(parsed) }, job),
                super::Confirmed::Channel { channel, revision } => {
                    if self
                        .publish
                        .subscriptions
                        .borrow()
                        .as_ref()
                        .is_none_or(|r| r.revision != revision)
                    {
                        self.publish.job(
                            job,
                            Err(Failure::new(crate::Reason::Failed, text::setup::CHANGED)),
                        );
                        return;
                    }
                    let seen = self.membership.clone();
                    let outcome = self.added(Added::one(channel), Some(&seen));
                    self.publish.job(job, outcome);
                }
            },
            Message::Exchange(request) => {
                let result = self.exchange(request.incoming, request.permission);
                let _ = request.reply.send(result);
            }
            Message::FirstRefresh => self.first_refresh(),
            Message::Tick => {
                if self.refresh == Refresh::WaitingForPlayer {
                    return;
                }
                self.start_refresh(false);
                self.start_checks();
                if self.known_changed {
                    self.known_changed = false;
                    self.forget_unlisted();
                    self.store.save_later(Place::Cache, VIDEOS, &self.known);
                }
            }
            Message::Fetched(seen, results) => self.fetched(&seen, results),
            Message::Checked { asked, found } => self.checked(asked, found),
            Message::Added { job, seen, result } => {
                let outcome = result.and_then(|added| self.added(added, seen.as_deref()));
                self.publish.job(job, outcome);
            }
        }
    }

    fn first_refresh(&mut self) {
        if self.refresh == Refresh::WaitingForPlayer {
            self.refresh = Refresh::Idle;
            self.start_refresh(false);
            self.start_checks();
        }
    }

    fn exchange(
        &mut self,
        incoming: Contribution,
        permission: Permission,
    ) -> Result<Committed, ExchangeError> {
        let next = self.membership.joined(incoming);
        if !permission.current() {
            return Err(ExchangeError::Revoked);
        }
        let changed = self.save(next?).map_err(|_| ExchangeError::Unavailable)?;
        if changed {
            self.publish_all();
        }
        if self.refresh == Refresh::WaitingForPlayer {
            self.first_refresh();
        } else if changed {
            self.start_refresh(false);
        }
        let state = self
            .publish
            .subscriptions
            .borrow()
            .clone()
            .ok_or(ExchangeError::Unavailable)?;
        Ok(Committed {
            state,
            record: self.membership.record.clone(),
        })
    }

    fn commit(&mut self, record: Record, names: &[Channel]) -> Result<bool, Failure> {
        let next = self.membership.merged(record, names)?;
        self.save(next)
    }

    /// Only a successful save can change the list or invalidate its cached feeds.
    fn save(&mut self, next: Saved) -> Result<bool, Failure> {
        let changed = next.record != self.membership.record;
        if !changed && next.group == self.membership.group {
            return Ok(false);
        }
        let revision = next.revision()?;
        next.save(&self.store)?;
        self.membership = Arc::new(next);
        self.publish.subscriptions.send_replace(Some(revision));
        if changed {
            self.update_channels();
        }
        Ok(changed)
    }

    fn update_channels(&mut self) {
        let before = self.feeds.len();
        self.feeds.retain(|id, _| self.membership.contains(id));
        if before != self.feeds.len() {
            self.store.save_later(Place::Cache, FEEDS, &self.feeds);
        }
        self.channels = self.membership.channels().collect();
        for channel in &mut self.channels {
            if channel.title == channel.id
                && let Some(title) = self.feeds.get(&channel.id).and_then(|f| f.title.as_ref())
            {
                channel.title.clone_from(title);
            }
        }
    }

    fn import(
        &self,
        read: impl Future<Output = Result<import::Parsed, Failure>> + Send + 'static,
        job: u64,
    ) {
        let (ytdlp, inbox) = (self.ytdlp.clone(), self.inbox.clone());
        tokio::spawn(async move {
            let result = match read.await {
                Ok(parsed) => import_channels(&ytdlp, parsed).await,
                Err(failure) => Err(failure),
            };
            let _ = inbox.send(Message::Added {
                job,
                seen: None,
                result,
            });
        });
    }

    fn command(&mut self, command: YouTubeCommand, job: u64) {
        match command {
            YouTubeCommand::Import { path } => self.import(read_import(path), job),
            YouTubeCommand::AddChannel { link } => {
                let seen = Some(self.membership.clone());
                let (ytdlp, http, inbox) =
                    (self.ytdlp.clone(), self.http.clone(), self.inbox.clone());
                tokio::spawn(async move {
                    let result = add_one(&ytdlp, &http, &link).await;
                    let _ = inbox.send(Message::Added { job, seen, result });
                });
            }
            YouTubeCommand::RemoveChannel { id } => {
                let Some(channel) = self.channels.iter().find(|c| c.id == id) else {
                    self.publish.job(job, Err(text::not_subscribed()));
                    return;
                };
                let title = channel.title.clone();
                let result = Record::removal(id).and_then(|record| self.commit(record, &[]));
                if result.is_ok() {
                    self.publish_all();
                }
                self.publish
                    .job(job, result.map(|_| text::channel_removed(&title)));
            }
            YouTubeCommand::Refresh => {
                if self.channels.is_empty() {
                    self.publish.job(job, Err(text::no_channels()));
                    return;
                }
                self.refresh_jobs.push(job);
                self.start_refresh(true);
            }
        }
    }

    fn start_refresh(&mut self, everything: bool) {
        if let Refresh::Running { again } = &mut self.refresh {
            *again |= everything;
            return;
        }
        let now = time::now();
        let due: Vec<(String, Option<String>, Option<String>)> = self
            .channels
            .iter()
            .filter_map(|channel| {
                let feed = self.feeds.get(&channel.id);
                let stale = everything || feed.is_none_or(|f| f.fresh_until <= now);
                stale.then(|| {
                    (
                        channel.id.clone(),
                        feed.and_then(|f| f.etag.clone()),
                        feed.and_then(|f| f.modified.clone()),
                    )
                })
            })
            .collect();
        if due.is_empty() {
            return;
        }
        log::info(format_args!("fetching {} YouTube feeds", due.len()));
        self.refresh = Refresh::Running { again: false };
        self.publish_all();
        let (http, inbox) = (self.http.clone(), self.inbox.clone());
        let seen = self.membership.clone();
        tokio::spawn(async move {
            let results = fetch_all(&http, due).await;
            let _ = inbox.send(Message::Fetched(seen, results));
        });
    }

    fn fetched(&mut self, seen: &Saved, mut results: Vec<(String, Fetch)>) {
        results.retain(|(id, _)| self.membership.still_present(id, seen));
        let again =
            !self.channels.is_empty() && matches!(self.refresh, Refresh::Running { again: true });
        let total = results.len();
        // A channel that is gone is an answer. Only a round with no answer at all says the
        // connection is down.
        let unanswered = results
            .iter()
            .all(|(_, fetch)| matches!(fetch, Fetch::Failed(_) | Fetch::Unreached(_)));
        let offline = total > 0
            && results
                .iter()
                .all(|(_, fetch)| matches!(fetch, Fetch::Unreached(_)));
        let retry = if offline {
            self.offline = self.offline.saturating_add(1);
            let retry = gap(RETRY_OFFLINE, self.offline).min(RETRY_FAILED);
            let inbox = self.inbox.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(retry as u64)).await;
                let _ = inbox.send(Message::Tick);
            });
            retry
        } else {
            self.offline = 0;
            RETRY_FAILED
        };
        let failed = self.merge_feeds(results, retry);
        self.refresh = if unanswered && total > 0 {
            Refresh::Failed(text::refresh_failed())
        } else {
            Refresh::Idle
        };
        log::info(format_args!(
            "{} feeds fetched, {failed} failed",
            total - failed
        ));
        // A refresh asked for while another ran is answered by the full one that follows.
        let jobs = if again {
            Vec::new()
        } else {
            std::mem::take(&mut self.refresh_jobs)
        };
        for job in jobs {
            match &self.refresh {
                Refresh::Failed(failure) => self.publish.job(job, Err(failure.clone())),
                _ => self
                    .publish
                    .job(job, Ok(text::refreshed(total - failed, failed))),
            }
        }
        self.publish_all();
        self.start_checks();
        // A merge may have added channels while this round was running.
        self.start_refresh(again);
    }

    /// Takes in fetched feeds; returns how many were not updated. Those that failed are due
    /// again after `retry` seconds.
    fn merge_feeds(&mut self, results: Vec<(String, Fetch)>, retry: i64) -> usize {
        let now = time::now();
        let mut failed = 0;
        for (id, fetch) in results {
            let feed = self.feeds.entry(id.clone()).or_default();
            match fetch {
                Fetch::Fresh {
                    title,
                    videos,
                    fresh_until,
                    etag,
                    modified,
                } => {
                    *feed = FeedState {
                        title: title
                            .filter(|s| !s.is_empty())
                            .or_else(|| feed.title.take()),
                        fresh_until,
                        etag,
                        modified,
                        videos,
                    };
                }
                Fetch::Unchanged { fresh_until } => feed.fresh_until = fresh_until,
                Fetch::Gone => {
                    log::warn(format_args!("feed of {id}: YouTube has no such channel"));
                    feed.fresh_until = now + RETRY_GONE;
                    failed += 1;
                }
                Fetch::Failed(why) | Fetch::Unreached(why) => {
                    log::warn(format_args!("feed of {id}: {why}"));
                    feed.fresh_until = now + retry;
                    failed += 1;
                }
            }
        }
        self.update_channels();
        self.store.save_later(Place::Cache, FEEDS, &self.feeds);
        failed
    }

    fn start_checks(&mut self) {
        if time::now() < self.throttled.1 {
            return;
        }
        let due = due_checks(
            &self.feeds,
            &self.known,
            &self.checking,
            &self.retry,
            time::now(),
        );
        for batch in due.chunks(BATCH) {
            if self.batches >= BATCHES_AT_ONCE {
                break;
            }
            self.batches += 1;
            self.checking.extend(batch.iter().cloned());
            let asked = batch.to_vec();
            log::info(format_args!(
                "asking for the status of {} videos",
                asked.len()
            ));
            let (ytdlp, inbox) = (self.ytdlp.clone(), self.inbox.clone());
            tokio::spawn(async move {
                let found = ytdlp.statuses(&asked).await;
                let _ = inbox.send(Message::Checked { asked, found });
            });
        }
    }

    fn checked(&mut self, asked: Vec<String>, answer: Result<Statuses, Failure>) {
        self.batches -= 1;
        for id in &asked {
            self.checking.remove(id);
        }
        let now = time::now();
        let Statuses {
            found,
            unreadable,
            throttled,
        } = match answer {
            Ok(statuses) => statuses,
            Err(failure) => {
                log::warn(format_args!("status lookups: {failure}"));
                Statuses {
                    found: Vec::new(),
                    unreadable: Vec::new(),
                    throttled: false,
                }
            }
        };
        // Runs that were already under way when one was throttled count once.
        if throttled && now >= self.throttled.1 {
            let times = self.throttled.0.saturating_add(1);
            let pause = gap(THROTTLED_GAP, times).min(THROTTLED_GAP_MAX);
            log::info(format_args!("no status lookups for {pause} s"));
            self.throttled = (times, now + pause);
        } else if !found.is_empty() {
            self.throttled.0 = 0;
        }
        for video in &found {
            self.retry.remove(&video.id);
            self.known.insert(
                video.id.clone(),
                Known {
                    length: video.length(),
                    live: video.live(),
                    checked: now,
                    starts: video.release_timestamp,
                },
            );
        }
        // What yt-dlp says it cannot read (private, removed, not processed yet) is asked again
        // a few times, further apart each time, then left without details. What got no
        // answer at all (no network, throttled) waits and is asked again, without limit.
        for id in asked {
            if found.iter().any(|video| video.id == id) {
                continue;
            }
            let retry = self.retry.entry(id.clone()).or_default();
            if !unreadable.contains(&id) {
                retry.failed = retry.failed.saturating_add(1);
                retry.after = now + gap(FAILED_GAP, retry.failed).min(FAILED_GAP_MAX);
                continue;
            }
            retry.missing += 1;
            if retry.missing < MISSING_TRIES {
                retry.after = now + gap(MISSING_GAP, retry.missing);
                continue;
            }
            self.retry.remove(&id);
            self.known.insert(
                id,
                Known {
                    length: None,
                    live: None,
                    checked: now,
                    starts: None,
                },
            );
        }
        self.known_changed = true;
        self.publish_lists();
        self.start_checks();
    }

    /// Drops what is known of videos no feed has listed for a long time.
    fn forget_unlisted(&mut self) {
        let listed: HashSet<&str> = self
            .feeds
            .values()
            .flat_map(|feed| feed.videos.iter().map(|video| video.id.as_str()))
            .collect();
        let now = time::now();
        self.known
            .retain(|id, known| listed.contains(id.as_str()) || now - known.checked < KNOWN_GRACE);
        self.retry.retain(|id, _| listed.contains(id.as_str()));
    }

    fn added(&mut self, added: Added, seen: Option<&Saved>) -> Result<String, Failure> {
        let before = self.channels.len();
        let record = Record::additions(&added.channels, seen)?;
        let changed = self.commit(record, &added.channels)?;
        let new = self.channels.len() - before;
        let skipped = added
            .channels
            .iter()
            .filter(|c| !self.membership.contains(&c.id))
            .count();
        if seen.is_some() && skipped != 0 {
            return Err(text::removed_during_add());
        }
        if changed {
            if !added.feeds.is_empty() {
                self.merge_feeds(added.feeds, RETRY_FAILED);
            }
            self.publish_all();
            self.start_refresh(false);
            self.start_checks();
        }
        Ok(text::channels_added(
            new,
            added.duplicates + added.channels.len() - new - skipped,
            skipped,
            added.unresolved,
            added.elsewhere,
            seen.and_then(|_| added.channels.first())
                .map(|c| c.title.as_str()),
        ))
    }

    fn publish_all(&mut self) {
        let mut channels = self.channels.clone();
        channels.sort_by_cached_key(|c| c.title.to_lowercase());
        let refresh = match &self.refresh {
            Refresh::Idle | Refresh::WaitingForPlayer => Activity::Idle,
            Refresh::Running { .. } => Activity::Working {
                message: text::refreshing(self.channels.len()),
            },
            Refresh::Failed(failure) => Activity::Failed {
                failure: failure.clone(),
            },
        };
        let lists = self.lists();
        self.publish
            .youtube(Some(YouTube { channels, refresh }), lists);
    }

    fn publish_lists(&mut self) {
        let lists = self.lists();
        self.publish.youtube(None, lists);
    }

    fn row(&self, (channel, video): (usize, usize)) -> Option<(Entry, &str)> {
        let channel = self.channels.get(channel)?;
        let video = self.feeds.get(&channel.id)?.videos.get(video)?;
        Some((
            entry(video, self.known.get(&video.id), channel)?,
            &channel.id,
        ))
    }

    fn is_short(&self, (channel, video): (usize, usize)) -> bool {
        self.channels
            .get(channel)
            .and_then(|channel| self.feeds.get(&channel.id)?.videos.get(video))
            .is_some_and(|video| video.short)
    }

    fn lists(&mut self) -> Vec<(ListId, ListStatus, Vec<Entry>)> {
        self.order = lists(&self.channels, &self.feeds, &self.known);
        let status = |entries: &[Entry]| {
            if self.channels.is_empty() {
                ListStatus::Needs {
                    message: text::youtube_needs_channels(),
                }
            } else if entries.is_empty() && matches!(self.refresh, Refresh::Running { .. }) {
                ListStatus::Loading
            } else if let Refresh::Failed(failure) = &self.refresh {
                ListStatus::Failed {
                    failure: failure.clone(),
                }
            } else {
                ListStatus::Ready
            }
        };
        self.order
            .iter()
            .map(|(&id, indices)| {
                let preview: Vec<_> = indices
                    .iter()
                    .take(PREVIEW)
                    .filter_map(|&i| self.row(i).map(|r| r.0))
                    .collect();
                (id, status(&preview), preview)
            })
            .collect()
    }
}

/// Which uploads need a status lookup now, newest first.
fn due_checks(
    feeds: &HashMap<String, FeedState>,
    known: &HashMap<String, Known>,
    checking: &HashSet<String>,
    retry: &HashMap<String, Retry>,
    now: i64,
) -> Vec<String> {
    let mut due: Vec<&FeedVideo> = feeds
        .values()
        .flat_map(|feed| &feed.videos)
        .filter(|video| !checking.contains(&video.id))
        .filter(|video| retry.get(&video.id).is_none_or(|r| now >= r.after))
        .filter(|video| match known.get(&video.id) {
            None => now - video.published <= LOOK_UP_WITHIN,
            Some(known) => {
                let since = now - known.checked;
                match known.live {
                    Some(LiveStatus::IsLive) => since >= RECHECK_LIVE,
                    Some(LiveStatus::IsUpcoming) => {
                        since >= RECHECK_UPCOMING
                            && known
                                .starts
                                .is_none_or(|starts| now >= starts - RECHECK_UPCOMING)
                    }
                    Some(LiveStatus::PostLive) => since >= RECHECK_ENDED_STREAM,
                    _ => false,
                }
            }
        })
        .collect();
    due.sort_by_key(|video| Reverse(video.published));
    due.dedup_by(|a, b| a.id == b.id);
    due.into_iter().map(|video| video.id.clone()).collect()
}

/// `first` doubled for every try after the first.
fn gap(first: i64, tries: u8) -> i64 {
    first.saturating_mul(1 << tries.saturating_sub(1).min(16))
}

/// "Latest videos" (newest first, upcoming streams left out) and "Live now".
fn lists(
    channels: &[Channel],
    feeds: &HashMap<String, FeedState>,
    known: &HashMap<String, Known>,
) -> HashMap<ListId, Vec<(usize, usize)>> {
    let mut seen = HashSet::new();
    let mut all = Vec::new();
    for (c, channel) in channels.iter().enumerate() {
        for (v, video) in feeds
            .get(&channel.id)
            .map(|f| f.videos.as_slice())
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            if seen.insert(video.id.as_str()) {
                all.push((video, known.get(&video.id), (c, v)));
            }
        }
    }
    all.sort_by_key(|(video, ..)| Reverse(video.published));
    let live_of = |known: Option<&Known>| known.and_then(|k| k.live);
    let latest = all
        .iter()
        .filter(|(video, known, _)| match live_of(*known) {
            Some(LiveStatus::IsUpcoming) => false,
            // Not looked up yet, and no views: most likely a stream or premiere to come.
            None => known.is_some() || video.views != Some(0),
            _ => true,
        })
        .map(|(_, _, index)| *index)
        .collect();
    let live = all
        .iter()
        .filter(|(_, known, _)| live_of(*known) == Some(LiveStatus::IsLive))
        .map(|(_, _, index)| *index)
        .collect();
    HashMap::from([
        (ListId::YouTubeSubscriptions, latest),
        (ListId::YouTubeLive, live),
    ])
}

fn entry(video: &FeedVideo, known: Option<&Known>, channel: &Channel) -> Option<Entry> {
    let live = known.and_then(|k| k.live);
    Some(Entry {
        id: ItemId::new(NAME, &video.id)?,
        title: video.title.clone(),
        by: if video.author.is_empty() {
            channel.title.clone()
        } else {
            video.author.clone()
        },
        picture: Some(picture(&video.id)),
        length: if live == Some(LiveStatus::IsLive) {
            None
        } else {
            known.and_then(|k| k.length)
        },
        live: live == Some(LiveStatus::IsLive),
        about: match live {
            Some(LiveStatus::IsLive) => About::LiveNow,
            Some(LiveStatus::WasLive | LiveStatus::PostLive) => About::Streamed(video.published),
            _ => About::Uploaded(video.published),
        },
        locator: watch_url(&video.id),
    })
}

async fn fetch_all(
    http: &reqwest::Client,
    due: Vec<(String, Option<String>, Option<String>)>,
) -> Vec<(String, Fetch)> {
    let slots = Arc::new(Semaphore::new(FETCHES_AT_ONCE));
    let mut tasks = JoinSet::new();
    for (id, etag, modified) in due {
        let (http, slots) = (http.clone(), slots.clone());
        tasks.spawn(async move {
            let _slot = slots.acquire_owned().await;
            let fetch = fetch_feed(&http, &id, etag, modified).await;
            (id, fetch)
        });
    }
    tasks.join_all().await
}

/// One feed, conditionally when the last answer gave a validator. YouTube sends none today,
/// so its `max-age` decides how often a feed is fetched.
async fn fetch_feed(
    http: &reqwest::Client,
    id: &str,
    etag: Option<String>,
    modified: Option<String>,
) -> Fetch {
    let mut request = http
        .get(format!(
            "https://www.youtube.com/feeds/videos.xml?channel_id={id}"
        ))
        .timeout(Duration::from_secs(20));
    if let Some(etag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    if let Some(modified) = modified {
        request = request.header(reqwest::header::IF_MODIFIED_SINCE, modified);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(e) => return Fetch::Unreached(e.to_string()),
    };
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let max_age = header(reqwest::header::CACHE_CONTROL)
        .and_then(|value| {
            value
                .split(',')
                .find_map(|part| part.trim().strip_prefix("max-age=")?.parse::<i64>().ok())
        })
        .unwrap_or(0);
    let fresh_until = time::now() + max_age.max(FRESH_AT_LEAST);
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Fetch::Unchanged { fresh_until };
    }
    if matches!(
        response.status(),
        reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
    ) {
        return Fetch::Gone;
    }
    if !response.status().is_success() {
        return Fetch::Failed(format!("HTTP {}", response.status()));
    }
    let (etag, modified) = (
        header(reqwest::header::ETAG),
        header(reqwest::header::LAST_MODIFIED),
    );
    let text = match response.text().await {
        Ok(text) => text,
        Err(e) => return Fetch::Unreached(e.to_string()),
    };
    match feed::parse(&text) {
        Ok(feed) => Fetch::Fresh {
            title: feed.title,
            videos: feed.videos,
            fresh_until,
            etag,
            modified,
        },
        Err(e) => Fetch::Failed(format!("unreadable feed: {e}")),
    }
}

async fn read_import(path: PathBuf) -> Result<import::Parsed, Failure> {
    use tokio::io::AsyncReadExt;
    // Checked before opening too: opening a pipe would wait for a writer.
    let before = tokio::fs::metadata(&path)
        .await
        .map_err(|_| text::import_unreadable())?;
    if !before.is_file() {
        return Err(text::import_not_a_file());
    }
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| text::import_unreadable())?;
    let metadata = file
        .metadata()
        .await
        .map_err(|_| text::import_unreadable())?;
    if !metadata.is_file() {
        return Err(text::import_not_a_file());
    }
    if metadata.len() > IMPORT_LIMIT as u64 {
        return Err(text::import_too_big());
    }
    let mut bytes = Vec::new();
    file.take(IMPORT_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| text::import_unreadable())?;
    let zip = path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("zip"));
    import::parse(bytes, zip).await
}

async fn import_channels(ytdlp: &YtDlp, parsed: import::Parsed) -> Result<Added, Failure> {
    let mut channels = Vec::new();
    let mut to_resolve = Vec::new();
    for item in parsed.channels {
        match item.channel {
            Named::Id(id) => channels.push(Channel {
                title: item.title.unwrap_or_else(|| id.clone()),
                id,
            }),
            Named::User(user) => to_resolve.push(format!("https://www.youtube.com/user/{user}")),
            Named::Link(link) => to_resolve.push(link),
        }
    }
    if to_resolve.iter().any(|link| link.len() > MAX_LINK_BYTES) {
        return Err(text::not_a_channel());
    }
    let resolved = resolve_all(ytdlp, to_resolve).await;
    let unresolved = resolved.iter().filter(|r| r.is_none()).count();
    channels.extend(resolved.into_iter().flatten());
    let before = channels.len();
    let mut seen = HashSet::new();
    channels.retain(|c| seen.insert(c.id.clone()));
    Ok(Added {
        duplicates: parsed.duplicates + before - channels.len(),
        channels,
        unresolved,
        elsewhere: parsed.elsewhere,
        feeds: Vec::new(),
    })
}

async fn resolve_all(ytdlp: &YtDlp, links: Vec<String>) -> Vec<Option<Channel>> {
    let slots = Arc::new(Semaphore::new(RESOLVES_AT_ONCE));
    let mut tasks = JoinSet::new();
    for link in links {
        let (ytdlp, slots) = (ytdlp.clone(), slots.clone());
        tasks.spawn(async move {
            let _slot = slots.acquire_owned().await;
            ytdlp.channel(&link).await.ok().map(|(channel, _)| channel)
        });
    }
    tasks.join_all().await
}

/// One channel from a link, a handle or an id.
pub(super) fn named(link: &str) -> Result<Named, Failure> {
    let link = link.trim();
    if link.len() > MAX_LINK_BYTES {
        return Err(text::not_a_channel());
    }
    let named = if import::is_channel_id(link) {
        Named::Id(link.to_owned())
    } else if let Some(handle) = link.strip_prefix('@') {
        Named::Link(format!("https://www.youtube.com/@{handle}"))
    } else {
        let address = if link.contains("://") {
            link.to_owned()
        } else {
            format!("https://{link}")
        };
        match import::named_by_link(&address) {
            Linked::Channel(named) => named,
            Linked::Elsewhere => return Err(text::not_youtube()),
            Linked::Nothing => return Err(text::not_a_channel()),
        }
    };
    Ok(named)
}

impl Added {
    fn one(channel: Channel) -> Self {
        Self {
            channels: vec![channel],
            duplicates: 0,
            unresolved: 0,
            elsewhere: 0,
            feeds: Vec::new(),
        }
    }
}

async fn add_one(ytdlp: &YtDlp, http: &reqwest::Client, link: &str) -> Result<Added, Failure> {
    let (channel, _) = match named(link)? {
        Named::Id(id) => {
            let fetch = fetch_feed(http, &id, None, None).await;
            let title = match &fetch {
                Fetch::Fresh {
                    title: Some(title), ..
                } => title.clone(),
                Fetch::Gone => return Err(text::channel_not_found()),
                Fetch::Failed(_) | Fetch::Unreached(_) => return Err(text::network()),
                _ => id.clone(),
            };
            let mut added = Added::one(Channel {
                id: id.clone(),
                title,
            });
            added.feeds.push((id, fetch));
            return Ok(added);
        }
        Named::User(user) => {
            ytdlp
                .channel(&format!("https://www.youtube.com/user/{user}"))
                .await?
        }
        Named::Link(link) => ytdlp.channel(&link).await?,
    };
    Ok(Added::one(channel))
}
