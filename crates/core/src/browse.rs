//! Each HTTP request owns its lookup. Only recent cards and their continuations
//! survive the request, in memory and scoped to the pairing and sign-in.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::model::{Failure, ItemId, ListStatus, Snapshot, TwitchAccount};
use crate::relay::Serve;
use crate::source::{Entry, sites, twitch, youtube};
use crate::{headset, text};

pub(crate) const PAGE: usize = 50;
pub(crate) const MAX_CARDS: usize = 100;
const KEPT_PAGES: usize = 32;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Root,
    Search,
    Category,
    Channel,
    Collection,
}

#[derive(Deserialize, PartialEq, Eq)]
pub(crate) struct Request {
    pub source: String,
    pub section: String,
    pub kind: Kind,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub order: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub options: HashMap<String, String>,
    #[serde(default)]
    pub recent: Vec<String>,
    #[serde(default)]
    pub cursor: String,
}

impl Request {
    /// Whether the site can filter this listing by language.
    pub fn takes_language(&self) -> bool {
        self.source == twitch::NAME
            && (self.kind == Kind::Category || (self.kind == Kind::Root && self.section == "top"))
    }

    /// Whether this listing can leave out Shorts.
    pub fn takes_shorts(&self) -> bool {
        self.source == youtube::NAME
            && (self.kind == Kind::Channel || (self.kind == Kind::Root && self.section == "subs"))
    }

    pub fn hides_shorts(&self) -> bool {
        self.takes_shorts() && self.options.get("shorts").is_some_and(|c| c == "hide")
    }
}

#[derive(Clone)]
pub(crate) enum Card {
    Video {
        entry: Entry,
        channel: String,
        category: String,
        avatar: String,
        group: String,
        format: &'static str,
    },
    Channel {
        id: String,
        title: String,
        picture: Option<String>,
        note: String,
        exact: Option<Exact>,
    },
    Category {
        id: String,
        title: String,
        picture: Option<String>,
    },
    Collection {
        id: String,
        title: String,
        picture: Option<String>,
        note: String,
        group: String,
    },
}

#[derive(Clone)]
pub(crate) enum Exact {
    Offline,
    Live { category: String },
}

impl Card {
    pub fn video(entry: Entry, channel: String) -> Self {
        Self::Video {
            entry,
            channel,
            category: String::new(),
            avatar: String::new(),
            group: String::new(),
            format: "",
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Video { entry, .. } => entry.id.as_str(),
            Self::Channel { id, .. } | Self::Category { id, .. } | Self::Collection { id, .. } => {
                id
            }
        }
    }
}

#[derive(Clone)]
pub(crate) enum Next {
    Offset(usize),
    Search(youtube::Search),
    Twitch(twitch::Cursor),
    Site(String),
}

pub(crate) enum Status {
    List(ListStatus),
    Partial { message: &'static str, more: bool },
    Expired,
}

impl Default for Status {
    fn default() -> Self {
        Self::List(ListStatus::Ready)
    }
}

#[derive(Default)]
pub(crate) struct Page {
    pub items: Vec<Card>,
    pub status: Status,
    pub empty: String,
    pub next: Option<Next>,
    pub orders: Vec<(String, String)>,
    pub languages: Vec<(String, String)>,
}

impl Page {
    pub fn slice<T>(data: &[T], offset: usize, card: impl Fn(&T) -> Option<Card>) -> Self {
        let end = (offset + PAGE).min(data.len());
        Self {
            items: data
                .get(offset..end)
                .unwrap_or_default()
                .iter()
                .filter_map(card)
                .collect(),
            next: (end < data.len()).then_some(Next::Offset(end)),
            ..Self::default()
        }
    }
}

struct Kept {
    pairing: [u8; 32],
    account: Option<u64>,
    request: Request,
    cursor: String,
    page: Arc<Page>,
    next: String,
}

pub(crate) struct Browser {
    pub(crate) youtube: Arc<youtube::YouTube>,
    twitch: Arc<twitch::Twitch>,
    http: reqwest::Client,
    child: bool,
    recent: Mutex<VecDeque<Kept>>,
}

impl Browser {
    pub fn new(
        youtube: Arc<youtube::YouTube>,
        twitch: Arc<twitch::Twitch>,
        http: reqwest::Client,
        mode: Serve,
    ) -> Self {
        Self {
            youtube,
            twitch,
            http,
            child: mode == Serve::Child,
            recent: Mutex::default(),
        }
    }

