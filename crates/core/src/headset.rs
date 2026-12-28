//! Headsets: the ones paired with this relay, the pairing conversation, the connections
//! and what each one plays. One task owns all of it. The server's connections and the core
//! report to it through [`Headsets`], and it publishes its part of the snapshot.
//!
//! A paired headset holds a token: 32 random bytes Relay gives it once. The
//! relay keeps only the token's SHA-256, so its files hold nothing a reader could sign in
//! with, and checks a token by hashing it and comparing in constant time. Forgetting a
//! headset drops its hash at once, for the server's requests and its connection alike.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};

use crate::lookup::install::hex;
use crate::model::{
    Control, Decode, Failure, Headset, HeadsetCommand, HeadsetState, ItemId, Notice, Status,
};
use crate::relay::Publish;
use crate::store::{Place, Store};
use crate::{log, text, time};

const KEPT: &str = "headsets.json";
const CHILD_ID: &str = "local-id.json";
/// How long a code waits for the user to confirm it on the PC.
const PAIRING_LIMIT: Duration = Duration::from_secs(120);
/// The longest a device has to wait from one pairing request to its next. The wait starts at
/// two seconds and doubles with each request until one succeeds, so that a device which keeps
/// asking leaves the others their turn.
const LONGEST_PAUSE: Duration = Duration::from_secs(10 * 60);
/// A device that hasn't asked for this long starts over.
const PAUSE_FORGOTTEN: Duration = Duration::from_secs(20 * 60);
/// Videos sent to headsets whose outcome is still awaited.
const OPENS_KEPT: usize = 16;
/// The protocol version this relay speaks.
pub(crate) use crate::PROTOCOL as VERSION;

/// This relay as headsets know it.
pub(crate) struct Me {
    /// Random, made once, kept.
    pub(crate) id: String,
    /// The PC's name, or the local player label.
    pub(crate) name: String,
}

/// What a headset said in its `hello`.
pub(crate) struct Hello {
    pub(crate) version: u32,
    pub(crate) device: String,
    pub(crate) name: String,
    pub(crate) app: String,
    pub(crate) token: Option<String>,
    pub(crate) decode: Decode,
    pub(crate) subscriptions: u32,
}

/// What one connection is asked to send. A connection ends when the owner of headsets drops
/// its sender.
pub(crate) enum ToLink {
    Pairing,
    Paired {
        token: String,
    },
    Ready {
        sharing: Permission,
    },
    Sharing(Permission),
    /// Sent, then the connection closes.
    Refused {
        message: String,
    },
    Open {
        item: ItemId,
        request: String,
    },
    Control(Control),
    /// `None` takes the notice away.
    Notice {
        item: ItemId,
        notice: Option<Notice>,
    },
}

/// A paired headset, as a request carrying its token shows it.
#[derive(Clone)]
pub(crate) struct Device {
    pub(crate) id: String,
    pub(crate) decode: Decode,
    pub(crate) sharing: Permission,
}

/// Only the approved link owns the strong reference. Closing the link or
/// revoking approval invalidates even requests still reading their bodies.
#[derive(Clone, Default)]
pub(crate) struct Permission(Weak<()>);

impl Permission {
    pub(crate) fn current(&self) -> bool {
        self.0.strong_count() != 0
    }
}

struct Key {
    device: Device,
    hash: [u8; 32],
}

/// A stream may outlive the control socket, but not the pairing that opened it.
pub(crate) struct MediaAccess {
    keys: watch::Receiver<Arc<Vec<Key>>>,
    hash: [u8; 32],
}

impl MediaAccess {
    pub(crate) fn current(&self) -> bool {
        self.keys
            .borrow()
            .iter()
            .any(|key| same(&key.hash, &self.hash))
    }
}

#[derive(Clone)]
pub(crate) struct Headsets {
    inbox: mpsc::UnboundedSender<Event>,
    keys: watch::Receiver<Arc<Vec<Key>>>,
    links: Arc<AtomicU64>,
    me: Arc<Me>,
}

