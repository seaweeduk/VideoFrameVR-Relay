//! Card pictures: fetched for the rows on screen and a screen either side, a few at a time,
//! off the UI thread, decoded by Rune's image cache, and let go once far out of view so a long
//! list costs no more memory than a short one.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use rune::{AppHandle, Image, ImageCache, Waker};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

/// Downloads at once.
const IN_FLIGHT: usize = 4;
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Decoded at twice the card's width, sharp on a high-density screen.
const SCALE: f32 = 2.0;

enum Picture {
    Queued,
    Fetching(AbortHandle),
    Ready(Image),
    Failed,
}

/// What a fetch hands back to the window.
pub type Arrived = Box<dyn FnOnce(&mut Pictures) + Send>;

pub struct Pictures {
    cache: Option<ImageCache>,
    fetch: Option<Fetch>,
    pictures: HashMap<String, Picture>,
    queue: VecDeque<String>,
    fetching: usize,
    width: f32,
}

struct Fetch {
    runtime: Handle,
    http: reqwest::Client,
    deliver: Arc<dyn Fn(Arrived) + Send + Sync>,
}

impl Pictures {
    /// `width` is a card picture's width in points.
    pub fn new(width: f32) -> Pictures {
        Pictures {
            cache: None,
            fetch: None,
            pictures: HashMap::new(),
            queue: VecDeque::new(),
            fetching: 0,
            width,
        }
    }

    /// Starts fetching on `runtime`, handing each answer back through `deliver`, which runs it
    /// on the window's state.
    pub fn connect<S: 'static>(
        &mut self,
        runtime: Handle,
        app: AppHandle<S>,
        pictures: fn(&mut S) -> &mut Pictures,
    ) {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        self.fetch = Some(Fetch {
            runtime,
            http,
            deliver: Arc::new(move |arrived| app.update(move |s, _| arrived(pictures(s)))),
        });
    }

    /// Rune's waker, from `AppSpec::setup`: decoded pictures wake the window. Returns the
    /// cache that decodes them.
    pub fn set_waker(&mut self, waker: Waker) -> &ImageCache {
        self.cache.insert(ImageCache::new(waker))
    }

    /// The picture at `link`, once it has arrived and decoded.
    pub fn get(&self, link: &str) -> Option<&Image> {
        match self.pictures.get(link) {
            Some(Picture::Ready(image)) if image.is_ready() && image.error().is_none() => {
                Some(image)
            }
            _ => None,
        }
    }

    /// Shows these pictures next: `wanted` are fetched (in that order), `kept` are held if
    /// they are already here, and everything else is let go.
    pub fn show<'a>(
        &mut self,
        wanted: impl IntoIterator<Item = &'a str>,
        kept: impl IntoIterator<Item = &'a str>,
    ) {
        let wanted: Vec<&str> = wanted.into_iter().collect();
        let fetch: HashSet<&str> = wanted.iter().copied().collect();
        let mut keep: HashSet<&str> = kept.into_iter().collect();
        keep.extend(wanted.iter().copied());
        self.pictures.retain(|link, picture| match picture {
            Picture::Queued => fetch.contains(link.as_str()),
            Picture::Fetching(task) if !keep.contains(link.as_str()) => {
                task.abort();
                self.fetching -= 1;
                false
            }
            _ => keep.contains(link.as_str()),
        });
        self.queue.retain(|link| fetch.contains(link.as_str()));
        for link in wanted {
            if !self.pictures.contains_key(link) {
                self.pictures.insert(link.to_owned(), Picture::Queued);
                self.queue.push_back(link.to_owned());
            }
        }
        self.start_queued();
    }

    /// Lets every picture go, for a window that closed.
    pub fn clear(&mut self) {
        self.show([], []);
    }

    fn start_queued(&mut self) {
        let Some(fetch) = &self.fetch else { return };
        while self.fetching < IN_FLIGHT {
            let Some(link) = self.queue.pop_front() else {
                return;
            };
            let Some(picture) = self.pictures.get_mut(&link) else {
                continue;
            };
            let http = fetch.http.clone();
            let deliver = fetch.deliver.clone();
            let task = fetch.runtime.spawn({
                let link = link.clone();
                async move {
                    let bytes = download(&http, &link).await;
                    deliver(Box::new(move |pictures: &mut Pictures| {
                        pictures.arrived(&link, bytes)
                    }));
                }
            });
            *picture = Picture::Fetching(task.abort_handle());
            self.fetching += 1;
        }
    }

    fn arrived(&mut self, link: &str, bytes: Result<Vec<u8>, String>) {
        let Some(picture) = self.pictures.get_mut(link) else {
            return;
        };
        if !matches!(picture, Picture::Fetching(_)) {
            return;
        }
        self.fetching -= 1;
        *picture = match (bytes, &self.cache) {
            (Ok(bytes), Some(cache)) => Picture::Ready(cache.load_scaled(bytes, self.width, SCALE)),
            (Ok(_), None) => Picture::Failed,
            (Err(why), _) => {
                eprintln!("relay: picture failed: {why}");
                Picture::Failed
            }
        };
        self.start_queued();
    }
}

async fn download(http: &reqwest::Client, link: &str) -> Result<Vec<u8>, String> {
    let mut response = http
        .get(link)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err("picture too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
