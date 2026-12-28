//! Helix owns ranking and pagination. A followed archive has two levels
//! of continuation: the followed channels, and each one's videos.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use tokio::task::JoinSet;

use super::helix::{self, Followed, Found, Helix, Stream, Video};
use super::{Twitch, encode, lists};
use crate::browse::{Card, Exact, Kind, Next, PAGE, Page, Request};
use crate::model::Failure;
use crate::text::{self, browse as words};

pub(crate) const ORDERS: &[(&str, &str, &str)] = &[
    ("", words::NEWEST, "time"),
    ("views", words::MOST_VIEWED, "views"),
    ("trending", words::TRENDING, "trending"),
];

#[derive(Clone, Default)]
pub(crate) struct Cursor {
    after: String,
    categories: HashSet<String>,
    archives: Vec<(String, String)>,
}

#[derive(Deserialize)]
struct Game {
    id: String,
    name: String,
    #[serde(default)]
    box_art_url: String,
}

#[derive(Deserialize)]
struct Profile {
    id: String,
    display_name: String,
    profile_image_url: String,
}

impl Game {
    fn card(self) -> Card {
        Card::Category {
            id: self.id,
            title: self.name,
            picture: lists::picture(&self.box_art_url, "285", "380"),
        }
    }
}

fn live(stream: &Stream) -> Option<Card> {
    Some(Card::Video {
        entry: lists::live_entry(stream)?,
        channel: stream.user_id.clone(),
        category: stream.game_id.clone(),
        avatar: String::new(),
        group: String::new(),
        format: "",
    })
}

fn page(items: Vec<Card>, after: Option<String>, empty: &str) -> Page {
    Page {
        items,
        empty: empty.into(),
        next: after.map(|after| {
            Next::Twitch(Cursor {
                after,
                ..Cursor::default()
            })
        }),
        ..Page::default()
    }
}

impl Twitch {
    pub(crate) fn account(&self) -> Option<u64> {
        self.auth.generation()
    }

    pub(crate) async fn browse(&self, request: &Request, cursor: Cursor) -> Result<Page, Failure> {
        let after = &cursor.after;
        let mut page = match (request.kind, request.section.as_str()) {
            (Kind::Search, _) => self.search(request, after).await,
            (Kind::Channel, _) => self.creator(request, after).await,
            (Kind::Category, _) => {
                let url = format!("streams?first={PAGE}&game_id={}", encode(&request.id));
                self.in_language(url, &request.language, after).await
            }
            (Kind::Root, "following") => {
                self.streams(&self.following().await?, after, words::NO_LIVE)
                    .await
            }
            (Kind::Root, "top") => {
                self.in_language(format!("streams?first={PAGE}"), &request.language, after)
                    .await
            }
            (Kind::Root, "past") => self.past(cursor).await,
            (Kind::Root, "categories") => match request.order.as_str() {
                "" | "popular" => {
                    self.games(
                        &format!("games/top?first={PAGE}"),
                        after,
                        words::NO_CATEGORY,
                    )
                    .await
                }
                "recent" => self.categories(&request.recent, words::NO_RECENT).await,
                "following" => self.followed_categories(cursor).await,
                _ => Err(text::item_gone()),
            },
            _ => Err(text::item_gone()),
        }?;
        if request.kind != Kind::Search {
            self.avatars(&mut page.items).await;
        }
        Ok(page)
    }

