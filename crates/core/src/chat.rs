//! Chat beside a video, for the headsets that ask for it (`docs/protocol.md`, "Chat").
//!
//! A source that has chat sets [`crate::Playable::chat`] and implements
//! [`crate::source::Source::chat`]: one future that reads the site and hands what it finds
//! to a [`Writer`]. It runs while somebody watches and is dropped when nobody does. It
//! connects, reads, and connects again when it has to. If it ends by itself, there is no
//! chat, and it can give a sentence why. Everything else is done here, for every source
//! alike: cleaning and limiting text, places in the video, what each headset gets and when.
//!
//! A source cuts a message into text and the site's own emotes. When it also names the
//! [room](Writer::room), words that 7TV and BetterTTV have a picture for become pictures too.

mod clock;
mod emotes;
mod pictures;
mod place;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use reqwest::Client;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, SetOnce, watch};

use self::clock::Clocks;
pub(crate) use self::clock::Follower;
use self::emotes::Emotes;
use self::pictures::{Finished, Pictures};
pub(crate) use self::pictures::{Picture, Prepared, TWITCH};
use self::place::Place;
use crate::model::{ItemId, Status};
use crate::relay::Asks;

/// How long a chat is kept after its last headset left.
const KEEP: Duration = Duration::from_secs(30);
/// Messages taken from a site in a second. More would overrun what a headset holds.
const RATE: f64 = 60.0;
const MESSAGES: usize = 10_000;
const BYTES: usize = 4 * 1024 * 1024;
/// Removals kept for headsets that haven't been told yet.
const REMOVALS: usize = 1_000;
/// A message is looked for among this many before it, in case the site repeats itself.
const REPEATS: usize = 500;

const ID_BYTES: usize = 128;
const NAME_CHARS: usize = 100;
const TEXT_CHARS: usize = 500;

/// Seconds of chat a headset gets ahead of its picture.
const AHEAD: f64 = 5.0;
/// Seconds the picture may step back before chat starts again from there.
const BACK: f64 = 2.0;
/// Messages before the viewer's place that a restart repeats.
const BEFORE: usize = 50;
/// More unsent messages already due than this, and chat starts again instead.
const DUE: usize = 200;
const REMOVED_AT_ONCE: usize = 100;
/// The largest answer, and what is set aside in it for everything but the lists.
const ANSWER_BYTES: usize = 48 * 1024;
const ENVELOPE_BYTES: usize = 1024;

/// A message as its source read it.
#[derive(Serialize)]
pub(crate) struct Message {
    pub(crate) id: String,
    pub(crate) user: String,
    pub(crate) name: String,
    /// `#RRGGBB`; anything else counts as none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) colour: String,
    pub(crate) parts: Vec<Part>,
    /// When it was sent, in seconds on the site's clock, if the site says.
    #[serde(skip)]
    pub(crate) sent: Option<f64>,
}

/// A piece of a message, in reading order.
#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Part {
    Text(String),
    Picture(Picture),
}

impl Message {
    fn clean(mut self, emotes: &Emotes) -> Option<Message> {
        let opaque = |id: &str| !id.is_empty() && id.len() <= ID_BYTES;
        self.name = clean(&self.name, NAME_CHARS).trim().into();
        self.parts = emotes.parts(self.parts);
        let colour = self.colour.strip_prefix('#').unwrap_or_default();
        if colour.len() != 6 || !colour.bytes().all(|b| b.is_ascii_hexdigit()) {
            self.colour = String::new();
        }
        let whole = opaque(&self.id) && opaque(&self.user);
        (whole && !self.name.is_empty() && !self.parts.is_empty()).then_some(self)
    }
}

/// At most `limit` characters on one line, without what could disturb the text around them:
/// control characters, and marks that change the direction of writing or show nothing.
fn clean(text: &str, limit: usize) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\t' | '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => Some(' '),
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' => None,
            '\u{2066}'..='\u{206f}' | '\u{feff}' | '\u{e0000}' | '\u{e0001}' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(limit)
        .collect()
}

/// What a site took away.
pub(crate) enum Removed {
    Message(String),
    /// Everything a person wrote.
    User(String),
    All,
}

