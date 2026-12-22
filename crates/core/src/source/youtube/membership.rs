//! The shared record contains only channel ids and the removals each edit has seen.
//! Names from imports belong to this Relay. Feed titles live with the cached feeds.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};

use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use super::import::is_channel_id;
use crate::lookup::install::hex;
use crate::model::{Channel, Failure};
use crate::store::{Place, Store};
use crate::{log, text};

const FILE: &str = "youtube-subscriptions.json";
const COLLECTION: &str = "youtube.subscriptions";
const MAX_FILE: usize = 16 * 1024 * 1024;
pub(super) const MAX_CHANNELS: usize = 10_000;
const MAX_REMOVALS: usize = 20_000;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    id: String,
    present: bool,
    removals: Vec<String>,
}

impl Member {
    fn merge(&mut self, other: &mut Self) {
        // A present input wins only if it already knew every removal in the union.
        let (ours, theirs) = (self.removals.len(), other.removals.len());
        self.removals.append(&mut other.removals);
        self.removals.sort_unstable();
        self.removals.dedup();
        let all = self.removals.len();
        self.present = (self.present && ours == all) || (other.present && theirs == all);
    }
}

/// The full record exchanged between copies. Entries and removal ids are sorted on write.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    version: u8,
    collection: String,
    #[serde(deserialize_with = "members")]
    entries: Vec<Member>,
}

// A derived Rust struct also accepts positional JSON arrays. Require named
// fields at every level of an exchange, while retaining duplicate-key checks.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(Fields(std::marker::PhantomData))
    }
}

fn members<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Member>, D::Error> {
    let entries = Vec::<Object<Member>>::deserialize(d)?;
    Ok(entries.into_iter().map(|entry| entry.0).collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contribution {
    group: String,
    #[serde(deserialize_with = "contribution_record")]
    record: Record,
}

// The field is required. Only an explicit null means the player has no record yet.
fn contribution_record<'de, D: Deserializer<'de>>(d: D) -> Result<Record, D::Error> {
    Ok(match Option::<Object<Record>>::deserialize(d)? {
        Some(Object(record)) => record,
        None => Record::empty(),
    })
}

/// The bound group and the hash of the record alone, independent of local names.
#[derive(Clone, Serialize)]
pub(crate) struct Revision {
    pub(crate) group: Option<String>,
    pub(crate) revision: String,
}

#[derive(Serialize)]
pub(crate) struct Committed {
    #[serde(flatten)]
    pub(super) state: Revision,
    pub(super) record: Record,
}

pub(crate) enum ExchangeError {
    Revoked,
    DifferentGroup,
    TooLarge,
    Unavailable,
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

impl Contribution {
    /// Includes the envelope. The largest compact union fits with room to spare.
    pub(crate) const MAX_BYTES: usize = 2 * 1024 * 1024;

    pub(crate) fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > Self::MAX_BYTES {
            return None;
        }
        let Object(mut incoming) = serde_json::from_slice::<Object<Self>>(bytes).ok()?;
        if !valid_id(&incoming.group) {
            return None;
        }
        incoming.record.check().ok()?;
        Some(incoming)
    }
}

impl Record {
    fn empty() -> Self {
        Self {
            version: 1,
            collection: COLLECTION.into(),
            entries: Vec::new(),
        }
    }

    fn check(&mut self) -> Result<(), Failure> {
        if self.version != 1 || self.collection != COLLECTION {
            return Err(text::invalid_subscriptions());
        }
        self.check_size()?;
        self.entries.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        if self.entries.windows(2).any(|pair| pair[0].id == pair[1].id) {
            return Err(text::invalid_subscriptions());
        }
        for member in &mut self.entries {
            let ids = &mut member.removals;
            ids.sort_unstable();
            if !is_channel_id(&member.id)
                || (!member.present && ids.is_empty())
                || ids.windows(2).any(|pair| pair[0] == pair[1])
                || ids.iter().any(|id| !valid_id(id))
            {
                return Err(text::invalid_subscriptions());
            }
        }
        Ok(())
    }

    fn check_size(&self) -> Result<(), Failure> {
        if self.entries.len() > MAX_CHANNELS
            || self.entries.iter().map(|m| m.removals.len()).sum::<usize>() > MAX_REMOVALS
        {
            return Err(text::subscriptions_too_large());
        }
        Ok(())
    }

    fn get(&self, id: &str) -> Option<&Member> {
        self.entries
            .binary_search_by(|m| m.id.as_str().cmp(id))
            .ok()
            .map(|i| &self.entries[i])
    }

    /// Imports have no knowledge of removals. A single add uses the list as it was
    /// when the user asked, even if resolving a handle took a while.
    pub(super) fn additions(channels: &[Channel], seen: Option<&Saved>) -> Result<Self, Failure> {
        let mut record = Self::empty();
        for channel in channels {
            if !is_channel_id(&channel.id) {
                return Err(text::not_a_channel());
            }
            let previous = seen.and_then(|s| s.record.get(&channel.id));
            record.entries.push(Member {
                id: channel.id.clone(),
                present: true,
                removals: previous.map(|m| m.removals.clone()).unwrap_or_default(),
            });
        }
        // Different links in one import can resolve to the same id.
        record.entries.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        record.entries.dedup_by(|a, b| a.id == b.id);
        Ok(record)
    }

    pub(super) fn removal(id: String) -> Result<Self, Failure> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| text::subscriptions_unsaved())?;
        let mut record = Self::empty();
        record.entries.push(Member {
            id,
            present: false,
            removals: vec![hex(&bytes)],
        });
        Ok(record)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    pub(super) record: Record,
    titles: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) group: Option<String>,
}

