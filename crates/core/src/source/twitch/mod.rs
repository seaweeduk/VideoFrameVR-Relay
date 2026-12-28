//! Twitch: sign-in, browsing, pasted links and playback.
//!
//! What is ours is what Twitch documents: OAuth's device flow and the Helix API's lists.
//! Live streams are Streamlink's to fetch and come out as a [`crate::Feed`]; past broadcasts and
//! clips are yt-dlp's and play from a seekable address.

mod account;
mod browse;
mod chat;
mod helix;
mod lists;

use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;
use tokio::sync::mpsc;

use self::account::{Auth, Session};
pub(crate) use self::browse::{Cursor, ORDERS};
use self::helix::{Helix, Page, Stream as HelixStream};
use super::link::{self, entry_from};
use super::live::Live as LiveFeeds;
use super::{About, Entry, Given, Pending, SegmentLookup, Segments, Source};
use crate::chat::Writer;
use crate::lookup::Tools;
use crate::lookup::streamlink::Site;
use crate::lookup::ytdlp::YtDlp;
use crate::model::{
    Decode, Failure, ItemId, Playable, Stream, Twitch as View, TwitchAccount, TwitchCommand,
};
use crate::relay::Publish;
use crate::store::Secrets;
use crate::{log, text, time};

pub(crate) const NAME: &str = "twitch";
/// Relay's registration with Twitch: a public client, so there is no secret.
const CLIENT_ID: &str = "6wbvcr0ushh0msqt74v33w5b8e1mtw";
const VALIDATE_EVERY: i64 = 60 * 60;

/// Which Twitch Relay talks to. The default is Twitch itself with Relay's
/// own registration; another client ID or a stand-in service can be given instead.
#[derive(Clone, Debug)]
pub struct TwitchService {
    pub client_id: String,
    /// Where sign-in is: `https://id.twitch.tv`.
    pub id_base: String,
    /// Where the API is: `https://api.twitch.tv`.
    pub api_base: String,
    /// `HOST:PORT` of a stand-in for the chat server, without TLS. `None` is Twitch's own.
    pub chat_at: Option<String>,
}

impl Default for TwitchService {
    fn default() -> TwitchService {
        TwitchService {
            client_id: CLIENT_ID.into(),
            id_base: "https://id.twitch.tv".into(),
            api_base: "https://api.twitch.tv".into(),
            chat_at: None,
        }
    }
}

enum Message {
    Command(TwitchCommand, u64),
    Tick,
    Loaded(Result<Option<Session>, Failure>),
    Code {
        attempt: u64,
        result: Result<(String, String, i64), Failure>,
    },
    SignedIn {
        attempt: u64,
        result: Result<Session, Failure>,
    },
    /// The sign-in ended on Twitch's side.
    Ended(Failure),
}

pub(crate) struct Twitch {
    inbox: mpsc::UnboundedSender<Message>,
    auth: Arc<Auth>,
    helix: Arc<Helix>,
    live: LiveFeeds,
    ytdlp: YtDlp,
}

impl Twitch {
    pub(crate) fn start(
        ytdlp: YtDlp,
        tools: Tools,
        http: reqwest::Client,
        secrets: Arc<dyn Secrets>,
        service: TwitchService,
        publish: Publish,
    ) -> Twitch {
        let (inbox, messages) = mpsc::unbounded_channel();
        let auth = Arc::new(Auth::new(
            http.clone(),
            Arc::new(service),
            secrets,
            inbox.clone(),
        ));
        let helix = Arc::new(Helix::new(http.clone(), auth.clone()));
        let state = State {
            auth: auth.clone(),
            http,
            publish,
            inbox: inbox.clone(),
            early: Some(Vec::new()),
            account: TwitchAccount::Loading,
            attempt: 0,
            sign_in: None,
            validated_at: 0,
        };
        tokio::spawn(state.run(messages));
        Twitch {
            inbox,
            auth,
            helix,
            live: LiveFeeds::new(tools, Site::Twitch),
            ytdlp,
        }
    }

    pub(crate) fn command(&self, command: TwitchCommand, job: u64) {
        let _ = self.inbox.send(Message::Command(command, job));
    }

    /// Lets the hourly check move on.
    pub(crate) fn tick(&self) {
        let _ = self.inbox.send(Message::Tick);
    }

