//! The desktop's Sent history and subscription previews. Headsets get a directory
//! revision, independent of Sent and of any headset's browsing.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::{self, ItemId, ListId, ListStatus, TwitchAccount};
use crate::source::Entry;
use crate::store::{Place, Store};
use crate::text;

const SENT: &str = "sent.json";
const SENT_CAP: usize = 60;

const SOURCE_LISTS: [ListId; 2] = [ListId::YouTubeSubscriptions, ListId::YouTubeLive];

pub(crate) struct Catalog {
    store: Store,
    published: HashMap<ListId, (ListStatus, Vec<Entry>)>,
    sent: Vec<Sent>,
    channels: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Sent {
    entry: Entry,
    at: i64,
}

impl Catalog {
    pub(crate) fn load(store: Store) -> Catalog {
        Catalog {
            sent: store.load(Place::Data, SENT).unwrap_or_default(),
            channels: 0,
            published: HashMap::new(),
            store,
        }
    }

    pub(crate) fn publish(&mut self, id: ListId, status: ListStatus, entries: Vec<Entry>) {
        self.published.insert(id, (status, entries));
    }

    pub(crate) fn channels(&mut self, channels: &[model::Channel]) {
        let mut hash = Fnv::default();
        for channel in channels {
            hash.write(channel.id.as_bytes());
            hash.write(channel.title.as_bytes());
        }
        self.channels = hash.finish();
    }

    /// Puts an entry at the top of the Sent list, once.
    pub(crate) fn sent(&mut self, entry: Entry, at: i64) {
        self.sent.retain(|sent| sent.entry.id != entry.id);
        self.sent.insert(0, Sent { entry, at });
        self.sent.truncate(SENT_CAP);
        self.store.save_logged(Place::Data, SENT, &self.sent);
    }

    /// Any list's entry with this id.
    pub(crate) fn find(&self, id: &ItemId) -> Option<&Entry> {
        self.sent
            .iter()
            .map(|sent| &sent.entry)
            .chain(self.published.values().flat_map(|(_, entries)| entries))
            .find(|entry| &entry.id == id)
    }

    /// The lists with their notes worded for `now`.
    pub(crate) fn view(&self, now: i64, account: &TwitchAccount) -> model::Catalog {
        let mut lists = Vec::new();
        for id in SOURCE_LISTS {
            if let Some((status, entries)) = self.published.get(&id) {
                let items = entries
                    .iter()
                    .map(|e| e.item(text::note(&e.about, now)))
                    .collect();
                lists.push(list(id, status.clone(), items));
            }
        }
        let mut catalog_hash = Fnv::default();
        // A headset asks again for what the lists offer only when this changes.
        catalog_hash.write(env!("CARGO_PKG_VERSION").as_bytes());
        if let TwitchAccount::SignedIn { name } = account {
            catalog_hash.write(b"twitch");
            catalog_hash.write(name.as_bytes());
        }
        catalog_hash.write(&self.channels.to_le_bytes());
        for list in &lists {
            catalog_hash.write(&list.revision.to_le_bytes());
        }
        let sent = self
            .sent
            .iter()
            .map(|sent| sent.entry.item(text::sent_note(sent.at, now)))
            .collect();
        lists.push(list(ListId::Sent, ListStatus::Ready, sent));
        model::Catalog {
            revision: catalog_hash.finish(),
            lists,
        }
    }
}

fn list(id: ListId, status: ListStatus, items: Vec<model::Item>) -> model::List {
    let mut list = model::List {
        id,
        name: text::list_name(id),
        revision: 0,
        status,
        items,
        empty: text::list_empty(id),
    };
    list.revision = revision(&list);
    list
}

/// A list's content hash, kept below 2^53 so it stays exact as a JSON number.
fn revision(list: &model::List) -> u64 {
    let mut hash = Fnv::default();
    let content = (&list.name, &list.status, &list.items, &list.empty);
    if let Ok(bytes) = serde_json::to_vec(&content) {
        hash.write(&bytes);
    }
    hash.finish()
}

/// FNV-1a: stable across builds and platforms, unlike the standard library's hasher.
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn finish(&self) -> u64 {
        self.0 & ((1 << 53) - 1)
    }
}
