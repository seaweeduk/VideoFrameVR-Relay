//! The one handle a front end holds. Start it, read the current [`Snapshot`], be told when it
//! changes, send a [`Command`]. The core runs on its own threads; nothing here waits for a
//! window, and sending never blocks.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};

use crate::browse::Browser;
use crate::catalog::Catalog;
use crate::chat;
use crate::discovery::{self, Advertisement};
use crate::headset::{self, Headsets};
use crate::lookup::Tools;
use crate::lookup::ytdlp::YtDlp;
use crate::model::{
    Command, Decode, Discovery, Failure, Headset, ItemId, Job, JobState, ListId, ListStatus,
    Playable, Server, Snapshot, Stream, Target, ToolsState, Twitch as TwitchView,
    YouTube as YouTubeView,
};
use crate::source::file::Files;
use crate::source::link::Links;
use crate::source::twitch::{Twitch, TwitchService};
#[cfg(target_os = "linux")]
use crate::source::youtube::Confirmed;
use crate::source::youtube::{Exchange, Revision, YouTube};
use crate::source::{Entry, Pending, Source, Sources, sites};
use crate::store::{OpenError, Secrets, Store};
use crate::{DISPLAY_NAME, log, server, text, time};

const JOBS_KEPT: usize = 20;
const TICK: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct Options {
    /// Keep everything under this folder instead of the platform's standard places.
    pub root: Option<PathBuf>,
    /// Where sign-ins are kept. Without one, a file only the user can read.
    pub secrets: Option<Arc<dyn Secrets>>,
    pub twitch: TwitchService,
    pub serve: Serve,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Serve {
    #[default]
    Off,
    /// Advertise on the home network and pair by code.
    Lan,
    /// Linux headless only. Requires a private root and the tool guard entry point.
    /// Give the player the result of [`Relay::take_child_link`] over its launch pipe.
    Child,
}

/// A single launch. Never part of a snapshot, log or saved pairing.
pub struct ChildLink {
    pub id: String,
    pub name: String,
    pub port: u16,
    pub token: String,
}

/// The core could not start, with a sentence for the user.
#[derive(Debug)]
pub struct StartError(pub String);

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub struct Relay {
    asks: Asks,
    publish: Publish,
    handle: tokio::runtime::Handle,
    runtime: Option<tokio::runtime::Runtime>,
    advertisement: Option<Advertisement>,
    child: Option<ChildLink>,
    feeds: Arc<AtomicUsize>,
    folder: PathBuf,
    diagnostics: log::Session,
}

/// Snapshots as they change.
pub struct Changes {
    snapshots: watch::Receiver<Arc<Snapshot>>,
    runtime: tokio::runtime::Handle,
}

impl Changes {
    /// The next snapshot, or `None` once the core has stopped.
    pub async fn next(&mut self) -> Option<Arc<Snapshot>> {
        self.snapshots.changed().await.ok()?;
        Some(self.snapshots.borrow_and_update().clone())
    }

    /// The same for a thread that is not running async code, giving up after `limit`.
    pub fn wait(&mut self, limit: Duration) -> Option<Arc<Snapshot>> {
        let runtime = self.runtime.clone();
        runtime.block_on(async {
            tokio::time::timeout(limit, self.next())
                .await
                .ok()
                .flatten()
        })
    }
}

impl Relay {
    pub fn start(options: Options) -> Result<Relay, StartError> {
        let mode = options.serve;
        if mode == Serve::Child && options.root.is_none() {
            return Err(StartError(text::store_unusable()));
        }
        let store = Store::open(options.root.as_deref()).map_err(|e| {
            log::warn(format_args!("opening Relay's folders: {e}"));
            StartError(match e {
                OpenError::Busy => text::already_running(),
                OpenError::Io(_) => text::store_unusable(),
            })
        })?;
        let (diagnostics, log) = log::Session::start(store.clone());
        log.record(format!(
            "Relay {} starting on {}-{} mode={mode:?} protocol={}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            crate::PROTOCOL,
        ));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("relay")
            .enable_all()
            .build()
            .map_err(|e| StartError(format!("{}: {e}", text::store_unusable())))?;
        let http = reqwest::Client::builder()
            .user_agent(format!("{DISPLAY_NAME}/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| StartError(e.to_string()))?;
        let secrets = options
            .secrets
            .unwrap_or_else(|| Arc::new(store.file_secrets()));
        let twitch_service = options.twitch;

        let (inbox, inputs) = mpsc::unbounded_channel();
        let mut first = Snapshot::default();
        first.tools.message = text::tools_message(&first.tools.state);
        let (snapshots_in, snapshots) = watch::channel(Arc::new(first));
        let (revisions, subscriptions) = watch::channel(None);
        let publish = Publish {
            log,
            inbox: inbox.clone(),
            subscriptions: revisions,
            commands: Arc::new(AtomicU64::new(1)),
        };
        let browser = Arc::new(OnceLock::new());
        let asks = Asks {
            browser: browser.clone(),
            inbox,
            snapshots,
            subscriptions,
        };
        let entered = runtime.enter();
        let token = if mode == Serve::Child {
            Some(headset::new_token().ok_or_else(|| StartError(text::local_failed()))?)
        } else {
            None
        };
        let (headsets, identity) = Headsets::start(
            store.clone(),
            publish.clone(),
            token.as_deref(),
            mode == Serve::Lan,
        )
        .map_err(|_| StartError(text::store_unusable()))?;
        let (server, advertisement) = serve(&asks, &headsets, mode, identity);
        match &server {
            Server::Off => {}
            Server::Failed { .. } => publish.log.record("server failed to bind"),
            Server::Listening { port, discovery } => match discovery {
                Discovery::Off => publish
                    .log
                    .record("server listening on loopback; discovery off"),
                Discovery::Advertised => publish
                    .log
                    .record(format!("port {port}; discovery advertised")),
                Discovery::Unavailable { .. } => publish
                    .log
                    .record(format!("port {port}; discovery unavailable")),
            },
        }
        let child = match (token, &server) {
            (Some(token), Server::Listening { port, .. }) => Some(ChildLink {
                token,
                port: *port,
                id: headsets.me().id.clone(),
                name: headsets.me().name.clone(),
            }),
            (Some(_), _) => return Err(StartError(text::local_failed())),
            (None, _) => None,
        };
        drop(entered);
        snapshots_in.send_modify(|first| Arc::make_mut(first).server = server.clone());
        let folder = store.data_dir().to_path_buf();
        let catalog = Catalog::load(store.clone());
        let core_publish = publish.clone();
        let feeds = Arc::default();
        let playing = Arc::clone(&feeds);
        runtime.spawn(async move {
            let publish = core_publish;
            let tools = Tools::start(
                store.tools_dir(),
                http.clone(),
                mode == Serve::Child,
                playing,
                publish.log.clone(),
            );
            let ytdlp = YtDlp::new(tools.clone(), http.clone());
            let twitch = Arc::new(Twitch::start(
                ytdlp.clone(),
                tools.clone(),
                http.clone(),
                secrets,
                twitch_service,
                publish.clone(),
            ));
            let youtube = Arc::new(YouTube::start(
                ytdlp.clone(),
                http.clone(),
                store,
                publish.clone(),
                mode == Serve::Child,
            ));
            let _ = browser.set(Browser::new(
                youtube.clone(),
                twitch.clone(),
                http.clone(),
                mode,
            ));
            let links = Arc::new(Links::new(ytdlp, http, tools.clone()));
            let mut sources: Vec<Box<dyn Source>> = vec![
                Box::new(twitch.clone()),
                Box::new(youtube.clone()),
                Box::new(Files),
                Box::new(links.clone()),
            ];
            sources.extend(sites::playback(&links));
            let sources = Arc::new(Sources::new(sources));
            let core = Core {
                snapshot: Snapshot {
                    server,
                    ..Snapshot::default()
                },
                catalog,
                tools,
                youtube,
                twitch,
                headsets,
                sources,
                publish,
                snapshots: snapshots_in,
            };
            core.run(inputs).await;
        });
        Ok(Relay {
            asks,
            publish,
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
            advertisement,
            child,
            feeds,
            folder,
            diagnostics,
        })
    }

    /// Take the launch credential once, to give it to the player over its private pipe.
    pub fn take_child_link(&mut self) -> Option<ChildLink> {
        self.child.take()
    }

    /// The current state.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.asks.snapshot()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn browser(&self) -> Option<&Browser> {
        self.asks.browser.get()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn membership(&self) -> watch::Receiver<Option<Revision>> {
        self.asks.subscriptions.clone()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn confirm(&self, choice: Confirmed) -> u64 {
        let job = self.publish.commands.fetch_add(1, Ordering::Relaxed);
        self.publish.send(Input::Confirmed(choice, job));
        job
    }

    /// A live feed can outlast the headset's control connection.
    pub fn has_live_feed(&self) -> bool {
        self.feeds.load(Ordering::Relaxed) != 0
    }

    pub fn changes(&self) -> Changes {
        let mut snapshots = self.asks.snapshots();
        snapshots.mark_unchanged();
        Changes {
            snapshots,
            runtime: self.runtime_handle(),
        }
    }

    /// Queues a command and returns its number, which the [`Job`] it starts carries.
    pub fn send(&self, command: Command) -> u64 {
        self.publish.command(command)
    }

    /// How a device with these decode abilities plays an item from the lists. This is when
    /// the real stream is looked up, so it can take a second or two.
    pub async fn playable(&self, id: &ItemId, decode: &Decode) -> Result<Playable, Failure> {
        self.asks.playable(id, decode, Lookup::Normal).await
    }

    /// What Relay serves for an item whose [`Playable`] says [`crate::Served`], for a
    /// device with the same decode abilities: the file, opened and checked; the cut-down
    /// playlist; or the live feed, started or taken over from the one its playable
    /// description started. Dropping a feed stops the stream.
    pub async fn serve(&self, id: &ItemId, decode: &Decode) -> Result<Stream, Failure> {
        self.asks.serve(id, decode).await
    }

    /// The folder Relay keeps its state in. A front end may keep its own small files
    /// there; the core never reads them.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Flushes pending diagnostics and reads this profile's logs, oldest first.
    /// Includes playback IDs and titles. Call off the UI thread.
    pub fn diagnostics(&self) -> std::io::Result<Vec<u8>> {
        self.diagnostics.read()
    }

    /// The core's async runtime, for front ends that want to run their own tasks on it.
    pub fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.handle.clone()
    }
}

impl Drop for Relay {
    /// Withdraws the advertisement, then stops the server, lookups (killing their processes)
    /// and the core's threads.
    fn drop(&mut self) {
        if let Some(advertisement) = self.advertisement.take() {
            advertisement.withdraw();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
        self.publish.log.record("Relay stopped");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lookup {
    Normal,
    Fresh,
    WithSponsorBlock,
}

/// What reaches the core's loop.
pub(crate) enum Input {
    #[cfg(target_os = "linux")]
    Confirmed(Confirmed, u64),
    Exchange(Exchange),
    Command {
        number: u64,
        command: Command,
    },
    Playable {
        id: ItemId,
        decode: Decode,
        lookup: Lookup,
        reply: oneshot::Sender<Result<Playable, Failure>>,
    },
    Serve {
        id: ItemId,
        decode: Decode,
        reply: oneshot::Sender<Result<Stream, Failure>>,
    },
    Chat {
        id: ItemId,
        to: chat::Writer,
        reply: oneshot::Sender<Option<Pending<'static, Option<String>>>>,
    },
    /// A source's lists, with its own state when it has some to show, taken in together.
    Source {
        view: Option<View>,
        lists: Vec<(ListId, ListStatus, Vec<Entry>)>,
    },
    Job {
        number: u64,
        result: Result<String, Failure>,
    },
    Taken {
        number: u64,
        to: Option<String>,
        result: Result<Entry, Failure>,
    },
    Tools(ToolsState),
    Tick,
}

/// A source's own part of the snapshot.
pub(crate) enum View {
    YouTube(YouTubeView),
    Twitch(TwitchView),
    Headsets(Vec<Headset>),
}

/// What the core is asked for an answer rather than told: the state, and how a device plays
/// an item.
#[derive(Clone)]
pub(crate) struct Asks {
    pub(crate) browser: Arc<OnceLock<Browser>>,
    inbox: mpsc::UnboundedSender<Input>,
    snapshots: watch::Receiver<Arc<Snapshot>>,
    pub(crate) subscriptions: watch::Receiver<Option<Revision>>,
}

impl Asks {
    pub(crate) fn exchange(&self, request: Exchange) {
        self.ask(Input::Exchange(request));
    }

    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshots.borrow().clone()
    }

    pub(crate) fn snapshots(&self) -> watch::Receiver<Arc<Snapshot>> {
        self.snapshots.clone()
    }

    pub(crate) async fn playable(
        &self,
        id: &ItemId,
        decode: &Decode,
        lookup: Lookup,
    ) -> Result<Playable, Failure> {
        let (reply, answer) = oneshot::channel();
        self.ask(Input::Playable {
            id: id.clone(),
            decode: decode.clone(),
            lookup,
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(text::stopped()))
    }

    pub(crate) async fn serve(&self, id: &ItemId, decode: &Decode) -> Result<Stream, Failure> {
        let (reply, answer) = oneshot::channel();
        self.ask(Input::Serve {
            id: id.clone(),
            decode: decode.clone(),
            reply,
        });
        answer.await.unwrap_or_else(|_| Err(text::stopped()))
    }

    /// Reads an item's chat into `to` while it is polled. `None` when the item has none.
    pub(crate) async fn chat(
        &self,
        id: &ItemId,
        to: chat::Writer,
    ) -> Option<Pending<'static, Option<String>>> {
        let (reply, answer) = oneshot::channel();
        self.ask(Input::Chat {
            id: id.clone(),
            to,
            reply,
        });
        answer.await.ok()?
    }

    /// A stopped core drops the question, and with it the reply's sender.
    fn ask(&self, input: Input) {
        let _ = self.inbox.send(input);
    }
}

/// How sources and workers report back to the core.
#[derive(Clone)]
pub(crate) struct Publish {
    pub(crate) log: log::Log,
    inbox: mpsc::UnboundedSender<Input>,
    pub(crate) subscriptions: watch::Sender<Option<Revision>>,
    /// Numbers commands, whoever sends them.
    commands: Arc<AtomicU64>,
}

impl Publish {
    /// Sends a command as a front end would, and returns its number.
    pub(crate) fn command(&self, command: Command) -> u64 {
        let number = self.commands.fetch_add(1, Ordering::Relaxed);
        self.send(Input::Command { number, command });
        number
    }

    /// The headsets' part of the snapshot.
    pub(crate) fn headsets(&self, view: Vec<Headset>) {
        self.send(Input::Source {
            view: Some(View::Headsets(view)),
            lists: Vec::new(),
        });
    }

    /// YouTube's lists, and its own state when it changed, taken in together.
    pub(crate) fn youtube(
        &self,
        view: Option<YouTubeView>,
        lists: Vec<(ListId, ListStatus, Vec<Entry>)>,
    ) {
        let _ = self.inbox.send(Input::Source {
            view: view.map(View::YouTube),
            lists,
        });
    }

    pub(crate) fn twitch(&self, view: TwitchView) {
        let _ = self.inbox.send(Input::Source {
            view: Some(View::Twitch(view)),
            lists: Vec::new(),
        });
    }

    /// Finishes the job a command started.
    pub(crate) fn job(&self, number: u64, result: Result<String, Failure>) {
        let _ = self.inbox.send(Input::Job { number, result });
    }

    fn send(&self, input: Input) {
        let _ = self.inbox.send(input);
    }
}

/// The core's state, owned by one task. Everything else reports to it through [`Input`].
struct Core {
    snapshot: Snapshot,
    catalog: Catalog,
    tools: Tools,
    youtube: Arc<YouTube>,
    twitch: Arc<Twitch>,
    headsets: Headsets,
    sources: Arc<Sources>,
    publish: Publish,
    snapshots: watch::Sender<Arc<Snapshot>>,
}

impl Core {
    async fn run(mut self, mut inputs: mpsc::UnboundedReceiver<Input>) {
        let mut tools = self.tools.states();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        self.snapshot.tools.state = tools.borrow_and_update().clone();
        self.publish_snapshot();
        loop {
            let input = tokio::select! {
                input = inputs.recv() => match input {
                    Some(input) => input,
                    None => return,
                },
                Ok(()) = tools.changed() => Input::Tools(tools.borrow_and_update().clone()),
                _ = tick.tick() => Input::Tick,
            };
            self.handle(input);
            // Take in everything already waiting before making one new snapshot.
            while let Ok(input) = inputs.try_recv() {
                self.handle(input);
            }
            self.publish_snapshot();
        }
    }

    fn handle(&mut self, input: Input) {
        match input {
            #[cfg(target_os = "linux")]
            Input::Confirmed(choice, job) => {
                self.start_job(job, choice.message());
                self.youtube.confirm(choice, job);
            }
            Input::Exchange(request) => self.youtube.exchange(request),
            Input::Command { number, command } => self.command(number, command),
            Input::Playable {
                id,
                decode,
                lookup,
                reply,
            } => {
                let entry = self.entry(&id);
                let sources = self.sources.clone();
                let log = self.publish.log.clone();
                if lookup == Lookup::Fresh
                    && let Some(entry) = &entry
                {
                    self.youtube.forget(entry);
                }
                tokio::spawn(async move {
                    let result = match entry {
                        Some(entry) => {
                            let item = entry.diagnostic_id();
                            log.record(format!(
                                "playback lookup {item} fresh={}",
                                lookup == Lookup::Fresh
                            ));
                            let result = sources
                                .playable(&entry, &decode, lookup == Lookup::WithSponsorBlock)
                                .await;
                            match &result {
                                Ok(play) => log.record(entry.playback_summary(play)),
                                Err(e) => {
                                    log.record(format!("playback failed {item}: {:?}", e.reason))
                                }
                            }
                            result
                        }
                        None => {
                            log.record("playback failed: unknown item");
                            Err(text::item_gone())
                        }
                    };
                    let _ = reply.send(result);
                });
            }
            Input::Serve { id, decode, reply } => {
                let entry = self.entry(&id);
                let sources = self.sources.clone();
                tokio::spawn(async move {
                    let result = match entry {
                        Some(entry) => sources.serve(&entry, &decode).await,
                        None => Err(text::item_gone()),
                    };
                    let _ = reply.send(result);
                });
            }
            Input::Chat { id, to, reply } => {
                let entry = self.entry(&id);
                let _ = reply.send(entry.and_then(|entry| self.sources.chat(&entry, to)));
            }
            Input::Source { view, lists } => {
                match view {
                    Some(View::YouTube(view)) => {
                        self.catalog.channels(&view.channels);
                        self.snapshot.youtube = view;
                    }
                    Some(View::Twitch(view)) => self.snapshot.twitch = view,
                    Some(View::Headsets(view)) => self.snapshot.headsets = view,
                    None => {}
                }
                for (id, status, entries) in lists {
                    self.catalog.publish(id, status, entries);
                }
            }
            Input::Job { number, result } => self.finish(number, result),
            Input::Taken { number, to, result } => match result {
                Ok(entry) => {
                    let (id, title) = (entry.id.clone(), entry.title.clone());
                    self.catalog.sent(entry, time::now());
                    // The headsets' owner reports delivery and any later playback failure.
                    self.headsets.open(number, id, title, to);
                }
                Err(failure) => {
                    self.publish
                        .log
                        .record(format!("send failed: {:?}", failure.reason));
                    self.finish(number, Err(failure));
                }
            },
            Input::Tools(state) => self.snapshot.tools.state = state,
            Input::Tick => {
                self.youtube.tick();
                self.twitch.tick();
            }
        }
    }

    fn command(&mut self, number: u64, command: Command) {
        match command {
            Command::Send { what, to } => {
                self.start_job(number, text::sending(&what));
                self.headsets.choose(number, to.clone());
                if let Target::Item { id } = &what {
                    let entry = self.entry(id);
                    self.handle(Input::Taken {
                        number,
                        to,
                        result: entry.ok_or_else(text::item_gone),
                    });
                    return;
                }
                let (sources, publish) = (self.sources.clone(), self.publish.clone());
                tokio::spawn(async move {
                    let result = sources.take(&what).await;
                    publish.send(Input::Taken { number, to, result });
                });
            }
            Command::YouTube(command) => {
                self.start_job(number, text::youtube_job(&command));
                self.youtube.command(command, number);
            }
            Command::Twitch(command) => {
                self.start_job(number, text::twitch_job(&command));
                self.twitch.command(command, number);
            }
            Command::Headset(command) => {
                self.start_job(number, text::headset_job(&command));
                self.headsets.command(command, number);
            }
            Command::UpdateTools => {
                self.tools.check_now();
            }
            Command::Dismiss { command } => self.snapshot.jobs.retain(|job| job.command != command),
        }
    }

    /// An item from the lists, or rebuilt from its id alone.
    fn entry(&self, id: &ItemId) -> Option<Entry> {
        self.catalog
            .find(id)
            .cloned()
            .or_else(|| self.sources.rebuild(id))
    }

    fn start_job(&mut self, number: u64, what: String) {
        self.snapshot.jobs.insert(
            0,
            Job {
                command: number,
                what,
                state: JobState::Working,
            },
        );
        // A long import must still be able to report its outcome after later searches.
        if self.snapshot.jobs.len() > JOBS_KEPT {
            let i = self
                .snapshot
                .jobs
                .iter()
                .rposition(|j| j.state != JobState::Working)
                .unwrap_or(JOBS_KEPT);
            self.snapshot.jobs.remove(i);
        }
    }

    fn finish(&mut self, number: u64, result: Result<String, Failure>) {
        if let Some(job) = self
            .snapshot
            .jobs
            .iter_mut()
            .find(|job| job.command == number)
        {
            job.state = match result {
                Ok(message) => JobState::Done { message },
                Err(failure) => JobState::Failed { failure },
            };
        }
    }

    /// Publishes a new snapshot if anything a front end sees has changed.
    fn publish_snapshot(&mut self) {
        let mut next = Snapshot {
            revision: self.snapshot.revision,
            tools: self.snapshot.tools.clone(),
            catalog: self
                .catalog
                .view(time::now(), &self.snapshot.twitch.account),
            youtube: self.snapshot.youtube.clone(),
            twitch: self.snapshot.twitch.clone(),
            server: self.snapshot.server.clone(),
            headsets: self.snapshot.headsets.clone(),
            jobs: self.snapshot.jobs.clone(),
        };
        next.tools.message = text::tools_message(&next.tools.state);
        let current = self.snapshots.borrow().clone();
        next.revision = current.revision;
        if *current == next && current.revision != 0 {
            return;
        }
        next.revision = current.revision + 1;
        self.snapshot.revision = next.revision;
        self.snapshots.send_replace(Arc::new(next));
    }
}

fn serve(
    asks: &Asks,
    headsets: &Headsets,
    mode: Serve,
    identity: Option<server::Identity>,
) -> (Server, Option<Advertisement>) {
    if mode == Serve::Off {
        return (Server::Off, None);
    }
    let Some(port) = server::start(asks.clone(), headsets.clone(), mode, identity) else {
        return (
            Server::Failed {
                message: text::no_port(),
            },
            None,
        );
    };
    if mode == Serve::Child {
        return (
            Server::Listening {
                port,
                discovery: Discovery::Off,
            },
            None,
        );
    }
    match discovery::advertise(headsets.me(), port) {
        Ok(advertisement) => (
            Server::Listening {
                port,
                discovery: Discovery::Advertised,
            },
            Some(advertisement),
        ),
        Err(e) => {
            log::warn(format_args!("can't advertise on the network: {e}"));
            let discovery = Discovery::Unavailable {
                message: text::no_discovery(),
            };
            (Server::Listening { port, discovery }, None)
        }
    }
}