    async fn streams_of(&self, logins: &[String]) -> Result<Vec<HelixStream>, Failure> {
        let query: Vec<String> = logins
            .iter()
            .map(|login| format!("user_login={}", encode(login)))
            .collect();
        let path = format!("streams?{}&first=100", query.join("&"));
        let page: Page<HelixStream> = self.helix.get(&path).await?;
        Ok(page.data)
    }

    /// A live channel from a pasted link: through the API when signed in, else through
    /// Streamlink, which needs no sign-in.
    async fn take_live(&self, login: &str) -> Result<Entry, Failure> {
        if self.auth.signed_in() {
            match self.streams_of(&[login.to_owned()]).await {
                Ok(streams) => {
                    return streams
                        .first()
                        .and_then(lists::live_entry)
                        .ok_or_else(|| text::channel_offline(login));
                }
                Err(e) => log::info(format_args!("looking {login} up on Twitch: {e}")),
            }
        }
        let id = ItemId::new(NAME, &format!("live.{login}")).ok_or_else(text::unsupported_link)?;
        self.live.take(id, lists::live_url(login), login).await
    }
}

/// What a Twitch link points at.
#[derive(Debug, PartialEq, Eq)]
enum Link {
    Live(String),
    Video(String),
    Clip(String),
}

/// Pages on twitch.tv whose address looks like a channel's but is not one.
const NOT_CHANNELS: [&str; 16] = [
    "directory",
    "videos",
    "settings",
    "search",
    "downloads",
    "subscriptions",
    "inventory",
    "wallet",
    "drops",
    "following",
    "messages",
    "turbo",
    "prime",
    "activate",
    "login",
    "signup",
];

fn is_video_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
}

fn is_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 100
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub(super) fn public_key(key: &str) -> bool {
    match key.split_once('.') {
        Some(("live", login)) => login.len() <= 25 && is_name(login),
        Some(("video", id)) => id.len() <= 20 && is_video_id(id),
        Some(("clip", slug)) => is_name(slug),
        _ => false,
    }
}

fn query(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}

fn parse_link(url: &Url) -> Option<Link> {
    let host = url.host_str()?;
    let video = |id: &str| is_video_id(id).then(|| Link::Video(id.to_owned()));
    if host == "player.twitch.tv" && url.path() == "/" {
        let id = query(url, "video")?;
        return video(id.strip_prefix('v').unwrap_or(&id));
    }
    let host = host.trim_start_matches("www.").trim_start_matches("m.");
    if !matches!(host, "twitch.tv" | "go.twitch.tv" | "clips.twitch.tv") {
        return None;
    }
    let segments: Vec<&str> = url
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect();
    if host == "clips.twitch.tv" {
        return match segments.as_slice() {
            [slug] if is_name(slug) => Some(Link::Clip((*slug).to_owned())),
            _ => None,
        };
    }
    match segments.as_slice() {
        ["videos", id] | [_, "v" | "video", id] => video(id),
        _ if host == "go.twitch.tv" => None,
        [_, "schedule"] => video(&query(url, "vodID")?),
        [_, "clip", slug] if is_name(slug) => Some(Link::Clip((*slug).to_owned())),
        [login]
            if login.len() <= 25
                && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !NOT_CHANNELS.contains(&login.to_ascii_lowercase().as_str()) =>
        {
            Some(Link::Live(login.to_ascii_lowercase()))
        }
        _ => None,
    }
}

fn clip_url(slug: &str) -> String {
    format!("https://clips.twitch.tv/{slug}")
}