impl Saved {
    pub(super) fn open(store: &Store) -> Result<Self, Failure> {
        if let Some(bytes) = read(store)? {
            let mut saved: Self =
                serde_json::from_slice(&bytes).map_err(|_| text::invalid_subscriptions())?;
            saved.record.check()?;
            if saved.group.as_deref().is_some_and(|id| !valid_id(id))
                || !saved.titles.keys().all(|id| saved.contains(id))
            {
                return Err(text::invalid_subscriptions());
            }
            return Ok(saved);
        }

        Ok(Self {
            record: Record::empty(),
            titles: BTreeMap::new(),
            group: None,
        })
    }

    pub(super) fn revision(&self) -> Result<Revision, Failure> {
        let bytes = serde_json::to_vec(&self.record).map_err(|_| text::subscriptions_unsaved())?;
        Ok(Revision {
            group: self.group.clone(),
            revision: hex(&Sha256::digest(bytes)),
        })
    }

    /// Bind only together with the first successful merge. Both inputs have already
    /// been checked, so only a union over the limits can fail here.
    pub(super) fn joined(&self, incoming: Contribution) -> Result<Self, ExchangeError> {
        if self.group.as_ref().is_some_and(|g| g != &incoming.group) {
            return Err(ExchangeError::DifferentGroup);
        }
        let mut next = self
            .merged(incoming.record, &[])
            .map_err(|_| ExchangeError::TooLarge)?;
        next.group = Some(incoming.group);
        Ok(next)
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.record.get(id).is_some_and(|m| m.present)
    }

    pub(super) fn still_present(&self, id: &str, before: &Self) -> bool {
        self.contains(id) && self.record.get(id) == before.record.get(id)
    }

    pub(super) fn channels(&self) -> impl Iterator<Item = Channel> {
        self.record
            .entries
            .iter()
            .filter(|m| m.present)
            .map(|m| Channel {
                id: m.id.clone(),
                title: self.titles.get(&m.id).unwrap_or(&m.id).clone(),
            })
    }

    pub(super) fn merged(&self, mut incoming: Record, names: &[Channel]) -> Result<Self, Failure> {
        incoming.check()?;
        let mut next = self.clone();
        let entries = &mut next.record.entries;
        entries.append(&mut incoming.entries);
        entries.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        entries.dedup_by(|other, kept| {
            if kept.id != other.id {
                return false;
            }
            kept.merge(other);
            true
        });
        next.record.check_size()?;
        next.titles
            .retain(|id, _| next.record.get(id).is_some_and(|m| m.present));
        for channel in names {
            if !self.contains(&channel.id)
                && next.contains(&channel.id)
                && !channel.title.is_empty()
            {
                next.titles
                    .entry(channel.id.clone())
                    .or_insert_with(|| channel.title.clone());
            }
        }
        Ok(next)
    }

    pub(super) fn save(&self, store: &Store) -> Result<(), Failure> {
        // Escaping a title from a file can make the saved JSON larger than the input.
        let size = serde_json::to_vec(self)
            .map_err(|_| text::subscriptions_unsaved())?
            .len();
        if size > MAX_FILE {
            return Err(text::subscriptions_too_large());
        }
        store.save(Place::Data, FILE, self).map_err(|e| {
            log::warn(format_args!("can't save {FILE}: {e}"));
            text::subscriptions_unsaved()
        })
    }
}

fn read(store: &Store) -> Result<Option<Vec<u8>>, Failure> {
    let path = store.data_dir().join(FILE);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() => {}
        _ => return Err(text::invalid_subscriptions()),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| text::invalid_subscriptions())?;
    if bytes.len() > MAX_FILE {
        return Err(text::subscriptions_too_large());
    }
    Ok(Some(bytes))
}