impl Removed {
    fn covers(&self, message: &Message) -> bool {
        match self {
            Removed::Message(id) => message.id == *id,
            Removed::User(user) => message.user == *user,
            Removed::All => true,
        }
    }

    fn json(&self) -> Value {
        match self {
            Removed::Message(id) => json!({ "id": id }),
            Removed::User(user) => json!({ "user": user }),
            Removed::All => json!({ "all": true }),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum State {
    Connecting,
    Ready,
    /// Lost, and trying again.
    Waiting,
    /// There is no chat to read, with a sentence for the viewer when there is a reason.
    Nothing(Option<String>),
}

/// Where a source puts what it reads. Nothing here waits for a headset.
pub(crate) struct Writer(Arc<Channel>);

impl Writer {
    pub(crate) fn say(&self, message: Message) {
        let message = message.clean(&lock(&self.0.emotes));
        if let Some(message) = message {
            self.0.log().say(message);
        }
    }

    pub(crate) fn remove(&self, what: &Removed) {
        self.0.log().remove(what);
    }

    pub(crate) fn state(&self, state: State) {
        self.0.log().state = state;
    }

    /// Names the channel by its number on `site`, once that is known, to get its emotes.
    pub(crate) fn room(&self, site: &str, number: &str) {
        if (1..=20).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()) {
            let _ = self.0.room.set(format!("{site}/{number}"));
        }
    }
}

struct Kept {
    number: u64,
    /// Seconds after the log began.
    arrived: f64,
    bytes: usize,
    message: Message,
}

/// The newest messages of one chat. Messages and removals share one numbering, so a headset
/// needs only two numbers to know what it hasn't had.
struct Log {
    began: Instant,
    state: State,
    /// The number of the next message or removal.
    next: u64,
    messages: VecDeque<Kept>,
    bytes: usize,
    /// The log's time less the site's, from the message that came quickest. The site's time
    /// is never compared with this computer's, which can be wrong.
    ahead: Option<f64>,
    removals: VecDeque<(u64, Value)>,
    /// Messages that may still be taken now, and when that was worked out.
    room: f64,
    counted: f64,
}

impl Log {
    fn now(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    fn say(&mut self, message: Message) {
        let arrived = self.now();
        if let Some(sent) = message.sent {
            let ahead = arrived - sent;
            self.ahead = Some(self.ahead.map_or(ahead, |least| least.min(ahead)));
        }
        self.room = RATE.min(self.room + (arrived - self.counted) * RATE);
        self.counted = arrived;
        let mut recent = self.messages.iter().rev().take(REPEATS);
        if self.room < 1.0 || recent.any(|kept| kept.message.id == message.id) {
            return;
        }
        self.room -= 1.0;
        let bytes = size_of::<Kept>() + size_of_val(&message.parts[..]) + size(&message);
        let number = self.number();
        self.bytes += bytes;
        self.messages.push_back(Kept {
            number,
            arrived,
            bytes,
            message,
        });
        while self.messages.len() > MESSAGES || self.bytes > BYTES {
            let Some(oldest) = self.messages.pop_front() else {
                break;
            };
            self.bytes -= oldest.bytes;
        }
    }

    fn picture(&self, key: &str) -> Option<Picture> {
        let messages = self.messages.iter().rev();
        let mut parts = messages.flat_map(|kept| &kept.message.parts);
        parts.find_map(|part| match part {
            Part::Picture(picture) if picture.key() == key => Some(picture.clone()),
            _ => None,
        })
    }

    /// Headsets hear only of removals that took something away here: they hold nothing else.
    fn remove(&mut self, what: &Removed) {
        let before = self.messages.len();
        self.messages.retain(|kept| !what.covers(&kept.message));
        if self.messages.len() == before {
            return;
        }
        self.bytes = self.messages.iter().map(|kept| kept.bytes).sum();
        let number = self.number();
        self.removals.push_back((number, what.json()));
        if self.removals.len() > REMOVALS {
            self.removals.pop_front();
        }
    }
}

/// One item's chat, shared by the headsets that watch it.
struct Channel {
    log: Mutex<Log>,
    /// Each headset holds a receiver.
    readers: watch::Sender<()>,
    joined: Notify,
    room: SetOnce<String>,
    emotes: Mutex<Emotes>,
    /// For the emote services. `None` leaves chat without pictures.
    http: Option<Client>,
    moving: Arc<tokio::sync::Mutex<Finished>>,
}

impl Channel {
    fn log(&self) -> MutexGuard<'_, Log> {
        lock(&self.log)
    }
}

type Channels = Mutex<HashMap<ItemId, Arc<Channel>>>;

/// The chats being read. Empty, with nothing running, while no headset wants any.
pub(crate) struct Chats {
    asks: Asks,
    channels: Arc<Channels>,
    pictures: Pictures,
    clocks: Clocks,
}

impl Chats {
    pub(crate) fn new(asks: Asks) -> Chats {
        Chats {
            asks,
            channels: Arc::default(),
            pictures: Pictures::new(),
            clocks: Clocks::default(),
        }
    }

    /// Follows the clock of a feed that starts with `first` on its way to a headset.
    pub(crate) fn follow(&self, device: String, item: ItemId, first: &[u8]) -> Option<Follower> {
        self.clocks.follow(device, item, first)
    }

    /// Starts this item's chat for one headset, or joins it.
    pub(crate) fn open(&self, device: String, item: ItemId) -> Reader {
        let mut channels = lock(&self.channels);
        let channel = channels.entry(item.clone()).or_insert_with(|| {
            let channel = Arc::new(Channel {
                log: Mutex::new(Log {
                    began: Instant::now(),
                    state: State::Connecting,
                    next: 0,
                    messages: VecDeque::new(),
                    bytes: 0,
                    ahead: None,
                    removals: VecDeque::new(),
                    room: RATE,
                    counted: 0.0,
                }),
                readers: watch::Sender::new(()),
                joined: Notify::new(),
                room: SetOnce::new(),
                emotes: Mutex::default(),
                http: pictures::client(),
                moving: Arc::default(),
            });
            let run = run(
                self.asks.clone(),
                self.channels.clone(),
                item.clone(),
                channel.clone(),
            );
            tokio::spawn(run);
            channel
        });
        channel.joined.notify_one();
        Reader {
            device,
            item,
            clocks: self.clocks.clone(),
            wanted: Arc::default(),
            channel: channel.clone(),
            _here: channel.readers.subscribe(),
            place: Place::default(),
            state: None,
            fresh: true,
            position: 0.0,
            next: 0,
            removed: 0,
        }
    }

    /// A picture that a message kept here names, with `height` rows and at most `frames` frames.
    pub(crate) async fn picture(&self, key: &str, height: u32, frames: u32) -> Option<Prepared> {
        let channels: Vec<_> = lock(&self.channels).values().cloned().collect();
        let (channel, picture) = channels
            .iter()
            .find_map(|channel| Some((channel, channel.log().picture(key)?)))?;
        let (http, moving) = (channel.http.as_ref()?, &channel.moving);
        let pictures = &self.pictures;
        pictures.get(http, moving, &picture, height, frames).await
    }
}

async fn run(asks: Asks, channels: Arc<Channels>, item: ItemId, channel: Arc<Channel>) {
    let read = async {
        let why = match asks.chat(&item, Writer(channel.clone())).await {
            Some(chat) => chat.await,
            None => None,
        };
        channel.log().state = State::Nothing(why);
        // Asking again tries again.
        lock(&channels).remove(&item);
    };
    let unwatched = async {
        loop {
            channel.readers.closed().await;
            let joined = tokio::time::timeout(KEEP, channel.joined.notified()).await;
            let mut channels = lock(&channels);
            if joined.is_err() && channel.readers.is_closed() {
                channels.remove(&item);
                return;
            }
        }
    };
    let emotes = async {
        if let Some(http) = &channel.http {
            emotes::fetch(http, channel.room.wait().await, &channel.emotes).await;
        }
        std::future::pending().await
    };
    tokio::select! {
        () = read => {}
        () = unwatched => {}
        () = emotes => {}
    }
}

/// One headset's place in a chat.
pub(crate) struct Reader {
    device: String,
    item: ItemId,
    clocks: Clocks,
    /// The headset's feed reads its clock while this lives.
    wanted: Arc<()>,
    channel: Arc<Channel>,
    _here: watch::Receiver<()>,
    place: Place,
    /// The state last sent.
    state: Option<State>,
    /// Chat has yet to start from the viewer's place.
    fresh: bool,
    /// `currentTime` in the last status.
    position: f64,
    /// The numbers of the first message and the first removal not sent yet.
    next: u64,
    removed: u64,
}

#[derive(Default, Serialize)]
struct Answer<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    restart: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    removed: Vec<&'a Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    messages: Vec<Placed<'a>>,
}

#[derive(Serialize)]
struct Placed<'a> {
    #[serde(flatten)]
    message: &'a Message,
    at: f64,
}

