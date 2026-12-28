//! `/vfvr/v1/link`: the WebSocket a headset keeps open (`PROTOCOL.md`, "The connection").
//! This end reads and writes the messages; what they mean is the headsets' owner's to
//! decide. It also tells a connected headset when the lists change, at most every two
//! seconds, and closes a connection that has been silent for 30 s.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};

use super::pairing::Login;
use super::{Shared, tls::Binding};
use crate::headset::{Hello, Permission, ToLink};
use crate::model::{Codec, Control, Decode, ItemId, Status};
use crate::source::youtube::Revision;
use crate::text;

const SILENCE: Duration = Duration::from_secs(30);
const PING_EVERY: Duration = Duration::from_secs(10);
/// A change to the lists waits this long for others that come with it.
const GATHER: Duration = Duration::from_millis(250);
/// The shortest gap between two `lists` messages.
const LISTS_SPACING: Duration = Duration::from_secs(2);
const MESSAGE_LIMIT: usize = 64 * 1024;

pub(super) async fn connect(
    State(shared): State<Arc<Shared>>,
    binding: Option<Extension<ConnectInfo<Binding>>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(origin) = shared.origin(&headers) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    upgrade
        .max_message_size(MESSAGE_LIMIT)
        .on_upgrade(move |socket| {
            run(
                shared,
                socket,
                origin,
                binding.and_then(|Extension(ConnectInfo(Binding(code)))| code),
            )
        })
}

async fn run(
    shared: Arc<Shared>,
    mut socket: WebSocket,
    origin: String,
    binding: Option<([u8; 32], IpAddr)>,
) {
    let headsets = &shared.headsets;
    let link = headsets.new_link();
    let (out, mut to_send) = mpsc::unbounded_channel();
    // Handed to the headsets' owner with the `hello`; once it drops it, the connection ends.
    let mut out = Some(out);
    let mut snapshots = shared.asks.snapshots();
    let mut sharing = Sharing {
        permission: Permission::default(),
        revisions: shared.asks.subscriptions.clone(),
    };
    let opened = Instant::now();
    let mut heard = opened;
    let mut linked = false;
    let mut login = None;
    let mut lists = Lists::default();
    let mut chat = None;
    let mut device = String::new();
    let mut ping = tokio::time::interval_at(opened + PING_EVERY, PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            message = socket.recv() => {
                let Some(Ok(message)) = message else { break };
                heard = Instant::now();
                if let Message::Binary(bytes) = message {
                    let (Some(attempt), Some((binding, _))) = (login.take(), &binding) else { break };
                    let Some((next, response)) = Login::answer(attempt, binding, &bytes) else { break };
                    login = Some(next);
                    if socket.send(Message::Binary(response.into())).await.is_err() { break }
                    continue;
                }
                let Message::Text(text) = message else { continue };
                match read(&text) {
                    Some(In::Pair) => {
                        let (Some((_, from)), Some(out)) = (binding, out.take()) else { break };
                        let code = Login::code();
                        login = Some(Login::Code(code.clone()));
                        headsets.pair(link, from, code, out);
                    }
                    Some(In::Hello(hello, proof)) => {
                        device.clone_from(&hello.device);
                        if let Some(out) = out.take() {
                            headsets.hello(link, hello, out);
                        } else if let (Some(attempt), Some((binding, _)), Some(proof)) = (login.take(), &binding, proof) {
                            if attempt.verify(binding, &proof).is_none() { break }
                            headsets.finish_pairing(link, hello);
                        } else { break }
                    }
                    Some(In::Chat(item)) if linked => {
                        chat = item.map(|item| shared.chats.open(device.clone(), item));
                    }
                    Some(In::Status(status)) if linked => {
                        chat = chat.filter(|chat| chat.reads(&status));
                        let answer = chat.as_mut().and_then(|chat| chat.answer(&status));
                        headsets.status(link, status);
                        if let Some(text) = answer {
                            // A headset that stopped reading must not keep the chat open.
                            let sent = socket.send(Message::text(text));
                            let Ok(Ok(())) = tokio::time::timeout(SILENCE, sent).await else { break };
                        }
                    }
                    _ => {}
                }
            }
            message = to_send.recv() => {
                let Some(message) = message else { break };
                let revision = snapshots.borrow().catalog.revision;
                let ends = matches!(message, ToLink::Refused { .. });
                if matches!(message, ToLink::Ready { .. } | ToLink::Paired { .. }) {
                    linked = true;
                    lists.sent = revision;
                }
                let text = write(&shared, &origin, message, revision, &mut sharing).to_string();
                if socket.send(Message::text(text)).await.is_err() || ends {
                    break;
                }
            }
            changed = sharing.revisions.changed(), if sharing.permission.current() => {
                if changed.is_err() { break }
                let text = sharing.notification().to_string();
                if socket.send(Message::text(text)).await.is_err() { break }
            }
            changed = snapshots.changed(), if linked => {
                if changed.is_err() { break }
                let revision = snapshots.borrow_and_update().catalog.revision;
                lists.changed(revision);
            }
            () = sleep_until(lists.due), if lists.due.is_some() => {
                let revision = snapshots.borrow().catalog.revision;
                if lists.send(revision) {
                    let text = json!({ "type": "lists", "revision": revision }).to_string();
                    if socket.send(Message::text(text)).await.is_err() { break }
                }
            }
            _ = ping.tick() => {
                if socket.send(Message::Ping(Default::default())).await.is_err() { break }
            }
            () = tokio::time::sleep_until(heard + SILENCE) => break,
            () = tokio::time::sleep_until(opened + SILENCE), if out.is_some() => break,
        }
    }
    headsets.closed(link);
    let _ = tokio::time::timeout(Duration::from_secs(1), socket.send(Message::Close(None))).await;
}

