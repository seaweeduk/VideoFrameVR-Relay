//! The clock inside a live Twitch feed. Every piece of about 2 s begins with a small record of
//! when Twitch received it, beside the video's own time, in MPEG-TS and in fragmented MP4
//! alike. Some players count from the feed's first moment, so that is noted for every feed.
//! The records after it are read only while the headset wants chat: Relay steps from one
//! packet or box to the next, and looks inside those that hold a record.

use std::sync::{Arc, Mutex, Weak};

use super::lock;
use crate::model::ItemId;

const PACKET: usize = 188;
/// MPEG-TS times are 33 bits of 1/90000 s. Players take one from more than [`EARLIER`] before
/// the first as having gone past the end.
const WRAP: f64 = (1_u64 << 33) as f64 / 90_000.0;
const EARLIER: f64 = 60.0;
/// The first record begins within so many bytes. The first read may end before it.
const START: usize = 16 * 1024;
/// Seconds two records may differ and still be of one clock.
const AGREE: f64 = 2.0;

/// The feeds being served that have a clock.
#[derive(Clone, Default)]
pub(crate) struct Clocks(Arc<Mutex<Vec<Weak<Clock>>>>);

struct Clock {
    device: String,
    item: ItemId,
    times: Mutex<Times>,
}

#[derive(Default)]
struct Times {
    /// The feed's first moment, on the stream's clock.
    start: f64,
    /// Alive while the headset wants chat with this feed.
    wanted: Weak<()>,
    /// One for each time the stream's clock jumped, oldest first.
    stretches: Vec<Stretch>,
    /// The last record, when it differs from the last stretch. It counts once the next agrees.
    odd: Option<Stretch>,
    /// Where the last record that counted was.
    last: f64,
}

#[derive(Clone, Copy)]
struct Stretch {
    /// Where it begins, counted from the feed's first moment: at the last record before it,
    /// because the jump can have come while nobody wanted the records.
    from: f64,
    /// The time so counted less Twitch's.
    offset: f64,
}

impl Times {
    fn add(&mut self, record: Stretch) {
        let agrees = |with: &Stretch| (with.offset - record.offset).abs() <= AGREE;
        if !self.stretches.last().is_some_and(agrees) {
            let mut new = match self.odd.take_if(|odd| agrees(odd)) {
                Some(odd) => odd,
                None if self.stretches.is_empty() => record,
                None => {
                    self.odd = Some(record);
                    return;
                }
            };
            new.from = new.from.min(self.last);
            self.stretches.push(new);
        }
        self.odd = None;
        self.last = record.from;
    }
}

impl Clocks {
    /// Follows a feed that starts with `first`, if it can have a clock.
    pub(crate) fn follow(&self, device: String, item: ItemId, first: &[u8]) -> Option<Follower> {
        let clock = Arc::new(Clock {
            device,
            item,
            times: Mutex::default(),
        });
        let mut follower = Follower {
            form: Form::of(first)?,
            clock: clock.clone(),
            start: None,
            looked: 0,
            next: Some(0),
        };
        follower.passed(first);
        let mut clocks = lock(&self.0);
        clocks.retain(|clock| clock.strong_count() > 0);
        clocks.push(Arc::downgrade(&clock));
        Some(follower)
    }

    /// What turns Twitch's time into the player's at `position`, when a feed says so and it
    /// `fits`. The player counts from the feed's first moment or shows the stream's own time:
    /// mpv does either, by how the feed is packed and how it was told to open it. Keeps the
    /// records coming while `wanted` lives.
    pub(super) fn offset(
        &self,
        wanted: &Arc<()>,
        device: &str,
        item: &ItemId,
        position: f64,
        fits: impl Fn(f64) -> bool,
    ) -> Option<f64> {
        let clocks = lock(&self.0);
        // The newest first: one that the player has left may take a while to end.
        let clocks = clocks.iter().rev().filter_map(Weak::upgrade);
        let mut found = None;
        for clock in clocks.filter(|clock| clock.device == device && clock.item == *item) {
            let mut times = lock(&clock.times);
            times.wanted = Arc::downgrade(wanted);
            for start in [0.0, times.start] {
                // Chat can have been asked for after the first stretch began.
                let first = times.stretches.first();
                let here = times.stretches.iter().rev();
                let here = here.filter(|s| s.from + start <= position).chain(first);
                let mut here = here.map(|s| s.offset + start);
                found = found.or_else(|| here.find(|offset| fits(*offset)));
            }
        }
        found
    }
}

/// One feed on its way to the headset. Its clock lasts as long as this does.
pub(crate) struct Follower {
    clock: Arc<Clock>,
    form: Form,
    /// The feed's first moment, on the stream's clock, and how many bytes were searched for it.
    start: Option<f64>,
    looked: usize,
    /// Where in the next bytes a packet or box begins, while the records are being read.
    next: Option<usize>,
}

