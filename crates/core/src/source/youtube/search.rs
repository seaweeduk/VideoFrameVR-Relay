//! YouTube ranks each format separately. A continuation remembers which
//! rankings still have results, including the page size used for each one.

use reqwest::Url;

use super::YouTube;
use super::browse::{channel_card, video_card};
use crate::browse::{Card, Next, PAGE, Page, Request, Status};
use crate::lookup::ytdlp::Video;
use crate::model::Failure;
use crate::text::{self, browse as words};

pub(super) const CHANNELS: usize = 8;
pub(super) const ONLY_CHANNELS: &str = "EgIQAg==";
const HALF: usize = PAGE / 2;
const SPHERICAL: &[u8] = &[0x78, 1];
const VR180: &[u8] = &[0xd0, 1, 1];

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Mixed,
    Single(&'static [u8]),
}

pub(crate) const FORMATS: &[(&str, &str, Format)] = &[
    ("", words::ANY_FORMAT, Format::Single(&[])),
    ("vr", words::ALL_VR, Format::Mixed),
    ("360", words::VIDEO_360, Format::Single(SPHERICAL)),
    ("180", words::VR180, Format::Single(VR180)),
    ("3d", words::VIDEO_3D, Format::Single(&[0x38, 1])),
];
pub(crate) const SORTS: &[(&str, &str, bool)] = &[
    ("", words::RELEVANCE, false),
    ("popular", words::POPULARITY, true),
];
pub(crate) const PERIODS: &[(&str, &str, u8)] = &[
    ("", words::ANY_TIME, 0),
    ("today", words::TODAY, 2),
    ("week", words::THIS_WEEK, 3),
    ("month", words::THIS_MONTH, 4),
    ("year", words::THIS_YEAR, 5),
];

fn choice<T: Copy>(choices: &[(&str, &str, T)], id: &str) -> Result<T, Failure> {
    choices
        .iter()
        .find(|c| c.0 == id)
        .map(|c| c.2)
        .ok_or_else(words::expired)
}

#[derive(Clone)]
pub(crate) struct Search {
    number: usize,
    ranking: Ranking,
}

#[derive(Clone)]
enum Ranking {
    Legacy,
    Channels,
    Videos(String),
    Mixed {
        spherical: Option<String>,
        vr180: Option<String>,
    },
}

impl Search {
    pub(super) fn new(request: &Request) -> Result<Self, Failure> {
        let option = |key: &str| request.options.get(key).map_or("", String::as_str);
        let ranking = match request.scope.as_str() {
            "channels" => Ranking::Channels,
            "" if request.filter.is_empty() => Ranking::Legacy,
            "" | "videos" => {
                let (format, popular, period) = if request.scope.is_empty() {
                    (choice(FORMATS, &request.filter)?, false, 0)
                } else {
                    (
                        choice(FORMATS, option("format"))?,
                        choice(SORTS, option("sort"))?,
                        choice(PERIODS, option("period"))?,
                    )
                };
                match format {
                    Format::Single(feature) => Ranking::Videos(sp(popular, period, feature)),
                    Format::Mixed => Ranking::Mixed {
                        spherical: Some(sp(popular, period, SPHERICAL)),
                        vr180: Some(sp(popular, period, VR180)),
                    },
                }
            }
            _ => return Err(words::expired()),
        };
        Ok(Self { number: 0, ranking })
    }
}

/// The results URL takes a base64 protobuf: optional sort, then a length-
/// delimited filter containing upload period, type (video) and one feature.
fn sp(popular: bool, period: u8, feature: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(11);
    if popular {
        bytes.extend([0x08, 3]);
    }
    let len = 2 + 2 * u8::from(period != 0) + feature.len() as u8;
    bytes.extend([0x12, len]);
    if period != 0 {
        bytes.extend([0x08, period]);
    }
    bytes.extend([0x10, 1]);
    bytes.extend(feature);

    crate::source::base64(&bytes)
}

