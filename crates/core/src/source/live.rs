//! A details request starts the same live feed the player will read.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{About, Entry};
use crate::lookup::Tools;
use crate::lookup::streamlink::{self, Channel, Feed, Site, Size};
use crate::model::{
    Codec, Decode, Failure, ItemId, Media, Playable, Quality, Reason, Served, Stream,
};
use crate::{log, text};

const PARK_FOR: Duration = Duration::from_secs(20);

pub(crate) struct Live {
    tools: Tools,
    site: Site,
    parked: Arc<Mutex<Vec<Parked>>>,
    parks: AtomicU64,
}

struct Parked {
    number: u64,
    id: ItemId,
    decode: Decode,
    feed: Feed,
}

impl Live {
    pub(crate) fn new(tools: Tools, site: Site) -> Self {
        Self {
            tools,
            site,
            parked: Arc::default(),
            parks: AtomicU64::new(0),
        }
    }

    pub(crate) async fn take(
        &self,
        id: ItemId,
        locator: String,
        name: &str,
    ) -> Result<Entry, Failure> {
        let Channel::Live(metadata) = streamlink::channel(&self.tools, self.site, &locator).await?
        else {
            return Err(self.offline(name));
        };
        let by = metadata
            .author
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| name.to_owned());
        Ok(Entry {
            id,
            title: metadata
                .title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| by.clone()),
            by,
            picture: None,
            length: None,
            live: true,
            about: About::LiveNow,
            locator,
        })
    }

    fn offline(&self, name: &str) -> Failure {
        match self.site {
            Site::Twitch => text::channel_offline(name),
            Site::Web => text::offline(),
        }
    }

    async fn start(&self, entry: &Entry, decode: &Decode) -> Result<Feed, Failure> {
        streamlink::start(&self.tools, self.site, &entry.locator, decode)
            .await
            .map_err(|failure| match failure.reason {
                Reason::Offline => self.offline(&entry.by),
                _ => failure,
            })
    }

    pub(crate) async fn playable(
        &self,
        entry: &Entry,
        decode: &Decode,
    ) -> Result<Playable, Failure> {
        let feed = self.start(entry, decode).await?;
        let qualities = qualities(feed.sizes(), decode, self.site);
        let mut decode = decode.clone();
        if let Some(limit) = decode.preferred_height.take() {
            if !feed.sizes().is_empty() && qualities[0].height.is_none() {
                return Err(text::nothing_plays());
            }
            // Each step down from Best puts the next height in the media URL.
            for pair in qualities.windows(2) {
                if pair[0].height <= Some(limit) {
                    break;
                }
                decode.max_height = pair[1].height;
            }
        }
        let number = self.parks.fetch_add(1, Ordering::Relaxed);
        lock(&self.parked).push(Parked {
            number,
            id: entry.id.clone(),
            decode,
            feed,
        });
        let parked = self.parked.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PARK_FOR).await;
            let unclaimed = {
                let mut parked = lock(&parked);
                let at = parked.iter().position(|p| p.number == number);
                at.map(|at| parked.remove(at))
            };
            if unclaimed.is_some() {
                log::info(format_args!("nobody opened a live feed: stopped it"));
            }
        });
        let mut playable = entry.playable(qualities, true, None);
        if playable.title.is_empty() {
            playable.title.clone_from(&entry.by);
        }
        Ok(playable)
    }

    pub(crate) async fn serve(&self, entry: &Entry, decode: &Decode) -> Result<Stream, Failure> {
        let parked = {
            let mut parked = lock(&self.parked);
            // The newest: an earlier one may be from a request the viewer cancelled,
            // and it plays from where it was started.
            let at = parked
                .iter()
                .rposition(|p| p.id == entry.id && p.decode == *decode);
            at.map(|at| parked.remove(at))
        };
        match parked {
            Some(parked) => Ok(Stream::Feed(parked.feed)),
            None => self.start(entry, decode).await.map(Stream::Feed),
        }
    }
}

/// Best uses the device limit. Each smaller size has its own limit.
fn qualities(sizes: &[Size], decode: &Decode, site: Site) -> Vec<Quality> {
    let fits = |size: &&Size| {
        decode.max_height.is_none_or(|limit| size.height <= limit)
            && decode
                .max_fps
                .is_none_or(|limit| size.fps.is_none_or(|fps| fps <= limit))
    };
    let mut qualities: Vec<Quality> = sizes
        .iter()
        .filter(fits)
        .enumerate()
        .map(|(place, size)| Quality {
            media: Media::Served(Served::Feed {
                within: (place > 0).then_some(size.height),
            }),
            height: Some(size.height),
            fps: size.fps,
            codec: (site == Site::Twitch).then_some(Codec::H264),
            shape: None,
        })
        .collect();
    qualities.dedup_by_key(|quality| quality.height);
    if qualities.is_empty() {
        Quality::only(Media::Served(Served::Feed { within: None }))
    } else {
        qualities
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}
