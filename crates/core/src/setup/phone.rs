//! A single transfer, owned by the setup page. The listener ends at receipt;
//! the same deadline and network checks continue through confirmation.

mod http;

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::os::fd::OwnedFd;
use std::time::Duration;

use rustix::net::{self, AddressFamily, SocketFlags, SocketType, netlink::SocketAddrNetlink};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::{Instant, Interval};

use super::{Effect, Role, View};
use crate::source::youtube::import::Parsed;
use crate::{text::setup as words, time};

const LIFETIME: Duration = Duration::from_secs(300);

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Network {
    name: String,
    index: u32,
    address: Ipv4Addr,
    mask: u32,
}

impl Network {
    fn contains(&self, peer: Ipv4Addr) -> bool {
        peer.is_private() && (peer.to_bits() ^ self.address.to_bits()) & self.mask == 0
    }

    // Directly attached routes only. A UDP connect asks Linux which local
    // address it would use for this subnet. No datagram is sent.
    fn from_route(line: &str) -> Option<Self> {
        let mut fields = line.split_whitespace();
        let name = fields.next()?;
        let ip = |s: &str| u32::from_str_radix(s, 16).ok().map(u32::from_be);
        let prefix = ip(fields.next()?)?;
        if fields.next()? != "00000000" || fields.next()? != "0001" {
            return None;
        }
        let mask = ip(fields.nth(3)?)?;
        if !Ipv4Addr::from_bits(prefix).is_private() || mask.count_ones() > 30 {
            return None;
        }
        let read = |file| std::fs::read_to_string(format!("/sys/class/net/{name}/{file}")).ok();
        if read("carrier")?.trim() != "1" {
            return None;
        }
        let index = read("ifindex")?.trim().parse().ok()?;
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        socket.connect((Ipv4Addr::from_bits(prefix + 1), 1)).ok()?;
        let SocketAddr::V4(local) = socket.local_addr().ok()? else {
            return None;
        };
        let address = *local.ip();
        (address.is_private() && address.to_bits() & mask == prefix).then(|| Self {
            name: name.to_owned(),
            index,
            address,
            mask,
        })
    }

    fn available() -> Vec<Self> {
        std::fs::read_to_string("/proc/net/route")
            .unwrap_or_default()
            .lines()
            .filter_map(Self::from_route)
            .take(8)
            .collect()
    }
}

pub(super) enum Transfer {
    Off,
    Choose(Vec<Network>),
    Active(Session),
    Failed(String),
}

pub(super) struct Session {
    changes: OwnedFd,
    deadline: Instant,
    until: i64,
    check: Interval,
    state: State,
}

enum State {
    Waiting {
        address: String,
        code: String,
        receiver: JoinSet<Result<Parsed, String>>,
    },
    Preview(Parsed),
}

impl Session {
    fn invalid(&self) -> Option<&'static str> {
        if Instant::now() >= self.deadline || time::now() >= self.until {
            Some(words::EXPIRED)
        } else if !matches!(
            rustix::io::read(&self.changes, &mut [0u8; 1]),
            Err(rustix::io::Errno::AGAIN)
        ) {
            Some(words::LOST)
        } else {
            None
        }
    }

    fn listen(network: Network) -> Option<Self> {
        // Subscribe before checking the selection. Even a brief disconnect
        // followed by the same address must invalidate an outstanding code.
        const LINK_AND_IPV4_ADDRESS: u32 = 0x01 | 0x10; // RTMGRP_LINK | RTMGRP_IPV4_IFADDR
        let events = net::socket_with(
            AddressFamily::NETLINK,
            SocketType::DGRAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .ok()?;
        net::bind(&events, &SocketAddrNetlink::new(0, LINK_AND_IPV4_ADDRESS)).ok()?;
        if !Network::available().contains(&network) {
            return None;
        }
        let socket = std::net::TcpListener::bind((network.address, 0)).ok()?;
        socket.set_nonblocking(true).ok()?;
        let listener = TcpListener::from_std(socket).ok()?;
        let address = format!("http://{}", listener.local_addr().ok()?);
        let code = format!("{:08}", getrandom::u32().ok()? % 100_000_000);
        let mut receiver = JoinSet::new();
        receiver.spawn(http::receive(listener, network, code.clone()));
        Some(Self {
            changes: events,
            deadline: Instant::now() + LIFETIME,
            until: time::now() + LIFETIME.as_secs() as i64,
            check: tokio::time::interval(Duration::from_millis(250)),
            state: State::Waiting {
                address,
                code,
                receiver,
            },
        })
    }
}

impl Transfer {
    pub(super) fn choose() -> Self {
        let networks = Network::available();
        if networks.is_empty() {
            Self::Failed(words::UNAVAILABLE.into())
        } else {
            Self::Choose(networks)
        }
    }

    pub(super) fn start(network: Network) -> Self {
        Session::listen(network)
            .map_or_else(|| Self::Failed(words::UNAVAILABLE.into()), Self::Active)
    }

    pub(super) fn show(&self, view: &mut View) -> bool {
        view.instructions = match self {
            Self::Off => return false,
            Self::Choose(networks) => {
                for network in networks {
                    view.action(
                        format!("{} · {}", network.name, network.address),
                        Effect::Listen(network.clone()),
                        None,
                        None,
                        None,
                    );
                }
                words::CHOOSE_NETWORK.into()
            }
            Self::Active(session) => match &session.state {
                State::Waiting { address, code, .. } => {
                    view.prompt =
                        Some(json!({"address":address,"code":code,"until":session.until}));
                    words::SEND_FILE.into()
                }
                State::Preview(parsed) => {
                    view.action(words::CONFIRM, Effect::Confirm, None, None, None);
                    words::preview(parsed.channels.len(), parsed.duplicates, parsed.elsewhere)
                }
            },
            Self::Failed(message) => {
                view.button(words::RETRY, Role::Transfer, Effect::Phone);
                message.clone()
            }
        };
        view.title = words::PHONE;
        true
    }

    pub(super) async fn changed(&mut self) {
        let Self::Active(session) = self else {
            return std::future::pending().await;
        };
        let received = async {
            match &mut session.state {
                State::Waiting { receiver, .. } => receiver.join_next().await,
                State::Preview(_) => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = session.check.tick() => {},
            result = received => match result {
                Some(Ok(Ok(parsed))) => session.state = State::Preview(parsed),
                Some(Ok(Err(message))) => {
                    *self = Self::Failed(message);
                    return;
                }
                _ => {
                    *self = Self::Failed(words::UNAVAILABLE.into());
                    return;
                }
            }
        }
        if let Some(message) = session.invalid() {
            *self = Self::Failed(message.into());
        }
    }

    pub(super) fn confirm(&mut self) -> Option<Parsed> {
        let Self::Active(session) = std::mem::replace(self, Self::Off) else {
            return None;
        };
        if let Some(message) = session.invalid() {
            *self = Self::Failed(message.into());
            return None;
        }
        match session.state {
            State::Preview(parsed) => Some(parsed),
            State::Waiting { .. } => None,
        }
    }
}