impl YouTube {
    pub(super) async fn results(
        &self,
        query: &str,
        filter: &str,
        number: usize,
        count: usize,
    ) -> Result<(Vec<Video>, bool), Failure> {
        let mut url =
            Url::parse("https://www.youtube.com/results").map_err(|_| text::unsupported_link())?;
        url.query_pairs_mut()
            .append_pair("search_query", query)
            .append_pair("sp", filter);
        self.ytdlp.page(url.as_str(), number * count, count).await
    }

    pub(super) async fn search(
        &self,
        request: &Request,
        mut search: Search,
        partial: Option<&Page>,
    ) -> Result<Page, Failure> {
        let query = &request.query;
        let number = search.number;
        let mut page = Page {
            empty: words::NO_MATCH.into(),
            ..Page::default()
        };
        let more = match &mut search.ranking {
            Ranking::Legacy => {
                const VIDEOS: usize = PAGE - CHANNELS;
                let videos = format!("ytsearchall:{query}");
                let (channels, uploads) = tokio::join!(
                    self.results(query, ONLY_CHANNELS, number, CHANNELS),
                    self.ytdlp.page(&videos, number * VIDEOS, VIDEOS)
                );
                let mut more = false;
                if let Ok((results, continues)) = &channels {
                    page.items.extend(results.iter().filter_map(channel_card));
                    more |= *continues;
                }
                if let Ok((results, continues)) = &uploads {
                    page.items
                        .extend(results.iter().filter_map(|v| video_card(v, None)));
                    more |= *continues;
                }
                if page.items.is_empty() {
                    channels?;
                    uploads?;
                }
                more
            }
            Ranking::Channels => {
                let (channels, more) = self.results(query, ONLY_CHANNELS, number, PAGE).await?;
                page.items.extend(channels.iter().filter_map(channel_card));
                more
            }
            Ranking::Videos(filter) => {
                let (videos, more) = self.results(query, filter, number, PAGE).await?;
                page.items
                    .extend(videos.iter().filter_map(|v| video_card(v, None)));
                more
            }
            Ranking::Mixed { spherical, vr180 } => {
                let (first, second) = tokio::join!(
                    self.half(query, spherical, number, "360", partial),
                    self.half(query, vr180, number, "180", partial)
                );
                let missing_360 = first.is_err();
                match (first, second) {
                    (Ok(a), Ok(b)) => {
                        let mut a = a.into_iter();
                        let mut b = b.into_iter();
                        for _ in 0..HALF {
                            page.items.extend(a.next());
                            page.items.extend(b.next());
                        }
                    }
                    (Err(failure), Err(_)) => return Err(failure),
                    (Err(failure), Ok(items)) | (Ok(items), Err(failure)) => {
                        if items.is_empty() {
                            return Err(failure);
                        }
                        page.items = items;
                        let (message, more) = if missing_360 {
                            (words::MISSING_360, vr180.is_some())
                        } else {
                            (words::MISSING_180, spherical.is_some())
                        };
                        if !request.scope.is_empty() {
                            page.status = Status::Partial { message, more };
                            return Ok(page);
                        }
                        if !more {
                            return Ok(page);
                        }
                    }
                }
                spherical.is_some() || vr180.is_some()
            }
        };
        if more {
            search.number += 1;
            page.next = Some(Next::Search(search));
        }
        Ok(page)
    }

    async fn half(
        &self,
        query: &str,
        filter: &mut Option<String>,
        number: usize,
        badge: &'static str,
        partial: Option<&Page>,
    ) -> Result<Vec<Card>, Failure> {
        if let Some(Page {
            items,
            status: Status::Partial { more, .. },
            ..
        }) = partial
            && matches!(items.first(), Some(Card::Video { format, .. }) if *format == badge)
        {
            if !more {
                *filter = None;
            }
            return Ok(items.clone());
        }
        let Some(sp) = filter else {
            return Ok(Vec::new());
        };
        let (videos, more) = self.results(query, sp, number, HALF).await?;
        if !more {
            *filter = None;
        }
        Ok(videos
            .iter()
            .filter_map(|v| {
                let mut card = video_card(v, None)?;
                if let Card::Video { format, .. } = &mut card {
                    *format = badge;
                }
                Some(card)
            })
            .collect())
    }
}
