//! The source directory and one authenticated, request-scoped page.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::time::timeout;

use super::Shared;
use crate::browse::{Card, Exact, Kind, Request, Status};
use crate::model::{ListStatus, TwitchAccount};
use crate::source::{About, sites, twitch, youtube};
use crate::{text, text::browse as words, time};

fn named(id: &str, name: &str) -> Value {
    json!({"id":id,"name":name})
}

fn choices<T>(entries: &[(&str, &str, T)]) -> Vec<Value> {
    entries
        .iter()
        .map(|(id, name, _)| named(id, name))
        .collect()
}

fn section(id: &str, name: &str, scope: &str) -> Value {
    json!({"id":id,"name":name,"scope":scope})
}

pub(super) fn sources(account: &TwitchAccount, collections: bool) -> Vec<Value> {
    let filters = choices(youtube::FORMATS);
    let mut sources = vec![json!({
        "id":youtube::NAME,"name":words::YOUTUBE,"filters":filters,
        "search":[
            {"id":"videos","name":words::VIDEOS,"options":[
                {"id":"format","name":words::FORMAT,"choices":filters,"remembered":true},
                {"id":"sort","name":words::SORT,"choices":choices(youtube::SORTS)},
                {"id":"period","name":words::PERIOD,"choices":choices(youtube::PERIODS)},
                {"id":"length","name":words::LENGTH,"choices":choices(youtube::LENGTHS)}
            ]},
            {"id":"channels","name":words::CHANNELS,"options":[]}
        ],
        "sections":[
            section("subs",words::SUBS,"videos"),
            section("live",words::LIVE,"videos"),
            section("channels",words::CHANNELS,"channels")
        ]
    })];
    if matches!(account, TwitchAccount::SignedIn { .. }) {
        sources.push(json!({"id":twitch::NAME,"name":words::TWITCH,"search":[
            {"id":"channels","name":words::CHANNELS,"options":[]},
            {"id":"live","name":words::LIVE,"options":[]},
            {"id":"categories","name":words::CATEGORIES,"options":[]}
        ],"sections":[
            section("following",words::FOLLOWING,"channels"),
            {"id":"categories","kind":"categories","scope":"categories","name":words::CATEGORIES,"orders":[
                named("popular",words::POPULAR),named("recent",words::RECENT),named("following",words::FOLLOWING)
            ]},
            section("top",words::TOP,"live"),section("past",words::PAST,"channels")
        ]}));
    }
    if collections {
        sources.extend(sites::registered().map(|site| {
            let sections: Vec<_> = site
                .sections
                .iter()
                .map(|(id, name, scope)| section(id, name, scope))
                .collect();
            let search: Vec<_> = site
                .scopes
                .iter()
                .map(|(id, name)| json!({"id":id,"name":name,"options":[]}))
                .collect();
            let mut source =
                json!({"id":site.id,"name":site.name,"sections":sections,"search":search});
            if search.is_empty() {
                source["searchable"] = false.into();
            }
            if let Some(icon) = site.icon() {
                source["icon"] = icon.into();
            }
            source
        }));
    }
    sources
}

fn prepare(q: &mut Request) -> bool {
    let id = |s: &str| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control);
    let section = match (q.source.as_str(), q.kind) {
        (youtube::NAME | twitch::NAME, Kind::Collection) => false,
        (youtube::NAME, _) => matches!(q.section.as_str(), "subs" | "live" | "channels"),
        (twitch::NAME, _) => matches!(
            q.section.as_str(),
            "following" | "categories" | "past" | "top"
        ),
        _ => sites::prepare(q),
    };
    // Players that know `options` choose a language there.
    if q.takes_language()
        && let Some(chosen) = q.options.remove("language")
    {
        let known = words::LANGUAGES.iter().any(|(code, _)| *code == chosen);
        q.language = if known { chosen } else { String::new() };
    }
    section
        && q.cursor.len() <= 128
        && q.recent.len() <= 28
        && q.recent.iter().all(|i| id(i))
        && q.query.len() <= 2048
        && !q.query.chars().any(char::is_control)
        && q.id.len() <= 200
        && q.order.len() <= 64
        && q.language.len() <= 16
        && (!q.takes_language() || words::LANGUAGES.iter().any(|(code, _)| *code == q.language))
        && q.filter.len() <= 64
        && q.scope.len() <= 64
        && q.options
            .iter()
            .all(|(key, value)| key.len() <= 64 && value.len() <= 64)
        && match q.kind {
            Kind::Root => true,
            Kind::Search => !q.query.trim().is_empty(),
            Kind::Channel | Kind::Collection => id(&q.id),
            Kind::Category => q.source == twitch::NAME && id(&q.id),
        }
}

