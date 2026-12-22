//! Compiled sites supply listings and rebuild a web address from a stable video key.
//! Register each module here and add its SITE to SITES.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use reqwest::{Client, Url};

use super::{About, Entry, Given, Pending, Source, file, link, twitch, youtube};
use crate::browse::{Card, Kind, MAX_CARDS, Next, Page, Request};
use crate::model::{Decode, Failure, ItemId, Playable};
use crate::{log, text};

static SITES: &[Site] = &[];

type List =
    for<'a> fn(&'a Client, &'a Request, Option<&'a str>) -> Pending<'a, Result<Listing, Failure>>;

pub(crate) struct Site {
    pub id: &'static str,
    pub name: &'static str,
    /// Section ID, label and default search scope (empty for no search).
    pub sections: &'static [(&'static str, &'static str, &'static str)],
    pub scopes: &'static [(&'static str, &'static str)],
    icon: Option<&'static [u8]>,
    listing: List,
    /// Pure and local. The key can come from a details request after a restart.
    address: fn(&str) -> Option<Address>,
}

struct Address {
    url: String,
    live: bool,
}

#[derive(Default)]
struct Listing {
    cards: Vec<Item>,
    next: Option<String>,
    orders: Vec<(String, String)>,
    languages: Vec<(String, String)>,
    empty: String,
}

#[allow(dead_code, reason = "Constructed by registered sites only")]
enum Item {
    Video {
        key: String,
        title: String,
        by: String,
        channel: String,
        picture: Option<String>,
        length: Option<u32>,
        group: String,
    },
    Collection {
        id: String,
        title: String,
        picture: Option<String>,
        note: String,
        group: String,
    },
}

fn label(value: &str, limit: usize) -> bool {
    value.len() <= limit && !value.trim().is_empty() && !value.chars().any(char::is_control)
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub(crate) fn registered() -> impl Iterator<Item = &'static Site> {
    static VALID: LazyLock<Vec<&Site>> = LazyLock::new(|| {
        let mut ids = HashSet::from([youtube::NAME, twitch::NAME, file::NAME, link::NAME]);
        SITES
            .iter()
            .filter(|s| s.valid() && ids.insert(s.id))
            .take(14)
            .collect()
    });
    VALID.iter().copied()
}

impl Site {
    fn valid(&self) -> bool {
        let mut scopes = HashSet::new();
        let mut sections = HashSet::new();
        identifier(self.id)
            && label(self.name, 64)
            && self.scopes.len() <= 8
            && (1..=8).contains(&self.sections.len())
            && self
                .scopes
                .iter()
                .all(|&(id, name)| identifier(id) && scopes.insert(id) && label(name, 64))
            && self.sections.iter().all(|&(id, name, scope)| {
                identifier(id)
                    && sections.insert(id)
                    && label(name, 64)
                    && (scope.is_empty() || scopes.contains(scope))
            })
    }

    pub fn icon(&self) -> Option<String> {
        let png = self.icon?;
        if png.len() > 24 * 1024
            || !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
            || !png.ends_with(b"\0\0\0\0IEND\xaeB`\x82")
        {
            return None;
        }
        let width = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
        let height = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?);
        ((1..=256).contains(&width) && (1..=256).contains(&height)).then(|| super::base64(png))
    }

    fn entry(&self, key: &str) -> Option<Entry> {
        if key.len() > 200 {
            return None;
        }
        let id = ItemId::new(self.id, key)?;
        // Rebuild runs on the core task. A broken address callback must not stop it.
        let address = std::panic::catch_unwind(|| (self.address)(key)).ok()??;
        if !web_address(&address.url) {
            return None;
        }
        Some(Entry {
            id,
            locator: address.url,
            title: String::new(),
            by: String::new(),
            picture: None,
            length: None,
            live: address.live,
            about: About::Nothing,
        })
    }

    fn card(&self, item: Item) -> Option<Card> {
        match item {
            Item::Video {
                key,
                title,
                by,
                mut channel,
                picture,
                length,
                group,
            } => {
                let mut entry = self.entry(&key)?;
                entry.title = clean(title);
                entry.by = clean(by);
                entry.picture = picture.filter(|p| web_address(p));
                entry.length = length;
                if !label(&channel, 200) {
                    channel = String::new();
                } else if entry.by.trim().is_empty() {
                    entry.by = text::browse::CHANNEL.into();
                }
                Some(Card::Video {
                    entry,
                    channel,
                    group: clean(group),
                    category: String::new(),
                    avatar: String::new(),
                    format: "",
                })
            }
            Item::Collection {
                id,
                title,
                picture,
                note,
                group,
            } if label(&id, 200) => Some(Card::Collection {
                id,
                title: clean(title),
                picture: picture.filter(|p| web_address(p)),
                note: clean(note),
                group: clean(group),
            }),
            _ => None,
        }
    }
}