enum Event {
    Pair {
        link: u64,
        from: IpAddr,
        code: String,
        out: mpsc::UnboundedSender<ToLink>,
    },
    Matched {
        link: u64,
        hello: Hello,
    },
    Command(HeadsetCommand, u64),
    Choose {
        job: u64,
        to: Option<String>,
    },
    Open {
        job: u64,
        item: ItemId,
        title: String,
        to: Option<String>,
    },
    Hello {
        link: u64,
        hello: Hello,
        out: mpsc::UnboundedSender<ToLink>,
    },
    Status {
        link: u64,
        status: Status,
    },
    Closed {
        link: u64,
    },
    Expired {
        link: u64,
    },
    Notice {
        device: String,
        item: ItemId,
        notice: Option<Notice>,
    },
    Unplayable {
        device: String,
        item: ItemId,
        failure: Failure,
    },
}

/// A video sent to a headset, until the headset plays it or says it can't.
struct Opened {
    request: String,
    job: u64,
    device: String,
    name: String,
    item: ItemId,
    title: String,
}

impl Headsets {
    pub(crate) fn start(
        store: Store,
        publish: Publish,
        child_token: Option<&str>,
        lan: bool,
    ) -> std::io::Result<(Headsets, Option<crate::server::Identity>)> {
        let mut identity = None;
        let (kept, name, pairing) = if let Some(token) = child_token {
            let kept = Kept {
                id: child_id(&store)?,
                devices: Vec::new(),
                certificate: None,
            };
            (kept, text::local_name(), Pairing::Child(hash(token)))
        } else {
            let mut kept: Kept = store.load(Place::Data, KEPT).unwrap_or_default();
            let fresh = kept.id.is_empty();
            if fresh {
                kept.id = new_id();
            }
            if lan {
                let pc = crate::server::Identity::load(&store, &kept.id)?;
                let certificate = Some(pc.fingerprint());
                if kept.certificate != certificate {
                    kept.devices.clear();
                    kept.certificate = certificate;
                    store.save(Place::Data, KEPT, &kept)?;
                }
                identity = Some(pc);
            } else if fresh {
                store.save(Place::Data, KEPT, &kept)?;
            }
            (kept, pc_name(), Pairing::ByCode(store))
        };
        let me = Arc::new(Me {
            id: kept.id.clone(),
            name,
        });
        let (inbox, events) = mpsc::unbounded_channel();
        let (keys_in, keys) = watch::channel(Arc::new(keys_of(&kept, &[])));
        let state = State {
            pairing,
            publish,
            inbox: inbox.clone(),
            kept,
            keys: keys_in,
            links: Vec::new(),
            asked: HashMap::new(),
            requests: 0,
            opens: Vec::new(),
        };
        state.publish();
        tokio::spawn(state.run(events));
        Ok((
            Headsets {
                inbox,
                keys,
                links: Arc::default(),
                me,
            },
            identity,
        ))
    }

    pub(crate) fn me(&self) -> &Me {
        &self.me
    }

    /// The paired headset this token belongs to.
    pub(crate) fn device(&self, token: &str) -> Option<Device> {
        let hash = hash(token);
        let keys = self.keys.borrow();
        let mut found = None;
        for key in keys.iter() {
            if same(&key.hash, &hash) {
                found = Some(key.device.clone());
            }
        }
        found
    }

    pub(crate) fn media(&self, token: &str) -> Option<(Device, MediaAccess)> {
        Some((
            self.device(token)?,
            MediaAccess {
                keys: self.keys.clone(),
                hash: hash(token),
            },
        ))
    }

    /// A number for a new connection, which names it in what it reports.
    pub(crate) fn new_link(&self) -> u64 {
        self.links.fetch_add(1, Ordering::Relaxed)
    }

    /// A connection's `hello`. What to send back comes through `out`.
    pub(crate) fn hello(&self, link: u64, hello: Hello, out: mpsc::UnboundedSender<ToLink>) {
        self.send(Event::Hello { link, hello, out });
    }

    pub(crate) fn pair(
        &self,
        link: u64,
        from: IpAddr,
        code: String,
        out: mpsc::UnboundedSender<ToLink>,
    ) {
        self.send(Event::Pair {
            link,
            from,
            code,
            out,
        });
    }

    pub(crate) fn finish_pairing(&self, link: u64, hello: Hello) {
        self.send(Event::Matched { link, hello });
    }

    pub(crate) fn status(&self, link: u64, status: Status) {
        self.send(Event::Status { link, status });
    }

    pub(crate) fn closed(&self, link: u64) {
        self.send(Event::Closed { link });
    }

    pub(crate) fn command(&self, command: HeadsetCommand, job: u64) {
        self.send(Event::Command(command, job));
    }

