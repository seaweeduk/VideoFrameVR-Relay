//! The outside tools: getting them, keeping them current, running them.
//!
//! [`Tools`] installs yt-dlp (with Deno) and Streamlink on first use, checks for newer
//! versions at start and daily, and runs them with their own config ignored, a private cache,
//! a time limit and their stderr kept for the log. An update is built beside the working
//! version, checked, and only then made current; the version before it is kept for a
//! roll-back. Each tool waits for its own lookups. Only Streamlink waits for live feeds.

pub(crate) mod install;
pub(crate) mod process;
pub(crate) mod streamlink;
pub(crate) mod ytdlp;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex, Notify, OwnedMutexGuard, RwLock, Semaphore, watch};
use tokio::time::Instant;

use crate::log;
use crate::model::{Failure, Reason, ToolsState};
use crate::text;
use install::{Active, Env, Layout, StageError, Tool};
use process::Ran;

const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// A failed lookup asks for an update at most this often.
const RESCUE_EVERY: Duration = Duration::from_secs(60 * 60);
const RETRY_INSTALL: [u64; 5] = [15, 30, 60, 300, 900];
/// How long a lookup waits for a first install to finish.
const WAIT_FOR_INSTALL: Duration = Duration::from_secs(300);

/// After an update could not be proved either way (no network, or the sites not
/// answering), it is tried again after these pauses in seconds, then daily.
const RETRY_UPDATE: [u64; 6] = [60, 300, 900, 1800, 3600, 4 * 3600];
const PROOF_LIMIT: Duration = Duration::from_secs(30);

/// Videos that prove yt-dlp plays YouTube, tried in turn until one works, so that no one
/// video going away can stop updates: long-lived uploads from unrelated channels (a Blender
/// film, YouTube's first video, a music video).
const PROOF_VIDEOS: [&str; 3] = [
    "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
    "https://www.youtube.com/watch?v=jNQXAC9IVRw",
    "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
];
/// Channels that prove Streamlink reads Twitch, tried in turn. A channel that is live proves
/// it finds streams; when none is, Streamlink saying a channel has no stream proves it still
/// gets answers from Twitch.
const PROOF_CHANNELS: [&str; 2] = [
    "https://www.twitch.tv/forsen",
    "https://www.twitch.tv/twitch",
];
/// While a feed plays, a due update waits this long and asks again.
const UPDATE_WAITS: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
pub(crate) struct Tools(Arc<Inner>);

struct Inner {
    layout: Layout,
    log: log::Log,
    http: reqwest::Client,
    preparing: Mutex<()>,
    ytdlp: Slot,
    streamlink: Slot,
    state: watch::Sender<ToolsState>,
    now: Semaphore,
    background: Semaphore,
    playing: Arc<AtomicUsize>,
}

struct Slot {
    active: RwLock<Option<Active>>,
    state: watch::Sender<ToolsState>,
    /// Held through a check, including any trial of the previous version.
    upkeep: Arc<Mutex<Upkeep>>,
    wake: Notify,
}

impl Slot {
    fn new(active: Option<Active>) -> Self {
        let state = if active.is_some() {
            ToolsState::Ready {}
        } else {
            ToolsState::Checking
        };
        Self {
            active: RwLock::new(active),
            state: watch::Sender::new(state),
            upkeep: Arc::default(),
            wake: Notify::new(),
        }
    }
}

/// Counts as a playing feed while held.
pub(crate) struct Playing(Arc<AtomicUsize>);

impl Drop for Playing {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Upkeep {
    next_check: Option<Instant>,
    retries: usize,
    last_rescue: Option<Instant>,
}

/// Lookups the user is waiting for go before background ones.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Priority {
    Now,
    Background,
}

/// What an update check found.
#[derive(Debug)]
enum Checked {
    Current,
    Switched,
    Refused,
    Unproven,
    Playing,
}

fn version(env: &Env) -> &str {
    let v = env.version.as_str();
    if v.len() <= 32
        && v.split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        v
    } else {
        "unknown"
    }
}

/// What asking for an update after a failure did.
enum Rescue<'a> {
    Updated,
    TryPrevious(Previous<'a>),
    Nothing,
}

struct Previous<'a> {
    tools: &'a Tools,
    tool: Tool,
    env: Env,
    _upkeep: OwnedMutexGuard<Upkeep>,
}