fn web_address(value: &str) -> bool {
    label(value, 2048)
        && (value.starts_with("https://") || value.starts_with("http://"))
        && Url::parse(value).is_ok_and(|u| u.host_str().is_some())
}

fn clean(mut value: String) -> String {
    value.truncate(value.floor_char_boundary(512));
    value.retain(|c| !c.is_control());
    value.shrink_to_fit();
    value
}

pub(crate) fn prepare(q: &mut Request) -> bool {
    let Some(site) = registered().find(|s| s.id == q.source) else {
        return false;
    };
    let Some(&(_, _, scope)) = site.sections.iter().find(|s| s.0 == q.section) else {
        return false;
    };
    if !q.options.is_empty()
        || !q.recent.is_empty()
        || !q.filter.is_empty()
        || (!q.order.is_empty() && !label(&q.order, 64))
        || (!q.language.is_empty() && !label(&q.language, 16))
    {
        return false;
    }
    match q.kind {
        Kind::Root => true,
        Kind::Search => {
            if q.scope.is_empty() {
                q.scope = if scope.is_empty() {
                    site.scopes.first().map_or("", |s| s.0)
                } else {
                    scope
                }
                .into();
            }
            site.scopes.iter().any(|s| s.0 == q.scope)
        }
        Kind::Channel | Kind::Collection => {
            q.kind = Kind::Collection;
            label(&q.id, 200)
        }
        Kind::Category => false,
    }
}

fn choices(entries: Vec<(String, String)>, limit: usize, count: usize) -> Vec<(String, String)> {
    let mut ids = HashSet::new();
    entries
        .into_iter()
        .take(count)
        .filter(|(id, name)| {
            (id.is_empty() || label(id, limit)) && label(name, 64) && ids.insert(id.clone())
        })
        .collect()
}

pub(crate) async fn browse(
    http: &Client,
    request: &Request,
    resume: Option<Next>,
) -> Result<Page, Failure> {
    let site = registered()
        .find(|s| s.id == request.source)
        .ok_or_else(text::item_gone)?;
    let resume = match &resume {
        Some(Next::Site(token)) => Some(token.as_str()),
        None => None,
        _ => return Err(text::item_gone()),
    };
    let listing = (site.listing)(http, request, resume)
        .await
        .map_err(|mut failure| {
            failure.message = clean(failure.message);
            failure
        })?;
    if listing.cards.len() > MAX_CARDS {
        log::warn(format_args!(
            "{} returned more than {MAX_CARDS} cards",
            site.id
        ));
        return Err(text::browse::expired());
    }
    Ok(Page {
        items: listing
            .cards
            .into_iter()
            .filter_map(|item| site.card(item))
            .collect(),
        next: listing
            .next
            .filter(|s| !s.is_empty() && s.len() <= 4096)
            .map(Next::Site),
        empty: clean(listing.empty),
        orders: choices(listing.orders, 64, 32),
        languages: choices(listing.languages, 16, 64),
        ..Page::default()
    })
}

struct Playback {
    site: &'static Site,
    links: Arc<link::Links>,
}

pub(crate) fn playback(links: &Arc<link::Links>) -> impl Iterator<Item = Box<dyn Source>> {
    registered().map(|site| {
        Box::new(Playback {
            site,
            links: links.clone(),
        }) as Box<dyn Source>
    })
}

impl Source for Playback {
    #[allow(
        clippy::misnamed_getters,
        reason = "Source::name is the item ID prefix"
    )]
    fn name(&self) -> &'static str {
        self.site.id
    }

    fn takes(&self, _: &Given<'_>) -> bool {
        false
    }

    fn take<'a>(&'a self, _: &'a Given<'a>) -> Pending<'a, Result<Entry, Failure>> {
        Box::pin(async { Err(text::unsupported_link()) })
    }

    fn rebuild(&self, key: &str) -> Option<Entry> {
        self.site.entry(key)
    }

    fn playable<'a>(
        &'a self,
        entry: &'a Entry,
        decode: &'a Decode,
    ) -> Pending<'a, Result<Playable, Failure>> {
        self.links.playable(entry, decode)
    }
}