pub(super) async fn page(
    State(shared): State<Arc<Shared>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, StatusCode> {
    let (_, token) = shared.device(&headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let origin = shared.origin(&headers).ok_or(StatusCode::BAD_REQUEST)?;
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next())
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"));
    if !json || headers.contains_key(header::CONTENT_ENCODING) {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    let _slot = shared
        .pages
        .try_acquire()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let bytes = timeout(Duration::from_secs(10), to_bytes(body, 16 * 1024))
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let mut query: Request = serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !prepare(&mut query) {
        return Err(StatusCode::BAD_REQUEST);
    }
    query.query = query.query.trim().into();
    query.options.retain(|_, value| !value.is_empty());
    if !query.scope.is_empty() {
        query.filter.clear();
    }
    let kind = query.kind;
    let legacy_search = kind == Kind::Search && query.scope.is_empty();
    let languages = query.takes_language();
    let shorts = query.takes_shorts();
    let archive = kind == Kind::Channel && query.source == twitch::NAME;
    let browser = shared
        .asks
        .browser
        .get()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let setup = browser.offers_setup(&query);
    let snapshot = shared.asks.snapshot();
    let answer = shared
        .in_time(
            Duration::from_secs(45),
            browser.page(query, &token, &snapshot),
        )
        .await;
    if shared.device(&headers).is_none() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let mut value = match answer {
        Err(failure) => json!({"state":"failed","message":failure.message,"items":[]}),
        Ok((page, next)) => {
            let (state, message) = match &page.status {
                Status::List(ListStatus::Ready) => ("ready", ""),
                Status::List(ListStatus::Loading) => ("loading", ""),
                Status::List(ListStatus::Needs { message }) => ("needs", message.as_str()),
                Status::List(ListStatus::Failed { failure }) => {
                    ("failed", failure.message.as_str())
                }
                Status::Partial { message, .. } => ("partial", *message),
                Status::Expired => ("expired", words::EXPIRED),
            };
            let now = time::now();
            let items: Vec<_> = page
                .items
                .iter()
                .map(|card| row(card, legacy_search, &origin, now, setup))
                .collect();
            let mut value = json!({"state":state,"message":message,"empty":page.empty,"items":items,"next":next});
            for (key, entries) in [("orders", &page.orders), ("languages", &page.languages)] {
                if !entries.is_empty() {
                    value[key] =
                        Value::Array(entries.iter().map(|(id, name)| named(id, name)).collect());
                }
            }
            value
        }
    };
    if languages {
        let list: Vec<_> = words::LANGUAGES
            .iter()
            .map(|(id, name)| named(id, name))
            .collect();
        value["options"] = json!([{"id":"language","name":words::LANGUAGE,"choices":list}]);
        value["languages"] = list.into();
    } else if shorts {
        value["options"] = json!([{"id":"shorts","name":words::SHORTS,"choices":[
            named("all",words::ALL_VIDEOS),named("hide",words::NO_SHORTS)
        ]}]);
    } else if archive {
        value["orders"] = Value::Array(choices(twitch::ORDERS));
    }
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        value.to_string(),
    )
        .into_response())
}

fn row(card: &Card, legacy_search: bool, origin: &str, now: i64, setup: bool) -> Value {
    let mut result = json!({"id":card.id()});
    if setup {
        result["setup"] = true.into();
    }
    let (ty, title, picture) = match card {
        Card::Video {
            entry,
            channel,
            category,
            avatar,
            group,
            format,
        } => {
            result["details"] = format!("{origin}/deovr/video/{}", entry.id).into();
            result["live"] = entry.live.into();
            if let Some(length) = entry.length {
                result["length"] = length.into();
            }
            optional(&mut result, "by", &entry.by);
            optional(&mut result, "channel", channel);
            optional(&mut result, "category", category);
            optional(&mut result, "avatar", avatar);
            optional(&mut result, "format", format);
            if let About::Watching { viewers, category } = &entry.about {
                optional(&mut result, "note", category);
                result["viewers"] = text::short_number(*viewers).into();
            } else if let About::PastBroadcast { at, views, .. } = entry.about {
                optional(&mut result, "note", &text::note(&About::Uploaded(at), now));
                if let Some(views) = views {
                    result["views"] = text::note(&About::Views(views), now).into();
                }
            } else {
                optional(&mut result, "note", &text::note(&entry.about, now));
            }
            if !group.is_empty() {
                optional(&mut result, "group", group);
            } else if legacy_search {
                result["group"] = if matches!(entry.about, About::Watching { .. }) {
                    words::LIVE
                } else {
                    words::VIDEOS
                }
                .into();
            }
            ("video", &entry.title, &entry.picture)
        }
        Card::Channel {
            title,
            picture,
            note,
            exact,
            ..
        } => {
            optional(&mut result, "note", note);
            if let Some(exact) = exact {
                result["exact"] = true.into();
                result["live"] = matches!(exact, Exact::Live { .. }).into();
                if let Exact::Live { category } = exact {
                    optional(&mut result, "category", category);
                }
            }
            if legacy_search {
                result["group"] = words::CHANNELS.into();
            }
            ("channel", title, picture)
        }
        Card::Category { title, picture, .. } => ("category", title, picture),
        Card::Collection {
            title,
            picture,
            note,
            group,
            ..
        } => {
            optional(&mut result, "note", note);
            optional(&mut result, "group", group);
            ("collection", title, picture)
        }
    };
    result["kind"] = ty.into();
    result["title"] = clean(if title.trim().is_empty() {
        card.id()
    } else {
        title
    })
    .into();
    if let Some(url) = picture {
        optional(&mut result, "picture", url);
    }
    result
}

fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect()
}

fn optional(row: &mut Value, key: &str, value: &str) {
    if !value.is_empty() {
        if matches!(key, "picture" | "avatar") {
            if value.len() <= 2048 {
                row[key] = value.into();
            }
        } else {
            row[key] = clean(value).into();
        }
    }
}