fn size(value: &impl Serialize) -> usize {
    serde_json::to_string(value).map_or(ANSWER_BYTES, |json| json.len() + 1)
}

impl Reader {
    /// Whether this is the chat of the video a status names.
    pub(crate) fn reads(&self, status: &Status) -> bool {
        status.id.as_deref() == Some(self.item.as_str())
    }

    /// The one message a status may be answered with, if there is anything to say.
    pub(crate) fn answer(&mut self, status: &Status) -> Option<String> {
        let log = self.channel.log();
        let mut answer = Answer {
            kind: "chat",
            id: self.item.as_str(),
            ..Answer::default()
        };
        if self.state.as_ref() != Some(&log.state) {
            self.state = Some(log.state.clone());
            (answer.state, answer.text) = match &log.state {
                State::Connecting => (Some("connecting"), None),
                State::Ready => (Some("ready"), None),
                State::Waiting => (Some("waiting"), None),
                State::Nothing(why) => (Some("none"), why.as_deref()),
            };
        }
        let position = status.current_time.unwrap_or_default();
        let now = log.now();
        let ahead = log.ahead;
        let clock =
            self.clocks
                .offset(&self.wanted, &self.device, &self.item, position, |offset| {
                    ahead
                        .is_some_and(|ahead| place::can_be(now - ahead + offset - position, status))
                });
        let clock = clock.zip(ahead).map(|(offset, ahead)| offset - ahead);
        self.fresh |= self.place.check(status, now, clock);
        if !matches!(log.state, State::Nothing(_))
            && let Some(offset) = self.place.offset()
        {
            let due = log
                .messages
                .partition_point(|kept| kept.arrived + offset <= position);
            let mut from = log.messages.partition_point(|kept| kept.number < self.next);
            if self.fresh || position < self.position - BACK || due > from + DUE {
                from = due.saturating_sub(BEFORE);
                self.next = log.messages.get(from).map_or(log.next, |kept| kept.number);
                self.removed = log.next;
                self.fresh = false;
                answer.restart = true;
            }
            let mut room = ANSWER_BYTES - ENVELOPE_BYTES;
            let first = log
                .removals
                .partition_point(|(number, _)| *number < self.removed);
            let mut removals = log.removals.range(first..);
            for (number, removed) in removals.by_ref().take(REMOVED_AT_ONCE) {
                room = room.saturating_sub(size(removed));
                answer.removed.push(removed);
                self.removed = number + 1;
            }
            // What was written after a removal that has to wait, waits with it.
            let until = removals.next().map_or(log.next, |(number, _)| *number);
            for kept in log.messages.range(from..) {
                let at = kept.arrived + offset;
                let placed = Placed {
                    message: &kept.message,
                    at: (at * 100.0).round() / 100.0,
                };
                let size = size(&placed);
                if at > position + AHEAD || kept.number > until || size > room {
                    break;
                }
                room -= size;
                answer.messages.push(placed);
                self.next = kept.number + 1;
            }
        }
        self.position = position;
        let silent = answer.state.is_none()
            && !answer.restart
            && answer.removed.is_empty()
            && answer.messages.is_empty();
        if silent {
            return None;
        }
        serde_json::to_string(&answer).ok()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}