impl Previous<'_> {
    async fn roll_back(&self) {
        let mut active = self.tools.slot(self.tool).active.write().await;
        let Some(pair) = active.as_mut() else { return };
        let Some(previous) = &mut pair.previous else {
            return;
        };
        if self.tools.playing(self.tool) {
            return;
        }
        let name = self.tool.name();
        let old = &pair.current.version;
        let new = &previous.version;
        if let Err(e) = self
            .tools
            .0
            .layout
            .activate(self.tool, previous, Some(&pair.current))
        {
            self.tools.0.log.record(format!("{name} rollback failed"));
            log::warn(format_args!("can't roll back {name} {old} -> {new}: {e}"));
            return;
        }
        log::warn(format_args!("rolling back {name} {old} -> {new}"));
        self.tools
            .0
            .log
            .record(format!("{name} rolled back to {}", version(previous)));
        std::mem::swap(&mut pair.current, previous);
    }
}

impl Tools {
    /// Reads what is installed and starts looking after the tools in the background.
    pub(crate) fn start(
        dir: &Path,
        http: reqwest::Client,
        child: bool,
        playing: Arc<AtomicUsize>,
        log: log::Log,
    ) -> Tools {
        let layout = Layout::new(dir, child);
        let ytdlp = layout.active(Tool::YtDlp);
        let streamlink = layout.active(Tool::Streamlink);
        for (tool, active) in [(Tool::YtDlp, &ytdlp), (Tool::Streamlink, &streamlink)] {
            let state = active
                .as_ref()
                .map_or("not installed", |a| version(&a.current));
            log.record(format!("{} {state}; checking for updates", tool.name()));
        }
        let state = if ytdlp.is_some() && streamlink.is_some() {
            ToolsState::Ready {}
        } else {
            ToolsState::Checking
        };
        let tools = Tools(Arc::new(Inner {
            layout,
            log,
            http,
            preparing: Mutex::default(),
            ytdlp: Slot::new(ytdlp),
            streamlink: Slot::new(streamlink),
            state: watch::Sender::new(state),
            now: Semaphore::new(4),
            background: Semaphore::new(3),
            playing,
        }));
        for tool in [Tool::YtDlp, Tool::Streamlink] {
            tokio::spawn(tools.clone().look_after(tool));
        }
        tools
    }

    fn slot(&self, tool: Tool) -> &Slot {
        match tool {
            Tool::YtDlp => &self.0.ytdlp,
            Tool::Streamlink => &self.0.streamlink,
        }
    }

    fn publish(&self, tool: Tool, state: ToolsState) {
        self.slot(tool).state.send_replace(state);
        self.0.state.send_if_modified(|shown| {
            let yt = self.0.ytdlp.state.borrow();
            let sl = self.0.streamlink.state.borrow();
            let progress = |s: &ToolsState| match s {
                ToolsState::Ready {} => (0, 0),
                ToolsState::Checking => (1, 0),
                ToolsState::Installing { step, .. } => (2, *step),
                ToolsState::Failed { .. } => (3, 0),
            };
            let next = if progress(&yt) > progress(&sl) {
                &*yt
            } else {
                &*sl
            };
            if shown == next {
                return false;
            }
            shown.clone_from(next);
            true
        });
    }

    pub(crate) fn states(&self) -> watch::Receiver<ToolsState> {
        self.0.state.subscribe()
    }

    /// Look for a newer version now (or retry a failed install now).
    pub(crate) fn check_now(&self) {
        self.0.log.record("tool update requested");
        for slot in [&self.0.ytdlp, &self.0.streamlink] {
            if let Ok(mut upkeep) = slot.upkeep.try_lock() {
                upkeep.next_check = None;
                slot.wake.notify_one();
            }
        }
    }

    /// Runs yt-dlp with `args` once the tools are ready.
    async fn ytdlp(
        &self,
        args: &[String],
        priority: Priority,
        limit: Duration,
    ) -> Result<(String, Ran), Failure> {
        self.ytdlp_until(args, priority, limit, |_| false).await
    }