    // Streams and archives don't carry profile pictures. Bound the cost of
    // decoration to one batch per page, even for a directory of live streams.
    async fn avatars(&self, items: &mut [Card]) {
        let ids: HashSet<_> = items
            .iter()
            .filter_map(|card| match card {
                Card::Video { channel, .. } if !channel.is_empty() => Some(channel.as_str()),
                _ => None,
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        let query = ids
            .into_iter()
            .map(|id| format!("id={}", encode(id)))
            .collect::<Vec<_>>()
            .join("&");
        let path = format!("users?{query}");
        let lookup = self.helix.get::<helix::Page<Profile>>(&path);
        let Ok(Ok(profiles)) =
            tokio::time::timeout(std::time::Duration::from_millis(350), lookup).await
        else {
            return;
        };
        let pictures: HashMap<_, _> = profiles
            .data
            .into_iter()
            .map(|p| (p.id, p.profile_image_url))
            .collect();
        for item in items {
            if let Card::Video {
                channel, avatar, ..
            } = item
                && let Some(url) = pictures.get(channel)
            {
                avatar.clone_from(url);
            }
        }
    }

    async fn following(&self) -> Result<String, Failure> {
        let user = self.auth.session().await?.user_id;
        Ok(format!(
            "streams/followed?user_id={}&first={PAGE}",
            encode(&user)
        ))
    }

    async fn streams(&self, url: &str, after: &str, empty: &str) -> Result<Page, Failure> {
        let results = self.helix.page::<Stream>(url, after).await?;
        Ok(page(
            results.data.iter().filter_map(live).collect(),
            results.pagination.cursor,
            empty,
        ))
    }

    async fn in_language(
        &self,
        mut url: String,
        language: &str,
        after: &str,
    ) -> Result<Page, Failure> {
        if language.is_empty() {
            return self.streams(&url, after, words::NO_STREAMS).await;
        }
        url.push_str("&language=");
        url.push_str(&encode(language));
        self.streams(&url, after, words::NO_LANGUAGE).await
    }

    async fn games(&self, url: &str, after: &str, empty: &str) -> Result<Page, Failure> {
        let results = self.helix.page::<Game>(url, after).await?;
        Ok(page(
            results.data.into_iter().map(Game::card).collect(),
            results.pagination.cursor,
            empty,
        ))
    }

    /// Get Games does not promise the order of the requested IDs.
    async fn categories(&self, ids: &[String], empty: &str) -> Result<Page, Failure> {
        let mut cards = Vec::new();
        if !ids.is_empty() {
            let query = ids
                .iter()
                .map(|id| format!("id={}", encode(id)))
                .collect::<Vec<_>>()
                .join("&");
            let games: helix::Page<Game> = self.helix.get(&format!("games?{query}")).await?;
            let mut by_id: HashMap<_, _> =
                games.data.into_iter().map(|g| (g.id.clone(), g)).collect();
            cards.extend(ids.iter().filter_map(|id| by_id.remove(id)).map(Game::card));
        }
        Ok(page(cards, None, empty))
    }

    async fn followed_categories(&self, mut cursor: Cursor) -> Result<Page, Failure> {
        let url = self.following().await?;
        let streams = self.helix.page::<Stream>(&url, &cursor.after).await?;
        let ids: Vec<_> = streams
            .data
            .into_iter()
            .map(|s| s.game_id)
            .filter(|id| !id.is_empty() && cursor.categories.insert(id.clone()))
            .collect();
        let mut result = self.categories(&ids, words::NO_LIVE).await?;
        if let Some(after) = streams.pagination.cursor {
            cursor.after = after;
            result.next = Some(Next::Twitch(cursor));
        }
        Ok(result)
    }

    async fn search(&self, request: &Request, after: &str) -> Result<Page, Failure> {
        let query = request.query.as_str();
        let legacy = request.scope.is_empty();
        if request.scope == "categories" || (legacy && request.section == "categories") {
            let url = format!("search/categories?query={}&first={PAGE}", encode(query));
            return self.games(&url, after, words::NO_MATCH).await;
        }
        let live_only = match request.scope.as_str() {
            "live" => true,
            "" | "channels" => false,
            _ => return Err(words::expired()),
        };
        // Older players get both a channel and a stream for each live match.
        let count = if legacy { PAGE - 11 } else { PAGE };
        let query = query.strip_prefix('@').unwrap_or(query);
        let url = format!(
            "search/channels?query={}&live_only={live_only}&first={count}",
            encode(query),
        );
        let mut found = self.helix.page::<Found>(&url, after).await?;
        let exact = if after.is_empty() && !live_only {
            self.exact(query, &mut found.data).await?
        } else {
            None
        };
        let logins: Vec<_> = found
            .data
            .iter()
            .filter(|c| live_only || (legacy && c.is_live))
            .chain(exact.iter())
            .map(|c| c.broadcaster_login.clone())
            .collect();
        let (streams, preview) = tokio::join!(
            async {
                if logins.is_empty() {
                    Ok(Vec::new())
                } else {
                    self.streams_of(&logins).await
                }
            },
            async {
                let channel = exact.as_ref()?;
                // Allow one extra for the recording of a stream still live.
                let count = if legacy { 10 } else { 5 };
                let lookup = broadcasts(&self.helix, &channel.id, "", count, "time");
                tokio::time::timeout(std::time::Duration::from_secs(2), lookup)
                    .await
                    .ok()?
                    .ok()
            }
        );
        let streams = streams?;
        let mut items = Vec::new();
        let current = |c: &Found| streams.iter().find(|s| s.user_id == c.id);
        if let Some(channel) = exact {
            let stream = current(&channel);
            items.push(channel.card(stream, !legacy));
            items.extend(channel.playing(stream));
            if let Some(archives) = preview {
                let group = if legacy {
                    words::PAST
                } else {
                    words::RECENT_BROADCASTS
                };
                let mut past = recordings(&archives.data, &channel.id, stream, Some(group));
                if !legacy {
                    past.truncate(4);
                }
                for card in &mut past {
                    if let Card::Video { avatar, .. } = card {
                        avatar.clone_from(&channel.thumbnail_url);
                    }
                }
                items.extend(past);
            }
        }
        let mut playing = Vec::new();
        for channel in found.data {
            let stream = current(&channel);
            if !live_only {
                items.push(channel.card(stream, false));
            }
            if live_only || legacy {
                playing.extend(channel.playing(stream));
            }
        }
        items.extend(playing);
        Ok(page(items, found.pagination.cursor, words::NO_MATCH))
    }

    async fn exact(&self, login: &str, matches: &mut Vec<Found>) -> Result<Option<Found>, Failure> {
        if let Some(i) = matches
            .iter()
            .position(|c| c.broadcaster_login.eq_ignore_ascii_case(login))
        {
            return Ok(Some(matches.remove(i)));
        }
        // Channel search may omit an account that has not streamed recently.
        if login.is_empty()
            || login.len() > 25
            || !login
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Ok(None);
        }
        let users: helix::Page<Profile> = self
            .helix
            .get(&format!("users?login={}", encode(login)))
            .await?;
        let Some(profile) = users.data.into_iter().next() else {
            return Ok(None);
        };
        Ok(Some(Found {
            id: profile.id,
            display_name: profile.display_name,
            thumbnail_url: profile.profile_image_url,
            broadcaster_login: login.into(),
            is_live: false,
        }))
    }

    async fn creator(&self, request: &Request, after: &str) -> Result<Page, Failure> {
        let id = &request.id;
        let (_, _, sort) = ORDERS
            .iter()
            .find(|(key, ..)| *key == request.order)
            .ok_or_else(words::expired)?;
        let url = format!("streams?user_id={}", encode(id));
        let (streams, archives) = tokio::try_join!(
            self.helix.get::<helix::Page<Stream>>(&url),
            broadcasts(&self.helix, id, after, PAGE, sort)
        )?;
        let current = streams.data.first();
        let mut items = recordings(&archives.data, id, current, Some(words::PAST));
        if request.scope != "archive"
            && after.is_empty()
            && let Some(mut card) = current.and_then(live)
        {
            if let Card::Video { group, .. } = &mut card {
                *group = words::LIVE.into();
            }
            items.insert(0, card);
        }
        Ok(page(items, archives.pagination.cursor, words::NO_ARCHIVES))
    }

    /// Helix has no combined archive. Read a small group of followed channels
    /// concurrently and drain their continuations before advancing to the next
    /// group. Do not claim a global time order across unrelated channels.
    async fn past(&self, mut cursor: Cursor) -> Result<Page, Failure> {
        const CHANNELS: usize = 5;
        if cursor.archives.is_empty() {
            let user = self.auth.session().await?.user_id;
            let path = format!(
                "channels/followed?user_id={}&first={CHANNELS}",
                encode(&user)
            );
            let follows = self.helix.page::<Followed>(&path, &cursor.after).await?;
            cursor.after = follows.pagination.cursor.unwrap_or_default();
            cursor.archives = follows
                .data
                .into_iter()
                .map(|f| (f.broadcaster_id, String::new()))
                .collect();
        }
        let mut tasks = JoinSet::new();
        let mut url = String::from("streams?first=100");
        let count = PAGE / cursor.archives.len().max(1);
        for (index, (id, after)) in cursor.archives.drain(..).enumerate() {
            url.push_str(&format!("&user_id={}", encode(&id)));
            let helix = self.helix.clone();
            tasks.spawn(async move {
                let result = broadcasts(&helix, &id, &after, count, "time").await;
                (index, id, result)
            });
        }
        let mut result = page(Vec::new(), None, words::NO_PAST);
        if !tasks.is_empty() {
            let streams: helix::Page<Stream> = self.helix.get(&url).await?;
            let mut archives = tasks.join_all().await;
            archives.sort_by_key(|(index, ..)| *index);
            for (_, id, answer) in archives {
                let videos = answer?;
                let current = streams.data.iter().find(|s| s.user_id == id);
                result
                    .items
                    .extend(recordings(&videos.data, &id, current, None));
                if let Some(after) = videos.pagination.cursor {
                    cursor.archives.push((id, after));
                }
            }
        }
        if !cursor.after.is_empty() || !cursor.archives.is_empty() {
            result.next = Some(Next::Twitch(cursor));
        }
        Ok(result)
    }
}

impl Found {
    fn card(&self, stream: Option<&Stream>, exact: bool) -> Card {
        let note = match stream {
            Some(s) if exact => s.game_name.clone(),
            Some(s) if !s.game_name.is_empty() => format!("{} · {}", words::LIVE, s.game_name),
            Some(_) => words::LIVE.into(),
            None if exact => String::new(),
            None if self.is_live => words::LIVE.into(),
            None => words::OFFLINE.into(),
        };
        Card::Channel {
            id: self.id.clone(),
            title: self.display_name.clone(),
            picture: Some(self.thumbnail_url.clone()),
            note,
            exact: exact.then(|| match stream {
                Some(s) => Exact::Live {
                    category: s.game_id.clone(),
                },
                None => Exact::Offline,
            }),
        }
    }

    fn playing(&self, stream: Option<&Stream>) -> Option<Card> {
        let mut card = live(stream?)?;
        if let Card::Video { avatar, .. } = &mut card {
            avatar.clone_from(&self.thumbnail_url);
        }
        Some(card)
    }
}

async fn broadcasts(
    helix: &Helix,
    id: &str,
    after: &str,
    count: usize,
    sort: &str,
) -> Result<helix::Page<Video>, Failure> {
    let path = format!(
        "videos?user_id={}&type=archive&sort={sort}&first={count}",
        encode(id)
    );
    helix.page(&path, after).await
}

fn recordings(
    videos: &[Video],
    id: &str,
    current: Option<&Stream>,
    heading: Option<&str>,
) -> Vec<Card> {
    videos
        .iter()
        .filter(|v| !current.is_some_and(|s| v.stream_id.as_ref() == Some(&s.id)))
        .filter_map(|v| {
            Some(Card::Video {
                entry: lists::past(v)?,
                channel: id.into(),
                category: String::new(),
                avatar: String::new(),
                group: heading.unwrap_or(&v.user_name).into(),
                format: "",
            })
        })
        .collect()
}
