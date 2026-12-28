//! A channel's public Atom feed (`/feeds/videos.xml?channel_id=…`): its latest uploads, with
//! no length and no live state.

use serde::{Deserialize, Serialize};

use crate::time::parse_rfc3339;
use crate::xml::{self, Node};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FeedVideo {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) author: String,
    /// Unix seconds.
    pub(crate) published: i64,
    /// Upcoming streams and premieres show 0.
    pub(crate) views: Option<u64>,
    #[serde(default)]
    pub(crate) short: bool,
}

pub(crate) struct Feed {
    pub(crate) title: Option<String>,
    pub(crate) videos: Vec<FeedVideo>,
}

pub(crate) fn parse(text: &str) -> Result<Feed, String> {
    let mut feed = Feed {
        title: None,
        videos: Vec::new(),
    };
    let mut entry: Option<Draft> = None;
    let mut path: Vec<String> = Vec::new();
    xml::walk(text, |node| match node {
        Node::Open { name, attrs } => {
            if name == "entry" {
                entry = Some(Draft::default());
            }
            if let (Some(entry), "statistics") = (entry.as_mut(), name) {
                entry.views = xml::attr(attrs, "views").and_then(|v| v.parse().ok());
            }
            if let (Some(entry), "link") = (entry.as_mut(), name) {
                entry.short |= xml::attr(attrs, "href").is_some_and(is_short);
            }
            path.push(name.to_owned());
        }
        Node::Close { name } => {
            path.pop();
            if name == "entry"
                && let Some(video) = entry.take().and_then(Draft::finish)
            {
                feed.videos.push(video);
            }
        }
        Node::Text(text) => {
            let leaf = path.last().map(String::as_str);
            let parent = path.len().checked_sub(2).map(|i| path[i].as_str());
            match (entry.as_mut(), parent, leaf) {
                (Some(entry), Some("entry"), Some("videoId")) => entry.id = text.to_owned(),
                (Some(entry), Some("entry"), Some("title")) => entry.title = text.to_owned(),
                (Some(entry), Some("entry"), Some("published")) => {
                    entry.published = parse_rfc3339(text)
                }
                (Some(entry), Some("author"), Some("name")) => entry.author = text.to_owned(),
                (None, Some("feed"), Some("title")) => feed.title = Some(text.to_owned()),
                _ => {}
            }
        }
    })?;
    Ok(feed)
}

pub(super) fn is_short(link: &str) -> bool {
    link.contains("youtube.com/shorts/")
}

#[derive(Default)]
struct Draft {
    id: String,
    title: String,
    author: String,
    published: Option<i64>,
    views: Option<u64>,
    short: bool,
}

impl Draft {
    fn finish(self) -> Option<FeedVideo> {
        let valid_id = self.id.len() == 11
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        valid_id.then_some(FeedVideo {
            id: self.id,
            title: self.title,
            author: self.author,
            published: self.published?,
            views: self.views,
            short: self.short,
        })
    }
}