    pub fn offers_setup(&self, request: &Request) -> bool {
        self.child && request.source == youtube::NAME && request.kind == Kind::Search
    }

    pub async fn page(
        &self,
        mut request: Request,
        token: &str,
        snapshot: &Snapshot,
    ) -> Result<(Arc<Page>, String), Failure> {
        let empty = |status| {
            (
                Arc::new(Page {
                    status,
                    ..Page::default()
                }),
                String::new(),
            )
        };
        let pairing = headset::hash(token);
        let account = if request.source == twitch::NAME {
            if !matches!(snapshot.twitch.account, TwitchAccount::SignedIn { .. })
                || self.twitch.account().is_none()
            {
                return Ok(empty(Status::List(ListStatus::Needs {
                    message: text::twitch_needs_sign_in(),
                })));
            }
            self.twitch.account()
        } else {
            None
        };
        let cursor = std::mem::take(&mut request.cursor);
        let (resume, partial) = {
            let kept = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            let matches =
                |k: &Kept| k.pairing == pairing && k.account == account && k.request == request;
            let resume = if cursor.is_empty() {
                None
            } else {
                let Some(next) = kept
                    .iter()
                    .find(|k| k.next == cursor && matches(k))
                    .and_then(|k| k.page.next.clone())
                else {
                    return Ok(empty(Status::Expired));
                };
                Some(next)
            };
            // Only the last answer for this exact page can supply a retry.
            let partial = kept
                .iter()
                .find(|k| k.cursor == cursor && matches(k))
                .filter(|k| matches!(k.page.status, Status::Partial { .. }))
                .map(|k| k.page.clone());
            (resume, partial)
        };
        let mut page = match (request.source.as_str(), resume) {
            (youtube::NAME, resume) => {
                self.youtube
                    .browse(&request, resume, snapshot, partial.as_deref())
                    .await?
            }
            (twitch::NAME, None) => {
                self.twitch
                    .browse(&request, twitch::Cursor::default())
                    .await?
            }
            (twitch::NAME, Some(Next::Twitch(cursor))) => {
                self.twitch.browse(&request, cursor).await?
            }
            (_, resume) => sites::browse(&self.http, &request, resume).await?,
        };
        if request.source == twitch::NAME && account != self.twitch.account() {
            return Ok(empty(Status::Expired));
        }
        let mut ids = HashSet::new();
        page.items.retain(|row| ids.insert(row.id().to_owned()));
        if page.items.len() > MAX_CARDS {
            return Err(text::browse::expired());
        }
        let next = if page.next.is_some() {
            headset::new_token().ok_or_else(text::stopped)?
        } else {
            String::new()
        };
        let page = Arc::new(page);
        let mut kept = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        kept.truncate(KEPT_PAGES - 1);
        kept.push_front(Kept {
            pairing,
            account,
            request,
            cursor,
            page: page.clone(),
            next: next.clone(),
        });
        Ok((page, next))
    }

    pub fn video(&self, token: &str, id: &ItemId) -> Option<Entry> {
        let pairing = headset::hash(token);
        let kept = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        kept.iter()
            .filter(|k| {
                k.pairing == pairing && (k.account.is_none() || k.account == self.twitch.account())
            })
            .flat_map(|k| &k.page.items)
            .find_map(|row| match row {
                Card::Video { entry, .. } if entry.id == *id => Some(entry.clone()),
                _ => None,
            })
    }

    /// A child has exactly one authenticated player. The setup pipe accepts
    /// only IDs actually returned to that player on this launch.
    #[cfg(target_os = "linux")]
    pub fn creator(&self, id: &str) -> Option<youtube::Creator> {
        let kept = self.recent.lock().unwrap_or_else(|e| e.into_inner());
        kept.iter()
            .filter(|k| self.offers_setup(&k.request))
            .flat_map(|k| &k.page.items)
            .find(|row| row.id() == id)
            .and_then(youtube::channel_from_result)
    }
}
