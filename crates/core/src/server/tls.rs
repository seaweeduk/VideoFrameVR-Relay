use std::net::{IpAddr, SocketAddr};
use std::{io, sync::Arc, time::Duration};

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio_rustls::rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer, version};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use super::HomeOnly;
use crate::store::{Place, Store};

#[derive(Serialize, Deserialize)]
pub(crate) struct Identity {
    id: String,
    certificate: Vec<u8>,
    key: Vec<u8>,
}

impl Identity {
    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        Sha256::digest(&self.certificate).into()
    }

    pub(crate) fn load(store: &Store, id: &str) -> io::Result<Self> {
        const FILE: &str = "identity.json";
        match std::fs::read(store.data_dir().join(FILE)) {
            Ok(bytes) => {
                let identity: Self = serde_json::from_slice(&bytes)?;
                if identity.id == id {
                    return Ok(identity);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let pair = rcgen::generate_simple_self_signed(vec![format!("{id}.relay.invalid")])
            .map_err(io::Error::other)?;
        let identity = Self {
            id: id.to_owned(),
            certificate: pair.cert.der().to_vec(),
            key: pair.signing_key.serialize_der(),
        };
        store.save(Place::Data, FILE, &identity)?;
        Ok(identity)
    }
}

/// Keep slow TLS handshakes off the accept path, with a bounded number in progress.
pub(super) struct Secure {
    listener: HomeOnly,
    acceptor: TlsAcceptor,
    pending: JoinSet<Option<(TlsStream<TcpStream>, SocketAddr)>>,
}

impl Secure {
    pub(super) fn new(listener: HomeOnly, identity: Identity) -> io::Result<Self> {
        let mut config = ServerConfig::builder_with_protocol_versions(&[&version::TLS13])
            .with_no_client_auth()
            .with_single_cert(
                vec![identity.certificate.into()],
                PrivatePkcs8KeyDer::from(identity.key).into(),
            )
            .map_err(io::Error::other)?;
        config.send_tls13_tickets = 0;
        Ok(Self {
            listener,
            acceptor: TlsAcceptor::from(Arc::new(config)),
            pending: JoinSet::new(),
        })
    }
}

impl Listener for Secure {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                Some(result) = self.pending.join_next(), if !self.pending.is_empty() => {
                    if let Ok(Some(connection)) = result {
                        return connection;
                    }
                }
                (tcp, addr) = self.listener.accept(), if self.pending.len() < 32 => {
                    let tls = self.acceptor.clone();
                    self.pending.spawn(async move {
                        let stream = tokio::time::timeout(Duration::from_secs(6), tls.accept(tcp))
                            .await.ok()?.ok()?;
                        Some((stream, addr))
                    });
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// RFC 9266 login context and the device's address. Never take these from a request.
#[derive(Clone)]
pub(super) struct Binding(pub Option<([u8; 32], IpAddr)>);

impl Connected<IncomingStream<'_, Secure>> for Binding {
    fn connect_info(stream: IncomingStream<'_, Secure>) -> Self {
        let binding = stream.io().get_ref().1.export_keying_material(
            [0; 32],
            b"EXPORTER-Channel-Binding",
            Some(&[]),
        );
        Self(
            binding
                .ok()
                .map(|binding| (binding, stream.remote_addr().ip())),
        )
    }
}
