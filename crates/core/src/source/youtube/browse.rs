//! The YouTube directory and cards shared by browsing and channel setup.

use std::collections::HashSet;

use tokio::sync::oneshot;
use tokio::try_join;

use super::feed::is_short;
use super::import::is_channel_id;
use super::search::Search;
#[cfg(target_os = "linux")]
use super::search::{CHANNELS, ONLY_CHANNELS};
use super::{NAME, YouTube, found, subscriptions};
use crate::browse::{Card, Kind, MAX_CARDS, Next, PAGE, Page, Request, Status};
use crate::lookup::ytdlp::{LiveStatus, Video};
use crate::model::{Failure, ListId, ListStatus, Snapshot};
use crate::text::{self, browse as words};

impl YouTube {
    pub(crate) async fn browse(
        &self,
        request: &Request,
        resume: Option<Next>,
        snapshot: &Snapshot,
        partial: Option<&Page>,
    ) -> Result<Page, Failure> {
        let offset = match resume {
            None => 0,
            Some(Next::Offset(offset)) => offset,
            Some(Next::Search(search)) => return self.search(request, search, partial).await,
            Some(_) => return Err(text::item_gone()),
        };
        match request.kind {
            Kind::Root if request.section == "channels" => {
                let channels = &snapshot.youtube.channels;
                let mut page = Page::slice(channels, offset, |channel| {
                    Some(Card::Channel {
                        id: format!("{NAME}.{}", channel.id),
                        title: channel.title.clone(),
                        picture: None,
                        note: String::new(),
                        exact: None,
                    })
                });
                page.empty = text::youtube_needs_channels();
                if channels.is_empty() {
                    page.status = Status::List(status(snapshot, ListId::YouTubeSubscriptions));
                }
                Ok(page)
            }
            Kind::Root => {
                let list = match request.section.as_str() {
                    "subs" => ListId::YouTubeSubscriptions,
                    "live" => ListId::YouTubeLive,
                    _ => return Err(text::item_gone()),
                };
                let (reply, answer) = oneshot::channel();
                let _ = self.subscriptions.send(subscriptions::Message::Browse {
                    list,
                    offset,
                    hide_shorts: request.hides_shorts(),
                    reply,
                });
                let mut page = answer.await.map_err(|_| text::invalid_subscriptions())?;
                page.status = Status::List(status(snapshot, list));
                Ok(page)
            }
            Kind::Search => self.search(request, Search::new(request)?, partial).await,
            Kind::Channel => {
                let id = channel_key(&request.id).ok_or_else(text::not_a_channel)?;
                // The uploads playlist includes recordings and Shorts as well
                // as the videos on the channel's Videos tab.
                let address = format!("https://www.youtube.com/playlist?list=UU{}", &id[2..]);
                let hide = request.hides_shorts();
                let count = if hide { MAX_CARDS } else { PAGE };
                let end = offset + count;
                let ((videos, more), shorts) =
                    try_join!(self.ytdlp.page(&address, offset, count), async {
                        if hide {
                            self.shorts(id, end).await
                        } else {
                            Ok(HashSet::new())
                        }
                    })?;
                Ok(Page {
                    items: videos
                        .iter()
                        .filter(|video| !shorts.contains(&video.id))
                        .filter_map(|video| video_card(video, Some(id)))
                        .collect(),
                    next: more.then_some(Next::Offset(end)),
                    empty: if shorts.is_empty() {
                        words::NO_VIDEOS.into()
                    } else {
                        words::ONLY_SHORTS.into()
                    },
                    ..Page::default()
                })
            }
            Kind::Category | Kind::Collection => Err(text::item_gone()),
        }
    }

    /// The uploads playlist doesn't say which videos are Shorts. The channel's Shorts tab has
    /// them newest first too, so its first `count` cover that many uploads.
    async fn shorts(&self, channel: &str, count: usize) -> Result<HashSet<String>, Failure> {
        let tab = format!("https://www.youtube.com/channel/{channel}/shorts");
        let videos = self.ytdlp.tab(&tab, count).await?;
        Ok(videos
            .into_iter()
            .filter(|video| video.url.as_deref().is_some_and(is_short))
            .map(|video| video.id)
            .collect())
    }
}