    /// Reserve playback on the selected connection before the lookup starts.
    pub(crate) fn choose(&self, job: u64, to: Option<String>) {
        self.send(Event::Choose { job, to });
    }

    /// Hand the video to that connection only if this is still its latest choice.
    pub(crate) fn open(&self, job: u64, item: ItemId, title: String, to: Option<String>) {
        self.send(Event::Open {
            job,
            item,
            title,
            to,
        });
    }

    /// A headset asked for the details of an item it can't play: the job that sent it there,
    /// if any, ends with why.
    pub(crate) fn unplayable(&self, device: &str, item: &ItemId, failure: &Failure) {
        self.send(Event::Unplayable {
            device: device.to_owned(),
            item: item.clone(),
            failure: failure.clone(),
        });
    }

    /// Shows a line about an item on the headset while it waits for it, or takes it away.
    pub(crate) fn notice(&self, device: &str, item: &ItemId, notice: Option<Notice>) {
        self.send(Event::Notice {
            device: device.to_owned(),
            item: item.clone(),
            notice,
        });
    }

    fn send(&self, event: Event) {
        let _ = self.inbox.send(event);
    }
}

/// What is kept on disk: Relay's id and the paired headsets.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Kept {
    id: String,
    #[serde(default)]
    certificate: Option<[u8; 32]>,
    #[serde(default, rename = "secure_devices")]
    devices: Vec<Paired>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Paired {
    id: String,
    name: String,
    app: String,
    /// The SHA-256 of its token, in hex.
    token: String,
    decode: Decode,
    seen: i64,
    share_subscriptions: bool,
}

struct Link {
    number: u64,
    device: String,
    name: String,
    app: String,
    decode: Decode,
    out: mpsc::UnboundedSender<ToLink>,
    stage: Stage,
    choice: Option<u64>,
    sharing: Option<Arc<()>>,
}

enum Stage {
    Asking {
        from: IpAddr,
        code: Option<String>,
        until: i64,
    },
    Ready {
        status: Option<Status>,
    },
}

impl Link {
    fn permission(&self) -> Permission {
        Permission(
            self.sharing
                .as_ref()
                .map(Arc::downgrade)
                .unwrap_or_default(),
        )
    }

    fn ready(&self) -> bool {
        matches!(self.stage, Stage::Ready { .. })
    }

    fn send(&self, message: ToLink) {
        let _ = self.out.send(message);
    }
}

enum Pairing {
    ByCode(Store),
    Child([u8; 32]),
}

struct State {
    pairing: Pairing,
    publish: Publish,
    inbox: mpsc::UnboundedSender<Event>,
    kept: Kept,
    keys: watch::Sender<Arc<Vec<Key>>>,
    links: Vec<Link>,
    /// Each device's pairing requests since one succeeded, and when it made the last.
    asked: HashMap<IpAddr, (u32, Instant)>,
    requests: u64,
    opens: Vec<Opened>,
}

impl State {
    async fn run(mut self, mut events: mpsc::UnboundedReceiver<Event>) {
        while let Some(event) = events.recv().await {
            if self.handle(event) {
                self.publish();
            }
        }
    }

