//! What Relay does, without a window: everything here also runs headless.
//!
//! A front end holds one [`Relay`]: it reads [`Snapshot`]s, is told when they change, and
//! sends [`Command`]s. Both are plain data and serialise.

mod browse;
mod catalog;
mod chat;
mod discovery;
#[cfg(target_os = "linux")]
mod guard;
mod headset;
pub mod hls;
mod log;
mod lookup;
mod model;
mod protocol;
mod relay;
mod server;
#[cfg(target_os = "linux")]
pub mod setup;
mod source;
mod spherical;
mod store;
mod text;
mod time;
mod xml;

#[cfg(target_os = "linux")]
pub use guard::tool_guard;
pub use lookup::streamlink::Feed;
pub use model::*;
pub use protocol::{CHILD_PROTOCOL, PROTOCOL};
pub use relay::{Changes, ChildLink, Options, Relay, Serve, StartError};
pub use source::twitch::TwitchService;
pub use store::{Secrets, SecretsError};

/// The name people see in windows, menus and the desktop's lists.
pub const DISPLAY_NAME: &str = "VideoFrameVR Relay";

/// The reverse-DNS identifier the desktop keys the program by: its single-instance socket,
/// tray icon, saved secrets and the name of Relay's own
/// folders. Changing it orphans what earlier versions saved under the old one.
pub const APP_ID: &str = "io.github.seaweeduk.VideoFrameVRRelay";

async fn limited_body(response: &mut reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > limit {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}