fn status(snapshot: &Snapshot, list: ListId) -> ListStatus {
    snapshot
        .catalog
        .lists
        .iter()
        .find(|l| l.id == list)
        .map_or(ListStatus::Loading, |l| l.status.clone())
}

fn channel_key(id: &str) -> Option<&str> {
    id.strip_prefix("youtube.").filter(|id| is_channel_id(id))
}

fn candidate(video: &Video) -> Option<Candidate> {
    if !is_channel_id(&video.id) {
        return None;
    }
    Some(Candidate {
        channel: crate::Channel {
            id: video.id.clone(),
            title: video.title().or_else(|| video.by())?.into(),
        },
        handle: video.uploader_id.clone().unwrap_or_default(),
    })
}

pub(super) fn channel_card(video: &Video) -> Option<Card> {
    let Candidate { channel, handle } = candidate(video)?;
    let picture = video
        .thumbnail
        .clone()
        .or_else(|| video.thumbnails.iter().rev().find_map(|t| t.url.clone()))
        .map(|url| {
            if url.starts_with("//") {
                format!("https:{url}")
            } else {
                url
            }
        });
    Some(Card::Channel {
        id: format!("{NAME}.{}", channel.id),
        title: channel.title,
        picture,
        note: handle,
        exact: None,
    })
}

pub(super) fn video_card(video: &Video, creator: Option<&str>) -> Option<Card> {
    if video.live() == Some(LiveStatus::IsUpcoming) {
        return None;
    }
    let channel = creator
        .or(video.channel_id.as_deref())
        .filter(|c| is_channel_id(c))
        .map(|id| format!("{NAME}.{id}"))
        .unwrap_or_default();
    Some(Card::video(found(video)?, channel))
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub channel: crate::Channel,
    pub handle: String,
}

#[cfg(target_os = "linux")]
pub(crate) enum Creator {
    Known(Candidate),
    Lookup(String),
}

#[cfg(target_os = "linux")]
pub(crate) fn channel_from_result(card: &Card) -> Option<Creator> {
    let known = |id: &str, title: &str, handle: &str| {
        Creator::Known(Candidate {
            channel: crate::Channel {
                id: id.into(),
                title: title.into(),
            },
            handle: handle.into(),
        })
    };
    match card {
        Card::Channel {
            id, title, note, ..
        } => Some(known(channel_key(id)?, title, note)),
        Card::Video { entry, channel, .. } => Some(match channel_key(channel) {
            Some(id) if !entry.by.is_empty() => known(id, &entry.by, ""),
            _ => Creator::Lookup(entry.locator.clone()),
        }),
        Card::Category { .. } | Card::Collection { .. } => None,
    }
}

#[cfg(target_os = "linux")]
impl YouTube {
    pub(crate) async fn candidates(
        &self,
        query: &str,
        number: usize,
    ) -> Result<(Vec<Candidate>, bool), Failure> {
        use super::import::Named;

        if query.starts_with('@')
            || is_channel_id(query)
            || query.contains("://")
            || query
                .split_once('/')
                .is_some_and(|(host, _)| host.contains('.') && !host.contains(' '))
        {
            let url = match subscriptions::named(query)? {
                Named::Id(id) => format!("https://www.youtube.com/channel/{id}"),
                Named::User(name) => format!("https://www.youtube.com/user/{name}"),
                Named::Link(link) => link,
            };
            let (channel, handle) = self.ytdlp.channel(&url).await?;
            if !is_channel_id(&channel.id) {
                return Err(text::not_a_channel());
            }
            return Ok((
                vec![Candidate {
                    channel,
                    handle: handle.unwrap_or_default(),
                }],
                false,
            ));
        }
        let (videos, more) = self.results(query, ONLY_CHANNELS, number, CHANNELS).await?;
        Ok((videos.iter().filter_map(candidate).collect(), more))
    }
}