    /// Takes in one event; `true` when the headsets' view may have changed.
    fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Pair {
                link,
                from,
                code,
                out,
            } => {
                if !matches!(self.pairing, Pairing::ByCode(_))
                    || self.links.iter().any(|l| !l.ready())
                    || self.asks_too_soon(from)
                {
                    let _ = out.send(ToLink::Refused {
                        message: text::pairing_refused(),
                    });
                    return false;
                }
                let _ = out.send(ToLink::Pairing);
                self.links.push(Link {
                    number: link,
                    device: format!("pending-{link}"),
                    name: text::a_headset(),
                    app: String::new(),
                    decode: Decode::default(),
                    out,
                    choice: None,
                    sharing: None,
                    stage: Stage::Asking {
                        from,
                        code: Some(code),
                        until: time::now() + PAIRING_LIMIT.as_secs() as i64,
                    },
                });
                let inbox = self.inbox.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(PAIRING_LIMIT).await;
                    let _ = inbox.send(Event::Expired { link });
                });
            }
            Event::Matched { link, hello } => {
                let Ok(at) = self.pending(link) else {
                    return false;
                };
                if hello.version != VERSION || hello.subscriptions != 1 || hello.token.is_some() {
                    self.links.remove(at).send(ToLink::Refused {
                        message: text::pairing_refused(),
                    });
                    return true;
                }
                let pending = &mut self.links[at];
                if let Stage::Asking { code, .. } = &mut pending.stage {
                    *code = None;
                }
                pending.device = hello.device;
                pending.name = hello.name;
                pending.app = hello.app;
                pending.decode = hello.decode;
            }
            Event::Hello { link, hello, out } => return self.hello(link, hello, out),
            Event::Status { link, status } => {
                let Some(at) = self
                    .links
                    .iter()
                    .position(|l| l.number == link && l.ready())
                else {
                    return false;
                };
                let device = self.links[at].device.clone();
                self.settle(&device, &status);
                self.links[at].stage = Stage::Ready {
                    status: Some(status),
                };
            }
            Event::Unplayable {
                device,
                item,
                failure,
            } => {
                let Some(at) = self
                    .opens
                    .iter()
                    .rposition(|o| o.device == device && o.item == item)
                else {
                    return false;
                };
                let opened = self.opens.remove(at);
                let why = text::not_played(&opened.title, &opened.name, &failure);
                self.publish.job(opened.job, Err(why));
                return false;
            }
            Event::Closed { link } => {
                let Some(at) = self.links.iter().position(|l| l.number == link) else {
                    return false;
                };
                let closed = self.links.remove(at);
                self.publish.log.record("headset disconnected");
                if closed.ready()
                    && let Some(paired) = self.paired_mut(&closed.device)
                {
                    paired.seen = time::now();
                    self.save();
                }
            }
            Event::Expired { link } => {
                let Some(at) = self
                    .links
                    .iter()
                    .position(|l| l.number == link && matches!(l.stage, Stage::Asking { .. }))
                else {
                    return false;
                };
                let expired = self.links.remove(at);
                self.publish.log.record("pairing expired");
                expired.send(ToLink::Refused {
                    message: text::pairing_timed_out(),
                });
            }
            Event::Notice {
                device,
                item,
                notice,
            } => {
                if let Some(link) = self.links.iter().find(|l| l.device == device && l.ready()) {
                    link.send(ToLink::Notice { item, notice });
                }
                return false;
            }
            Event::Choose { job, to } => {
                if let Ok(link) = self.target(to.as_deref()) {
                    link.choice = Some(job);
                }
                return false;
            }
            Event::Open {
                job,
                item,
                title,
                to,
            } => {
                self.requests += 1;
                let request = format!("r{}", self.requests);
                let result = match self.links.iter().find(|link| link.choice == Some(job)) {
                    Some(link) => {
                        let sent = link.out.send(ToLink::Open {
                            item: item.clone(),
                            request: request.clone(),
                        });
                        if sent.is_err() {
                            self.publish.job(job, Ok(text::saved_to_sent(&title)));
                            return false;
                        }
                        let message = text::sent_to(&title, &link.name);
                        let opened = Opened {
                            request,
                            job,
                            device: link.device.clone(),
                            name: link.name.clone(),
                            item,
                            title,
                        };
                        if self.opens.len() == OPENS_KEPT {
                            self.opens.remove(0);
                        }
                        self.opens.push(opened);
                        Ok(message)
                    }
                    None => match self.target(to.as_deref()) {
                        Err(why) => Ok(text::sent_not_played(&title, &why)),
                        Ok(_) => Ok(text::saved_to_sent(&title)),
                    },
                };
                self.publish.job(job, result);
                return false;
            }
            Event::Command(command, job) => {
                let result = self.command(command);
                self.publish.job(job, result);
            }
        }
        true
    }

    fn hello(&mut self, link: u64, hello: Hello, out: mpsc::UnboundedSender<ToLink>) -> bool {
        if hello.version != VERSION || hello.subscriptions != 1 {
            self.publish
                .log
                .record("headset refused: incompatible protocol");
            let _ = out.send(ToLink::Refused {
                message: text::other_version(hello.version > VERSION || hello.subscriptions > 1),
            });
            return false;
        }
        let paired = match self.pairing {
            Pairing::ByCode(_) => hello.token.as_deref().is_some_and(|token| {
                let hash = hex(&hash(token));
                self.kept
                    .devices
                    .iter()
                    .any(|d| d.id == hello.device && same_text(&d.token, &hash))
            }),
            Pairing::Child(expected) => {
                if !self.authorize_child(&hello, &expected) {
                    self.publish.log.record("local connection refused");
                    let _ = out.send(ToLink::Refused {
                        message: text::local_failed(),
                    });
                    return false;
                }
                true
            }
        };
        if !paired {
            let _ = out.send(ToLink::Refused {
                message: text::pairing_refused(),
            });
            return false;
        }
        self.drop_links(&hello.device);
        let mut sharing = None;
        let stage = {
            self.publish.log.record("headset connected");
            let (name, app, decode) = (hello.name.clone(), hello.app.clone(), &hello.decode);
            if let Some(device) = self.paired_mut(&hello.device) {
                if device.share_subscriptions {
                    sharing = Some(Arc::new(()));
                }
                device.name = name;
                device.app = app;
                device.decode = decode.clone();
                device.seen = time::now();
                self.save();
            }
            Stage::Ready { status: None }
        };
        self.links.push(Link {
            number: link,
            device: hello.device,
            name: hello.name,
            app: hello.app,
            decode: hello.decode,
            out,
            stage,
            choice: None,
            sharing,
        });
        if let Some(link) = self.links.last() {
            self.update_keys();
            link.send(ToLink::Ready {
                sharing: link.permission(),
            });
        }
        true
    }

    /// The first authenticated hello binds the player's device id for this launch.
    /// Keep its key after disconnect so media can outlive the control link.
    fn authorize_child(&mut self, hello: &Hello, expected: &[u8; 32]) -> bool {
        if !hello
            .token
            .as_deref()
            .is_some_and(|t| same(&hash(t), expected))
        {
            return false;
        }
        if let Some(owner) = self.kept.devices.first() {
            return owner.id == hello.device;
        }
        self.kept.devices.push(Paired {
            id: hello.device.clone(),
            name: hello.name.clone(),
            app: hello.app.clone(),
            token: hex(expected),
            decode: hello.decode.clone(),
            seen: time::now(),
            share_subscriptions: true,
        });
        true
    }

    /// Counts a pairing request from this device, or says that it has to wait.
    fn asks_too_soon(&mut self, from: IpAddr) -> bool {
        self.asked
            .retain(|_, (_, last)| last.elapsed() < PAUSE_FORGOTTEN);
        let (times, last) = self.asked.entry(from).or_insert((0, Instant::now()));
        let pause = Duration::from_secs(2_u64.saturating_pow(*times)).min(LONGEST_PAUSE);
        if *times > 0 && last.elapsed() < pause {
            return true;
        }
        *times += 1;
        *last = Instant::now();
        false
    }

    fn pending(&self, request: u64) -> Result<usize, Failure> {
        self.links
            .iter()
            .position(|link| {
                link.number == request
                    && matches!(link.stage, Stage::Asking { until, .. } if until > time::now())
            })
            .ok_or_else(text::not_asking)
    }

    fn command(&mut self, command: HeadsetCommand) -> Result<String, Failure> {
        match command {
            HeadsetCommand::Confirm { request } => {
                let at = self.pending(request)?;
                let link = &self.links[at];
                if !matches!(link.stage, Stage::Asking { code: None, .. }) || link.out.is_closed() {
                    return Err(text::not_asking());
                }
                let token = new_token().ok_or_else(text::pairing_failed)?;
                let paired = Paired {
                    id: link.device.clone(),
                    name: link.name.clone(),
                    app: link.app.clone(),
                    token: hex(&hash(&token)),
                    decode: link.decode.clone(),
                    seen: time::now(),
                    share_subscriptions: false,
                };
                let mut next = self.kept.clone();
                next.devices.retain(|d| d.id != paired.id);
                next.devices.push(paired);
                if let Err(e) = self.commit(next) {
                    self.links.remove(at).send(ToLink::Refused {
                        message: e.message.clone(),
                    });
                    return Err(e);
                }
                let link = &mut self.links[at];
                if let Stage::Asking { from, .. } = link.stage {
                    self.asked.remove(&from);
                }
                link.stage = Stage::Ready { status: None };
                let (device, name) = (link.device.clone(), link.name.clone());
                let out = link.out.clone();
                self.links
                    .retain(|l| l.device != device || l.number == request);
                self.update_keys();
                out.send(ToLink::Paired { token })
                    .map_err(|_| text::not_asking())?;
                self.publish
                    .log
                    .record("pairing confirmed; headset connected");
                Ok(text::paired(&name))
            }
            HeadsetCommand::Refuse { request } => {
                let at = self.pending(request)?;
                let refused = self.links.remove(at);
                self.publish.log.record("pairing refused");
                refused.send(ToLink::Refused {
                    message: text::pairing_refused(),
                });
                Ok(text::refused(&refused.name))
            }
            HeadsetCommand::Forget { device } => {
                let at = self
                    .kept
                    .devices
                    .iter()
                    .position(|d| d.id == device)
                    .ok_or_else(text::unknown_headset)?;
                let mut next = self.kept.clone();
                let forgotten = next.devices.remove(at);
                self.commit(next)?;
                self.update_keys();
                self.drop_links(&device);
                self.publish.log.record("headset forgotten");
                Ok(text::forgotten(&forgotten.name))
            }
            HeadsetCommand::ShareSubscriptions { device, allow } => {
                let mut next = self.kept.clone();
                let paired = next
                    .devices
                    .iter_mut()
                    .find(|d| d.id == device)
                    .ok_or_else(text::unknown_headset)?;
                let message = text::sharing(&paired.name, allow);
                if paired.share_subscriptions != allow {
                    paired.share_subscriptions = allow;
                    self.commit(next)?;
                    if let Some(link) = self
                        .links
                        .iter_mut()
                        .find(|l| l.device == device && l.ready())
                    {
                        link.sharing = allow.then(|| Arc::new(()));
                        let out = link.out.clone();
                        let permission = link.permission();
                        self.update_keys();
                        let _ = out.send(ToLink::Sharing(permission));
                    }
                }
                Ok(message)
            }
            HeadsetCommand::Control { device, action } => {
                let link = self.target(device.as_deref())?;
                let live =
                    matches!(&link.stage, Stage::Ready { status: Some(status) } if status.live);
                if action == Control::GoLive && !live {
                    return Err(text::not_live(&link.name));
                }
                link.send(ToLink::Control(action));
                Ok(text::controlled(action, &link.name))
            }
        }
    }

    /// What a headset's status says about a video sent to it: once it plays, or once it
    /// failed (its job then ends with why), the video is no longer awaited.
    fn settle(&mut self, device: &str, status: &Status) {
        let Some(at) = self.opens.iter().position(|o| {
            o.device == device && status.request.as_deref() == Some(o.request.as_str())
        }) else {
            return;
        };
        if status.failed {
            let opened = self.opens.remove(at);
            let why = text::headset_failed(status.reason.as_deref());
            let why = text::not_played(&opened.title, &opened.name, &why);
            self.publish.job(opened.job, Err(why));
        } else if !status.loading {
            self.opens.remove(at);
        }
    }

    /// The connected headset named, or the only one connected.
    fn target(&mut self, device: Option<&str>) -> Result<&mut Link, Failure> {
        let mut ready = self.links.iter_mut().filter(|l| l.ready());
        match device {
            Some(device) => ready
                .find(|l| l.device == device)
                .ok_or_else(text::headset_away),
            None => match (ready.next(), ready.next()) {
                (Some(link), None) => Ok(link),
                (None, _) => Err(text::no_headset()),
                (Some(_), Some(_)) => Err(text::choose_headset()),
            },
        }
    }

    /// Ends a device's connections.
    fn drop_links(&mut self, device: &str) {
        let before = self.links.len();
        self.links.retain(|link| link.device != device);
        if self.links.len() != before
            && let Some(paired) = self.paired_mut(device)
        {
            paired.seen = time::now();
            self.save();
        }
    }

    fn paired_mut(&mut self, device: &str) -> Option<&mut Paired> {
        self.kept.devices.iter_mut().find(|d| d.id == device)
    }

    /// Unlike a last-seen update, a change of permission must survive a restart.
    fn commit(&mut self, next: Kept) -> Result<(), Failure> {
        let Pairing::ByCode(store) = &self.pairing else {
            return Err(text::unknown_headset());
        };
        store.save(Place::Data, KEPT, &next).map_err(|e| {
            self.publish
                .log
                .record(format!("saving pairings failed: {:?}", e.kind()));
            text::headsets_unsaved()
        })?;
        self.kept = next;
        Ok(())
    }

    fn save(&self) {
        if let Pairing::ByCode(store) = &self.pairing {
            store.save_logged(Place::Data, KEPT, &self.kept);
        }
    }

    fn update_keys(&self) {
        self.keys
            .send_replace(Arc::new(keys_of(&self.kept, &self.links)));
    }

    fn publish(&self) {
        let mut view = Vec::new();
        for paired in &self.kept.devices {
            let mut links = self.links.iter().filter(|l| l.device == paired.id);
            let link = links.clone().find(|l| l.ready()).or_else(|| links.next());
            let (name, app, decode) = match link {
                Some(link) => (&link.name, &link.app, &link.decode),
                None => (&paired.name, &paired.app, &paired.decode),
            };
            let state = match link {
                Some(Link {
                    number,
                    stage: Stage::Asking { code, until, .. },
                    ..
                }) => HeadsetState::Asking {
                    request: *number,
                    code: code.clone(),
                    until: *until,
                },
                Some(Link {
                    stage: Stage::Ready { status },
                    ..
                }) => HeadsetState::Connected {
                    status: status.clone(),
                },
                None => HeadsetState::Away { seen: paired.seen },
            };
            view.push(Headset {
                id: paired.id.clone(),
                name: name.clone(),
                app: app.clone(),
                decode: decode.clone(),
                share_subscriptions: paired.share_subscriptions,
                state,
            });
        }
        for link in &self.links {
            let Stage::Asking { code, until, .. } = &link.stage else {
                continue;
            };
            if self.kept.devices.iter().any(|d| d.id == link.device) {
                continue;
            }
            view.push(Headset {
                id: link.device.clone(),
                name: link.name.clone(),
                app: link.app.clone(),
                decode: link.decode.clone(),
                share_subscriptions: false,
                state: HeadsetState::Asking {
                    request: link.number,
                    code: code.clone(),
                    until: *until,
                },
            });
        }
        self.publish.headsets(view);
    }
}

