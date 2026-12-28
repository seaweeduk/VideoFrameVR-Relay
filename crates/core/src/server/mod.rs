//! What a headset talks to: HTTPS on one port (HTTP for a private child), with the lists and a video's
//! details in DeoVR's format, the media Relay serves itself, and the WebSocket each
//! headset keeps open. Connections from addresses outside the home network are closed
//! before anything is read from them.

mod browse;
mod chat;
mod deovr;
mod link;
mod media;
mod pairing;
mod subscriptions;
mod tls;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::{HeaderMap, header};
use axum::routing::{get, post};
use tokio::net::{TcpListener, TcpStream};

use crate::chat::Chats;
use crate::headset::{Device, Headsets};
use crate::log;
use crate::model::{Failure, ToolsState};
use crate::relay::{Asks, Serve};
use crate::text;
pub(crate) use tls::Identity;

const FIRST_PORT: u16 = 23555;
/// When the first port is taken, the next ones are tried.
const PORTS: u16 = 20;

struct Shared {
    lan: bool,
    asks: Asks,
    headsets: Headsets,
    chats: Chats,
    exchanges: tokio::sync::Semaphore,
    pages: tokio::sync::Semaphore,
}

pub(crate) fn start(
    asks: Asks,
    headsets: Headsets,
    mode: Serve,
    identity: Option<Identity>,
) -> Option<u16> {
    let listener = match mode {
        Serve::Off => return None,
        Serve::Child => std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?,
        Serve::Lan => (FIRST_PORT..FIRST_PORT + PORTS)
            .find_map(|port| std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).ok())?,
    };
    let port = listener.local_addr().ok()?.port();
    let listener = listener
        .set_nonblocking(true)
        .and_then(|()| TcpListener::from_std(listener))
        .map_err(|e| log::warn(format_args!("can't listen for headsets: {e}")))
        .ok()?;
    let router = Router::new()
        .route("/deovr", get(deovr::lists))
        .route("/deovr/video/{item}", get(deovr::details))
        .route("/media/{item}/{name}", get(media::serve))
        .route("/vfvr/v1/link", get(link::connect))
        .route("/vfvr/v1/browse", post(browse::page))
        .route("/vfvr/v1/chat/picture/{key}", get(chat::picture))
        .route("/vfvr/v1/subscriptions", post(subscriptions::exchange))
        .with_state(Arc::new(Shared {
            lan: mode == Serve::Lan,
            chats: Chats::new(asks.clone()),
            asks,
            headsets,
            exchanges: tokio::sync::Semaphore::new(4),
            pages: tokio::sync::Semaphore::new(6),
        }));
    let listener = HomeOnly(listener);
    if mode == Serve::Lan {
        let tls = tls::Secure::new(listener, identity?)
            .map_err(|_| log::warn(format_args!("can't load or create the PC identity")))
            .ok()?;
        tokio::spawn(async move {
            let service = router.into_make_service_with_connect_info::<tls::Binding>();
            let _ = axum::serve(tls, service).await;
        });
    } else {
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
    }
    Some(port)
}

/// Accepts connections from private addresses only (`PROTOCOL.md`'s list); others are
/// closed at once.
struct HomeOnly(TcpListener);

impl axum::serve::Listener for HomeOnly {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        loop {
            match self.0.accept().await {
                Ok((stream, peer)) if home(peer.ip()) => {
                    let _ = stream.set_nodelay(true);
                    return (stream, peer);
                }
                Ok((_, peer)) => log::info(format_args!(
                    "closed a connection from {peer}: not on the home network"
                )),
                Err(e) => {
                    log::warn(format_args!("accepting a headset's connection: {e}"));
                    // Out of file handles and the like: give it a moment.
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

/// Private (RFC 1918, unique local), link-local and loopback addresses.
fn home(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => home(v4.into()),
            None => v6.is_unique_local() || v6.is_unicast_link_local() || v6.is_loopback(),
        },
    }
}

impl Shared {
    /// `answer`, or why there is none yet when `limit` is up: soon after, the app gives up
    /// and says that it can't reach Relay.
    async fn in_time<T>(
        &self,
        limit: Duration,
        answer: impl Future<Output = Result<T, Failure>>,
    ) -> Result<T, Failure> {
        let answer = tokio::time::timeout(limit, answer).await;
        answer.unwrap_or_else(|_| {
            Err(match self.asks.snapshot().tools.state {
                ToolsState::Checking | ToolsState::Installing { .. } => {
                    text::tools_still_installing()
                }
                _ => text::lookup_timed_out(),
            })
        })
    }

    fn origin(&self, headers: &HeaderMap) -> Option<String> {
        let scheme = if self.lan { "https" } else { "http" };
        Some(format!("{scheme}://{}", host(headers)?))
    }

    /// The paired headset whose token the request carries in its `Authorization` header.
    fn device(&self, headers: &HeaderMap) -> Option<(Device, String)> {
        let token = bearer(headers)?;
        Some((self.headsets.device(token)?, token.to_owned()))
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// The host and port the headset reached Relay at, for the addresses handed back
/// to it.
fn host(headers: &HeaderMap) -> Option<&str> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let fits = !host.is_empty()
        && host.len() <= 255
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.:[]%".contains(&b));
    fits.then_some(host)
}