struct Sharing {
    permission: Permission,
    revisions: watch::Receiver<Option<Revision>>,
}

impl Sharing {
    fn state(&mut self) -> serde_json::Value {
        let mut state = json!({ "version": 1, "approved": false });
        let revision = self.revisions.borrow_and_update();
        if self.permission.current() {
            state["approved"] = true.into();
            state["revision"] = json!(revision.as_ref().map(|r| &r.revision));
            state["group"] = json!(revision.as_ref().and_then(|r| r.group.as_ref()));
        }
        state
    }

    fn notification(&mut self) -> serde_json::Value {
        json!({ "type": "subscriptions", "subscriptions": self.state() })
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// When to tell the headset that the lists changed: soon after a change, gathering the
/// changes that come with it, never more often than every [`LISTS_SPACING`].
#[derive(Default)]
struct Lists {
    sent: u64,
    due: Option<Instant>,
    last: Option<Instant>,
}

impl Lists {
    fn changed(&mut self, revision: u64) {
        if revision == self.sent || self.due.is_some() {
            return;
        }
        let soon = Instant::now() + GATHER;
        self.due = Some(match self.last {
            Some(last) => soon.max(last + LISTS_SPACING),
            None => soon,
        });
    }

    /// Whether to send `revision` now.
    fn send(&mut self, revision: u64) -> bool {
        self.due = None;
        if revision == self.sent {
            return false;
        }
        self.sent = revision;
        self.last = Some(Instant::now());
        true
    }
}

enum In {
    Pair,
    Hello(Hello, Option<Vec<u8>>),
    Status(Status),
    /// Start this video's chat, or stop.
    Chat(Option<ItemId>),
}

/// One message from the app; `None` for anything this end does not use.
fn read(text: &str) -> Option<In> {
    #[derive(Deserialize)]
    struct Kind {
        #[serde(rename = "type")]
        kind: String,
    }
    match serde_json::from_str::<Kind>(text).ok()?.kind.as_str() {
        "pair" => Some(In::Pair),
        "hello" => serde_json::from_str::<HelloMessage>(text)
            .ok()
            .and_then(|mut m| {
                let proof = m.proof.take();
                m.read().map(|hello| In::Hello(hello, proof))
            }),
        "chat" => {
            #[derive(Deserialize)]
            struct ChatMessage {
                id: Option<ItemId>,
            }
            let message = serde_json::from_str::<ChatMessage>(text).ok()?;
            Some(In::Chat(message.id))
        }
        "status" => serde_json::from_str(text).ok().map(In::Status),
        _ => None,
    }
}

#[derive(Deserialize)]
struct HelloMessage {
    // Missing versions are zero and get the same refusal as a version mismatch.
    #[serde(default)]
    v: u32,
    device: DeviceMessage,
    token: Option<String>,
    proof: Option<Vec<u8>>,
    #[serde(default)]
    subscriptions: u32,
    #[serde(default)]
    decode: DecodeMessage,
}

#[derive(Deserialize)]
struct DeviceMessage {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    app: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecodeMessage {
    #[serde(default)]
    codecs: Vec<String>,
    #[serde(default)]
    separate_audio: bool,
    #[serde(default)]
    ten_bit: Vec<String>,
    #[serde(default)]
    hdr: bool,
    max_height: Option<u32>,
    max_fps: Option<u32>,
}

impl HelloMessage {
    fn read(self) -> Option<Hello> {
        let device = self.device.id;
        let fits = |text: &str, limit: usize| {
            text.chars().count() <= limit && !text.chars().any(char::is_control)
        };
        if device.is_empty() || !fits(&device, 100) {
            return None;
        }
        let name: String = self.device.name.trim().chars().take(60).collect();
        let name = if name.is_empty() || !fits(&name, 60) {
            text::a_headset()
        } else {
            name
        };
        let app: String = self.device.app.chars().take(40).collect();
        let read_codecs = |names: &[String]| {
            let mut codecs = Vec::new();
            for codec in names {
                let codec = match codec.to_ascii_lowercase().as_str() {
                    "h264" => Codec::H264,
                    "hevc" | "h265" => Codec::Hevc,
                    "vp9" => Codec::Vp9,
                    "av1" => Codec::Av1,
                    _ => continue,
                };
                if !codecs.contains(&codec) {
                    codecs.push(codec);
                }
            }
            codecs
        };
        Some(Hello {
            version: self.v,
            device,
            name,
            app: if fits(&app, 40) { app } else { String::new() },
            token: self.token.filter(|token| !token.is_empty()),
            subscriptions: self.subscriptions,
            decode: Decode {
                codecs: read_codecs(&self.decode.codecs),
                separate_audio: self.decode.separate_audio,
                ten_bit: read_codecs(&self.decode.ten_bit),
                hdr: self.decode.hdr,
                max_height: self.decode.max_height,
                max_fps: self.decode.max_fps,
                preferred_height: None,
            },
        })
    }
}

fn write(
    shared: &Shared,
    origin: &str,
    message: ToLink,
    revision: u64,
    sharing: &mut Sharing,
) -> serde_json::Value {
    let me = shared.headsets.me();
    let relay = json!({ "id": me.id, "name": me.name });
    match message {
        ToLink::Pairing => json!({ "type": "pairing", "relay": relay }),
        ToLink::Paired { token } => json!({
            "type": "paired", "token": token, "relay": relay, "revision": revision,
            "subscriptions": sharing.state(),
        }),
        ToLink::Ready {
            sharing: permission,
        } => {
            sharing.permission = permission;
            json!({ "type": "ready", "relay": relay, "revision": revision,
                "subscriptions": sharing.state() })
        }
        ToLink::Sharing(permission) => {
            sharing.permission = permission;
            sharing.notification()
        }
        ToLink::Refused { message } => json!({ "type": "refused", "message": message }),
        ToLink::Open { item, request } => json!({
            "type": "open",
            "video_url": format!("{origin}/deovr/video/{item}?sent=1"),
            "request": request,
        }),
        ToLink::Control(control) => match control {
            Control::Pause => json!({ "type": "control", "playerState": 1 }),
            Control::Resume => json!({ "type": "control", "playerState": 0 }),
            Control::Seek { seconds } => json!({ "type": "control", "currentTime": seconds }),
            Control::GoLive => json!({ "type": "control", "live": true }),
            Control::Stop => json!({ "type": "control", "stop": true }),
        },
        ToLink::Notice { item, notice } => match notice {
            Some(notice) => {
                let mut message = json!({ "type": "notice", "id": item, "text": notice.text });
                if let Some(seconds) = notice.seconds {
                    message["seconds"] = seconds.into();
                }
                message
            }
            None => json!({ "type": "notice", "id": item, "text": "" }),
        },
    }
}