fn keys_of(kept: &Kept, links: &[Link]) -> Vec<Key> {
    kept.devices
        .iter()
        .filter_map(|paired| {
            let mut hash = [0u8; 32];
            for (i, byte) in hash.iter_mut().enumerate() {
                *byte = u8::from_str_radix(paired.token.get(i * 2..i * 2 + 2)?, 16).ok()?;
            }
            Some(Key {
                device: Device {
                    id: paired.id.clone(),
                    decode: paired.decode.clone(),
                    sharing: links
                        .iter()
                        .find(|l| l.device == paired.id && l.ready())
                        .map(Link::permission)
                        .unwrap_or_default(),
                },
                hash,
            })
        })
        .collect()
}

pub(crate) fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Equal, in a time that does not depend on where they differ.
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let differ = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(differ) == 0
}

fn same_text(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && std::hint::black_box(
            a.bytes()
                .zip(b.bytes())
                .fold(0u8, |acc, (x, y)| acc | (x ^ y)),
        ) == 0
}

fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0u8; N];
    match getrandom::fill(&mut bytes) {
        Ok(()) => Some(bytes),
        Err(e) => {
            log::warn(format_args!("no random numbers from the system: {e}"));
            None
        }
    }
}

pub(crate) fn new_token() -> Option<String> {
    random::<32>().map(|bytes| hex(&bytes))
}

/// A local identity is independent of any LAN pairings in the same folder.
/// Never silently replace an unreadable identity with a new one.
fn child_id(store: &Store) -> std::io::Result<String> {
    use std::io::{Error, ErrorKind};
    match std::fs::read(store.data_dir().join(CHILD_ID)) {
        Ok(bytes) => {
            let id: String = serde_json::from_slice(&bytes)?;
            if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(Error::from(ErrorKind::InvalidData));
            }
            Ok(id)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let id = new_id();
            store.save(Place::Data, CHILD_ID, &id)?;
            Ok(id)
        }
        Err(e) => Err(e),
    }
}

/// Relay's id. Only needs to be unique, so without random numbers the time will do.
fn new_id() -> String {
    match random::<16>() {
        Some(bytes) => hex(&bytes),
        None => hex(&Sha256::digest(format!(
            "{:?}{}",
            std::time::SystemTime::now(),
            std::process::id()
        )))[..32]
            .to_owned(),
    }
}

/// The PC's name as its user knows it.
fn pc_name() -> String {
    #[cfg(unix)]
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    #[cfg(not(unix))]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let name = name.trim().trim_end_matches(".local").trim().to_owned();
    if name.is_empty() {
        text::this_pc()
    } else {
        name
    }
}
