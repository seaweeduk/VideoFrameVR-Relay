//! The DNS-SD advertisement (`_videoframevr._tcp` over mDNS), so headsets find the
//! relay by themselves (`PROTOCOL.md`, "Finding Relay").

use std::time::Duration;

use mdns_sd::{DaemonStatus, IfKind, ServiceDaemon, ServiceInfo};

use crate::headset::{Me, VERSION};
use crate::log;

const SERVICE: &str = "_videoframevr._tcp.local.";
/// How long the daemon gets to answer before Relay goes on without knowing.
const ANSWER: Duration = Duration::from_secs(1);

pub(crate) struct Advertisement {
    daemon: ServiceDaemon,
    name: String,
}

/// Advertises the server on `port`. Fails when this PC cannot send or receive multicast.
pub(crate) fn advertise(me: &Me, port: u16) -> Result<Advertisement, mdns_sd::Error> {
    let daemon = ServiceDaemon::new()?;
    // The server listens on IPv4 only.
    daemon.disable_interface(IfKind::IPv6)?;
    // A host name of its own, so the PC's own mDNS responder never sees its name answered
    // with other addresses.
    let host = format!("videoframevr-{}.local.", &me.id[..me.id.len().min(12)]);
    let version = VERSION.to_string();
    let properties = [("v", version.as_str()), ("id", me.id.as_str())];
    let info =
        ServiceInfo::new(SERVICE, &me.name, &host, "", port, &properties[..])?.enable_addr_auto();
    let name = info.get_fullname().to_owned();
    daemon.register(info)?;
    let bound = match daemon.status()?.recv_timeout(ANSWER) {
        Ok(DaemonStatus::Running(state)) => state.ipv4_socket().is_bound(),
        _ => false,
    };
    let advertisement = Advertisement { daemon, name };
    if !bound {
        advertisement.withdraw();
        return Err(mdns_sd::Error::Msg("no IPv4 multicast socket".into()));
    }
    Ok(advertisement)
}

impl Advertisement {
    /// Says goodbye on the network, so headsets stop trying this relay at once.
    pub(crate) fn withdraw(self) {
        match self.daemon.unregister(&self.name) {
            Ok(done) => {
                let _ = done.recv_timeout(ANSWER);
            }
            Err(e) => log::warn(format_args!("withdrawing the advertisement: {e}")),
        }
        if let Ok(done) = self.daemon.shutdown() {
            let _ = done.recv_timeout(ANSWER);
        }
    }
}