impl Source for Twitch {
    fn name(&self) -> &'static str {
        NAME
    }

    fn takes(&self, given: &Given<'_>) -> bool {
        matches!(given, Given::Link(url) if parse_link(url).is_some())
    }

    fn take<'a>(&'a self, given: &'a Given<'a>) -> Pending<'a, Result<Entry, Failure>> {
        Box::pin(async move {
            let Given::Link(url) = given else {
                return Err(text::unsupported_link());
            };
            let (key, locator) = match parse_link(url).ok_or_else(text::unsupported_link)? {
                Link::Live(login) => return self.take_live(&login).await,
                Link::Video(id) => {
                    let mut locator = lists::video_url(&id);
                    if let Some(time) = query(url, "t") {
                        locator.push_str(&format!("?t={}", encode(&time)));
                    }
                    (format!("video.{id}"), locator)
                }
                Link::Clip(slug) => (format!("clip.{slug}"), clip_url(&slug)),
            };
            let id = ItemId::new(NAME, &key).ok_or_else(text::unsupported_link)?;
            let video = self.ytdlp.video(&locator).await?;
            entry_from(&video, id, &locator)
        })
    }

    fn rebuild(&self, key: &str) -> Option<Entry> {
        let (kind, rest) = key.split_once('.')?;
        let (locator, live) = match kind {
            "live" => (lists::live_url(rest), true),
            "video" => (lists::video_url(rest), false),
            "clip" => (clip_url(rest), false),
            _ => return None,
        };
        Some(Entry {
            id: ItemId::new(NAME, key)?,
            title: String::new(),
            by: if live { rest.to_owned() } else { String::new() },
            picture: None,
            length: None,
            live,
            about: About::Nothing,
            locator,
        })
    }

    fn playable<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Pending<'a, Result<Playable, Failure>> {
        Box::pin(async move {
            if entry.id.split().1.starts_with("live.") {
                let playable = self.live.playable(entry, decode).await?;
                Ok(Playable {
                    chat: true,
                    ..playable
                })
            } else {
                link::play(&self.ytdlp, &entry.locator, entry, decode).await
            }
        })
    }

    fn segments<'a>(&'a self, entry: &'a Entry, _sponsorblock: bool) -> Option<SegmentLookup<'a>> {
        let id = entry.id.split().1.strip_prefix("video.")?;
        if !is_video_id(id) {
            return None;
        }
        Some(SegmentLookup {
            fetch: Box::pin(async move {
                Segments {
                    muted: self.helix.muted_segments(id).await.unwrap_or_default(),
                    ..Segments::default()
                }
            }),
            wait_after_playback: None,
        })
    }

    fn serve<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Option<Pending<'a, Result<Stream, Failure>>> {
        if !entry.id.split().1.starts_with("live.") {
            return None;
        }
        Some(Box::pin(self.live.serve(entry, decode)))
    }

    fn chat(&self, entry: &Entry, to: Writer) -> Option<Pending<'static, Option<String>>> {
        let key = entry.id.split().1;
        let login = key.strip_prefix("live.").filter(|_| public_key(key))?;
        let at = self.auth.service().chat_at.clone();
        Some(Box::pin(chat::read(at, login.to_ascii_lowercase(), to)))
    }
}

struct State {
    auth: Arc<Auth>,
    http: reqwest::Client,
    publish: Publish,
    inbox: mpsc::UnboundedSender<Message>,
    /// Commands that came before the kept sign-in was read, `None` once it has been.
    early: Option<Vec<(TwitchCommand, u64)>>,
    account: TwitchAccount,
    /// Numbers sign-ins, so answers to a cancelled one are ignored.
    attempt: u64,
    /// The sign-in waiting for the user: its job and its task.
    sign_in: Option<(u64, tokio::task::AbortHandle)>,
    validated_at: i64,
}

impl State {
    async fn run(mut self, mut messages: mpsc::UnboundedReceiver<Message>) {
        let auth = self.auth.clone();
        let inbox = self.inbox.clone();
        // Nothing is published until the kept sign-in has been read.
        tokio::spawn(async move {
            let _ = inbox.send(Message::Loaded(auth.load().await));
        });
        while let Some(message) = messages.recv().await {
            self.handle(message).await;
        }
    }

    fn signed_in(&self) -> bool {
        matches!(self.account, TwitchAccount::SignedIn { .. })
    }

    async fn handle(&mut self, message: Message) {
        match message {
            Message::Command(command, job) => match &mut self.early {
                Some(early) => early.push((command, job)),
                None => self.command(command, job).await,
            },
            Message::Tick => self.validate_if_due(),
            Message::Loaded(loaded) => {
                let early = self.early.take().unwrap_or_default();
                match loaded {
                    Ok(Some(session)) => {
                        self.account = TwitchAccount::SignedIn { name: session.name };
                        self.validate_if_due();
                    }
                    Ok(None) => {
                        self.account = TwitchAccount::SignedOut;
                    }
                    Err(failure) => {
                        self.account = TwitchAccount::SavedSignInError { failure };
                    }
                }
                self.publish_all();
                for (command, job) in early {
                    self.command(command, job).await;
                }
            }
            Message::Code { attempt, result } => {
                if attempt != self.attempt {
                    return;
                }
                match result {
                    Ok((code, address, until)) => {
                        self.account = TwitchAccount::Waiting {
                            code,
                            address,
                            until,
                        };
                        self.publish_all();
                    }
                    Err(failure) => self.sign_in_failed(failure),
                }
            }
            Message::SignedIn { attempt, result } => {
                if attempt != self.attempt {
                    return;
                }
                match result {
                    Ok(session) => {
                        // Only the actor can accept an attempt. A cancelled worker must
                        // never leave a saved sign-in behind.
                        let name = session.name.clone();
                        self.auth.keep(session).await;
                        if let Some((job, _)) = self.sign_in.take() {
                            self.publish.job(job, Ok(text::twitch_signed_in(&name)));
                        }
                        self.account = TwitchAccount::SignedIn { name };
                        self.validated_at = time::now();
                        self.publish_all();
                    }
                    Err(failure) => self.sign_in_failed(failure),
                }
            }
            Message::Ended(failure) => {
                if self.signed_in() {
                    self.account = TwitchAccount::Failed { failure };
                    self.publish_all();
                }
            }
        }
    }