impl Follower {
    pub(crate) fn passed(&mut self, bytes: &[u8]) {
        let mut times = lock(&self.clock.times);
        if self.start.is_none() {
            if self.looked >= START {
                return;
            }
            self.looked += bytes.len();
        } else if times.wanted.strong_count() == 0 {
            self.next = None;
            return;
        }
        self.next = self.form.records(self.next, bytes, |time, sent| {
            let start = *self.start.get_or_insert(time);
            times.start = start;
            times.add(self.form.stretch(start, time, sent));
        });
    }
}

/// How the feed is packed.
enum Form {
    /// MPEG-TS.
    Packets,
    /// Fragmented MP4, with the units in a second that its first track counts in.
    Boxes(f64),
}

impl Form {
    fn of(first: &[u8]) -> Option<Form> {
        if first.first() == Some(&0x47) {
            return Some(Form::Packets);
        }
        let track = find(first, b"mdhd")?;
        Some(Form::Boxes(number(first.get(track + 16..track + 20)?)))
    }

    fn stretch(&self, start: f64, time: f64, sent: f64) -> Stretch {
        let mut from = time - start;
        if matches!(self, Form::Packets) && from < -EARLIER {
            from += WRAP;
        }
        Stretch {
            from,
            offset: from - sent,
        }
    }

    /// Passes on the stream's time and Twitch's for every record that is whole in `bytes`;
    /// one that is cut is made up for by the next. `next` and the answer say where a packet
    /// or box begins, here and in the bytes that follow. Without that it is searched for.
    fn records(
        &self,
        next: Option<usize>,
        bytes: &[u8],
        mut found: impl FnMut(f64, f64),
    ) -> Option<usize> {
        let mut at = next.or_else(|| self.search(bytes))?;
        while let Some(head) = bytes.get(at..at + 8) {
            let size = number(&head[..4]) as usize;
            let (size, promising) = match self {
                // Something begins in this packet.
                Form::Packets if head[0] == 0x47 => (PACKET, head[1] & 0x40 != 0),
                Form::Boxes(_) if size >= 8 => (size, head[4..] == *b"emsg"),
                _ => return None,
            };
            if promising && let Some((time, sent)) = self.record(&bytes[at..], size) {
                found(time, sent);
            }
            at += size;
        }
        at.checked_sub(bytes.len())
    }

    fn search(&self, bytes: &[u8]) -> Option<usize> {
        match self {
            Form::Packets => {
                (0..PACKET).find(|at| (0..3).all(|n| bytes.get(at + n * PACKET) == Some(&0x47)))
            }
            Form::Boxes(_) => find(bytes, b"emsg")?.checked_sub(4),
        }
    }

    /// Reads the record at the start of `bytes`, whose first packet or box has this `size`.
    fn record(&self, bytes: &[u8], size: usize) -> Option<(f64, f64)> {
        match self {
            Form::Packets => {
                let [0, 0, 1, 0xbd, _, _, _, _, _, a, b, c, d, e, ..] = *carried(bytes)? else {
                    return None;
                };
                // 33 bits, with a marker after the third, the 18th and the last.
                let [a, b, c, d, e] = [a >> 1 & 7, b, c >> 1, d, e >> 1].map(u64::from);
                let time = a << 30 | b << 22 | c << 15 | d << 7 | e;
                let track = |packet: &[u8]| (packet[1] & 0x1f, packet[2]);
                let packets = bytes.chunks_exact(size).take(8);
                let packets = packets.filter(|packet| track(packet) == track(bytes));
                let text: Vec<u8> = packets.filter_map(carried).flatten().copied().collect();
                Some((time as f64 / 90_000.0, sent(&text)?))
            }
            Form::Boxes(scale) => {
                let (text, rest) = bytes.split_at_checked(size)?;
                let time = find(&rest[..rest.len().min(1024)], b"tfdt")? + 4;
                let long = *rest.get(time)? == 1;
                let time = rest.get(time + 4..time + if long { 12 } else { 8 })?;
                Some((number(time) / scale, sent(text)?))
            }
        }
    }
}

/// What the packet at the start of `bytes` carries after its header, which can be longer.
fn carried(bytes: &[u8]) -> Option<&[u8]> {
    let packet = bytes.get(..PACKET)?;
    let more = packet[3] & 0x20 != 0;
    packet.get(if more { 5 + usize::from(packet[4]) } else { 4 }..)
}

/// When Twitch received what a record belongs to, in seconds.
fn sent(text: &[u8]) -> Option<f64> {
    let name = b"\"ingest_r\":";
    let digits = &text[find(text, name)? + name.len()..];
    let end = digits.iter().position(|byte| !byte.is_ascii_digit())?;
    let milliseconds: f64 = str::from_utf8(&digits[..end]).ok()?.parse().ok()?;
    Some(milliseconds / 1000.0)
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|bytes| bytes == what)
}

/// A whole number, the first byte the largest.
fn number(bytes: &[u8]) -> f64 {
    bytes
        .iter()
        .fold(0.0, |n, byte| n * 256.0 + f64::from(*byte))
}