    /// The same, stopped as soon as `stop` says yes to a line yt-dlp prints on stderr.
    async fn ytdlp_until(
        &self,
        args: &[String],
        priority: Priority,
        limit: Duration,
        stop: fn(&str) -> bool,
    ) -> Result<(String, Ran), Failure> {
        self.wait_until_ready(Tool::YtDlp).await?;
        let _slot = match priority {
            Priority::Now => self.0.now.acquire().await,
            Priority::Background => self.0.background.acquire().await,
        }
        .map_err(|_| text::tools_broken())?;
        let active = self.0.ytdlp.active.read().await;
        let env = &active.as_ref().ok_or_else(text::tools_broken)?.current;
        Ok((env.name.clone(), self.run_in(env, args, limit, stop).await?))
    }

    fn hold_feed(&self) -> Playing {
        self.0.playing.fetch_add(1, Ordering::Relaxed);
        Playing(self.0.playing.clone())
    }

    fn streamlink_command(
        &self,
        env: &Env,
        site: streamlink::Site,
        args: &[String],
    ) -> tokio::process::Command {
        let cache = self.0.layout.streamlink_cache();
        let program = env.program(Tool::Streamlink);
        let mut command = self.0.layout.command(&program);
        command
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env_remove("PYTHONPATH")
            .env_remove("PYTHONHOME")
            // Where Streamlink keeps its cache: XDG_CACHE_HOME, or APPDATA on Windows.
            .env("XDG_CACHE_HOME", &cache)
            .env("APPDATA", &cache)
            .args([
                "--no-config",
                "--no-plugin-sideloading",
                "--loglevel",
                "info",
            ]);
        match site {
            streamlink::Site::Twitch => {
                command.arg("--webbrowser-headless=true");
            }
            streamlink::Site::Web => {
                // Keep Streamlink from finding a system muxer. Our tools don't include one.
                command
                    .args(["--webbrowser=false", "--ffmpeg-ffmpeg"])
                    .arg(program.with_file_name("ffmpeg"));
            }
        }
        command.args(args);
        command
    }

    fn playing(&self, tool: Tool) -> bool {
        tool == Tool::Streamlink && self.0.playing.load(Ordering::Relaxed) > 0
    }