    async fn command(&mut self, command: TwitchCommand, job: u64) {
        match command {
            TwitchCommand::SignIn => {
                if let TwitchAccount::SignedIn { name } = &self.account {
                    let failure = text::twitch_already_signed_in(name);
                    self.publish.job(job, Err(failure));
                    return;
                }
                self.cancel_sign_in(text::twitch_sign_in_replaced());
                self.start_sign_in(job);
            }
            TwitchCommand::CancelSignIn => {
                let cancelled = self.cancel_sign_in(text::twitch_sign_in_cancelled());
                if cancelled {
                    self.account = TwitchAccount::SignedOut;
                    self.publish_all();
                }
                self.publish.job(job, Ok(text::twitch_sign_in_cancelled()));
            }
            TwitchCommand::SignOut => {
                self.cancel_sign_in(text::twitch_sign_in_cancelled());
                self.account = TwitchAccount::SigningOut;
                self.publish_all();
                // A new sign-in must not race deletion of the old one.
                let result = self.auth.sign_out().await;
                self.account = match &result {
                    Ok(()) => TwitchAccount::SignedOut,
                    Err(failure) => TwitchAccount::SavedSignInError {
                        failure: failure.clone(),
                    },
                };
                self.publish_all();
                self.publish
                    .job(job, result.map(|()| text::twitch_signed_out()));
            }
        }
    }

    fn start_sign_in(&mut self, job: u64) {
        self.attempt += 1;
        let attempt = self.attempt;
        let (http, auth, inbox) = (self.http.clone(), self.auth.clone(), self.inbox.clone());
        let task = tokio::spawn(async move {
            let service = auth.service().clone();
            let code = match account::device_code(&http, &service).await {
                Ok(code) => code,
                Err(failure) => {
                    let _ = inbox.send(Message::Code {
                        attempt,
                        result: Err(failure),
                    });
                    return;
                }
            };
            let shown = (code.user_code.clone(), code.address.clone(), code.until);
            let _ = inbox.send(Message::Code {
                attempt,
                result: Ok(shown),
            });
            let remaining = code.until.saturating_sub(time::now()).max(0) as u64;
            let result = tokio::time::timeout(
                Duration::from_secs(remaining),
                account::wait_for_user(&http, &service, &code),
            )
            .await
            .unwrap_or_else(|_| Err(text::twitch_code_expired()));
            let _ = inbox.send(Message::SignedIn { attempt, result });
        });
        self.sign_in = Some((job, task.abort_handle()));
    }

    /// Stops a sign-in waiting for the user; `true` if there was one.
    fn cancel_sign_in(&mut self, message: String) -> bool {
        let Some((job, task)) = self.sign_in.take() else {
            return false;
        };
        task.abort();
        self.attempt += 1;
        self.publish.job(job, Ok(message));
        true
    }

    fn sign_in_failed(&mut self, failure: Failure) {
        if let Some((job, _)) = self.sign_in.take() {
            self.publish.job(job, Err(failure.clone()));
        }
        self.account = TwitchAccount::Failed { failure };
        self.publish_all();
    }

    fn validate_if_due(&mut self) {
        if !self.signed_in() {
            return;
        }
        let now = time::now();
        if now - self.validated_at >= VALIDATE_EVERY {
            self.validated_at = now;
            let auth = self.auth.clone();
            tokio::spawn(async move {
                if let Err(e) = auth.validate().await {
                    log::info(format_args!("checking the Twitch sign-in: {e}"));
                }
            });
        }
    }

    fn publish_all(&self) {
        if self.early.is_some() {
            return;
        }
        let view = View {
            account: self.account.clone(),
        };
        self.publish.twitch(view);
    }
}

/// Percent-encodes a query or form value.
fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A form body (`application/x-www-form-urlencoded`).
fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}