    async fn rescue(&self, tool: Tool, failed: &str) -> Rescue<'_> {
        let slot = self.slot(tool);
        let mut upkeep = slot.upkeep.clone().lock_owned().await;
        if self.playing(tool) {
            return Rescue::Nothing;
        }
        // A concurrent check may already have replaced the version that failed.
        if slot
            .active
            .read()
            .await
            .as_ref()
            .is_some_and(|a| a.current.name != failed)
        {
            return Rescue::Updated;
        }
        if upkeep
            .last_rescue
            .is_some_and(|at| at.elapsed() < RESCUE_EVERY)
        {
            return Rescue::Nothing;
        }
        upkeep.last_rescue = Some(Instant::now());
        self.0.log.record(format!(
            "{} lookup failed; checking for updates",
            tool.name()
        ));
        // A short playback deadline must not cancel a download or leave a half-built
        // environment. Only the check continues if the caller stops waiting.
        let tools = self.clone();
        let check = tokio::spawn(async move {
            let result = tools.check(tool, &mut upkeep).await;
            tools.slot(tool).wake.notify_one();
            (result, upkeep)
        });
        let Ok((result, upkeep)) = check.await else {
            return Rescue::Nothing;
        };
        match result {
            Ok(Checked::Switched) => Rescue::Updated,
            Ok(Checked::Current | Checked::Refused) => {
                let active = slot.active.read().await;
                let Some(env) = active.as_ref().and_then(|a| a.previous.clone()) else {
                    return Rescue::Nothing;
                };
                Rescue::TryPrevious(Previous {
                    tools: self,
                    tool,
                    env,
                    _upkeep: upkeep,
                })
            }
            _ => Rescue::Nothing,
        }
    }

    async fn run_in(
        &self,
        env: &Env,
        args: &[String],
        limit: Duration,
        stop: fn(&str) -> bool,
    ) -> Result<Ran, Failure> {
        let mut command = self.0.layout.command(&env.program(Tool::YtDlp));
        command
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .env_remove("PYTHONPATH")
            .env_remove("PYTHONHOME")
            .args([
                "--ignore-config",
                "--no-plugin-dirs",
                "--no-progress",
                "--no-js-runtimes",
            ])
            .arg("--js-runtimes")
            .arg(format!("deno:{}", env.deno().display()))
            .arg("--cache-dir")
            .arg(self.0.layout.ytdlp_cache())
            .args(args);
        process::run_until(command, limit, stop).await.map_err(|e| {
            log::warn(format_args!("yt-dlp {}: {e}", args.join(" ")));
            match e {
                process::RunError::TimedOut => text::lookup_timed_out(),
                _ => text::tools_broken(),
            }
        })
    }

    async fn wait_until_ready(&self, tool: Tool) -> Result<(), Failure> {
        let mut states = self.slot(tool).state.subscribe();
        let wait = states.wait_for(|state| {
            matches!(state, ToolsState::Ready { .. } | ToolsState::Failed { .. })
        });
        match tokio::time::timeout(WAIT_FOR_INSTALL, wait).await {
            Ok(Ok(state)) => match &*state {
                ToolsState::Failed { failure } => Err(failure.clone()),
                _ => Ok(()),
            },
            _ => Err(text::tools_still_installing()),
        }
    }

    /// The background loop: install when nothing works yet, retry with growing pauses, check
    /// for updates daily.
    async fn look_after(self, tool: Tool) {
        let slot = self.slot(tool);
        loop {
            let next = {
                let mut upkeep = slot.upkeep.lock().await;
                if upkeep.next_check.is_none_or(|at| at <= Instant::now()) {
                    let _ = self.check(tool, &mut upkeep).await;
                }
                upkeep.next_check.unwrap_or_else(Instant::now)
            };
            tokio::select! {
                () = tokio::time::sleep_until(next) => {}
                () = slot.wake.notified() => {}
            }
        }
    }

    async fn check(&self, tool: Tool, upkeep: &mut Upkeep) -> Result<Checked, StageError> {
        let name = tool.name();
        let current = self
            .slot(tool)
            .active
            .read()
            .await
            .as_ref()
            .map(|a| a.current.clone());
        let result = if self.playing(tool) {
            Ok(Checked::Playing)
        } else {
            self.update(tool, current.as_ref(), upkeep.retries > 0)
                .await
        };
        let retry = match &result {
            Err(e) if current.is_none() => {
                log::warn(format_args!("installing {name}: {e}"));
                let failure = match e {
                    StageError::Offline(_) => text::tools_offline(),
                    StageError::Unsupported => text::tools_unsupported(),
                    StageError::Broken(_) => text::tools_install_failed(),
                };
                self.publish(tool, ToolsState::Failed { failure });
                Some(&RETRY_INSTALL[..])
            }
            Err(e) => {
                log::warn(format_args!("{name} update check: {e}"));
                matches!(e, StageError::Offline(_)).then_some(&RETRY_UPDATE[..])
            }
            Ok(Checked::Unproven) => Some(&RETRY_UPDATE[..]),
            _ => None,
        };
        let pause = if let Some(pauses) = retry {
            let seconds = pauses[upkeep.retries.min(pauses.len() - 1)];
            upkeep.retries += 1;
            log::info(format_args!("checking {name} again in {seconds} s"));
            Duration::from_secs(seconds)
        } else if matches!(result, Ok(Checked::Playing)) {
            log::info(format_args!("{name} update waits until playback ends"));
            UPDATE_WAITS
        } else {
            upkeep.retries = 0;
            CHECK_EVERY
        };
        upkeep.next_check = Some(Instant::now() + pause);
        let outcome = match &result {
            Ok(checked) => format!("{checked:?}"),
            Err(StageError::Offline(_)) => "failed: offline".into(),
            Err(StageError::Unsupported) => "failed: unsupported platform".into(),
            Err(StageError::Broken(_)) => "failed: installation error".into(),
        };
        self.0.log.record(format!(
            "{name} update {outcome}; next check in {}s",
            pause.as_secs()
        ));
        result
    }

    /// The two tools share uv and Python, so one at a time. An update needs this too: Relay
    /// may have moved to another uv since the last one.
    async fn prepare(&self, tool: Tool, first: bool) -> Result<(), StageError> {
        let layout = &self.0.layout;
        let step = |step| {
            if first {
                self.publish(tool, ToolsState::Installing { step, of: 3 });
            }
        };
        step(1);
        let _alone = self.0.preparing.lock().await;
        if !layout.has_uv() {
            layout.fetch_uv(&self.0.http).await?;
        }
        step(2);
        layout.fetch_python().await?;
        step(3);
        Ok(())
    }

    async fn update(
        &self,
        tool: Tool,
        current: Option<&Env>,
        again: bool,
    ) -> Result<Checked, StageError> {
        let layout = &self.0.layout;
        let name = tool.name();
        self.prepare(tool, current.is_none()).await?;
        let packages = layout.resolve(tool, current).await?;
        if current.is_some_and(|env| env.same_packages(&packages.requirements)) {
            return Ok(Checked::Current);
        }
        // The last try may have left the new downloads there.
        if let Some(current) = current.filter(|_| !again) {
            layout.drop_replaced(current, &packages.requirements).await;
        }
        let env = layout.build(tool, &packages).await?;
        let old = current.map_or("none", |env| env.version.as_str());
        let versions = format!("{name} {old} -> {}", env.version);
        if let Err(failure) = self.prove(tool, &env).await {
            self.0
                .log
                .record(format!("{name} {} verification failed", version(&env)));
            if let Some(current) = current {
                let _ = tokio::fs::remove_dir_all(&env.dir).await;
                if self.prove(tool, current).await.is_ok() {
                    log::warn(format_args!("refused {versions}: {failure}"));
                    return Ok(Checked::Refused);
                }
                log::warn(format_args!("unproven {versions}: {failure}"));
                return Ok(Checked::Unproven);
            }
            log::warn(format_args!(
                "keeping first install of {versions} despite failed proof: {failure}"
            ));
        }
        let mut active = self.slot(tool).active.write().await;
        // A feed may have started during the proof. Feed starts take the read lock.
        if self.playing(tool) {
            drop(active);
            let _ = tokio::fs::remove_dir_all(&env.dir).await;
            return Ok(Checked::Playing);
        }
        layout
            .activate(tool, &env, current)
            .map_err(|e| StageError::Broken(format!("activating {versions}: {e}")))?;
        self.0.log.record(format!("{name} {} ready", version(&env)));
        *active = Some(Active {
            current: env,
            previous: current.cloned(),
        });
        drop(active);
        if current.is_none() {
            log::info(format_args!("installed {versions}"));
            self.publish(tool, ToolsState::Ready {});
        } else {
            log::info(format_args!("updated {versions}"));
        }
        layout.clean(tool);
        Ok(Checked::Switched)
    }

    async fn prove(&self, tool: Tool, env: &Env) -> Result<(), Failure> {
        match tool {
            Tool::YtDlp => self.prove_ytdlp(env).await,
            Tool::Streamlink => self.prove_streamlink(env).await,
        }
    }

    /// yt-dlp finds the formats of one of the proof videos.
    async fn prove_ytdlp(&self, env: &Env) -> Result<(), Failure> {
        let mut said = String::new();
        for video in PROOF_VIDEOS {
            let args = ["-J", "--no-playlist", "--", video].map(String::from);
            let ran = match self.run_in(env, &args, PROOF_LIMIT, |_| false).await {
                Ok(ran) => ran,
                Err(failure) => {
                    said = failure.message;
                    continue;
                }
            };
            let found = ran.success
                && serde_json::from_slice::<serde_json::Value>(&ran.stdout)
                    .ok()
                    .and_then(|json| json.get("formats")?.as_array().map(|f| !f.is_empty()))
                    .unwrap_or(false);
            if found {
                return Ok(());
            }
            said = ran.stderr.trim().to_owned();
        }
        Err(Failure::new(Reason::Tools, format!("yt-dlp: {said}")))
    }

    /// Streamlink finds the streams of a live proof channel or, when none is live, is told
    /// by Twitch that a channel has none.
    async fn prove_streamlink(&self, env: &Env) -> Result<(), Failure> {
        let mut answered = false;
        let mut said = String::new();
        for channel in PROOF_CHANNELS {
            let args = ["--json", "--", channel].map(String::from);
            let command = self.streamlink_command(env, streamlink::Site::Twitch, &args);
            let answer = match process::run(command, PROOF_LIMIT).await {
                Ok(ran) => String::from_utf8_lossy(&ran.stdout).into_owned(),
                Err(e) => {
                    said = e.to_string();
                    continue;
                }
            };
            match streamlink::read_twitch(&answer) {
                Some(streamlink::Answered::Streams) => return Ok(()),
                Some(streamlink::Answered::NoStreams) => answered = true,
                None => said = answer,
            }
        }
        if answered {
            Ok(())
        } else {
            Err(Failure::new(Reason::Tools, format!("streamlink: {said}")))
        }
    }
}
