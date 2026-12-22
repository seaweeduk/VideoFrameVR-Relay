//! A single RFC 9807 login on the WebSocket that requested the code.
//! Registration is entirely local. No registration record survives the attempt.
use opaque_ke::{
    ClientRegistration, CredentialFinalization, CredentialRequest, ServerLogin,
    ServerLoginParameters, ServerRegistration, ServerSetup,
};
use rand::{Rng, rngs::OsRng};

pub(super) struct Suite;
impl opaque_ke::CipherSuite for Suite {
    type OprfCs = opaque_ke::Ristretto255;
    type KeyExchange = opaque_ke::TripleDh<opaque_ke::Ristretto255, sha2_opaque::Sha512>;
    type Ksf = opaque_ke::ksf::Identity;
}

const ACCOUNT: &[u8] = b"VideoFrameVR Relay";

pub(super) enum Login {
    Code(String),
    Proof(Box<ServerLogin<Suite>>),
}

impl Login {
    pub fn code() -> String {
        format!("{:06}", OsRng.gen_range(0..1_000_000))
    }

    pub fn answer(self, binding: &[u8; 32], request: &[u8]) -> Option<(Self, Vec<u8>)> {
        let Self::Code(code) = self else { return None };
        let request = CredentialRequest::deserialize(request).ok()?;
        let rng = &mut OsRng;
        let setup = ServerSetup::<Suite>::new(rng);
        let local = ClientRegistration::start(rng, code.as_bytes()).ok()?;
        let registration = ServerRegistration::start(&setup, local.message, ACCOUNT).ok()?;
        let upload = local
            .state
            .finish(
                rng,
                code.as_bytes(),
                registration.message,
                Default::default(),
            )
            .ok()?;
        let record = ServerRegistration::finish(upload.message);
        let result = ServerLogin::start(
            rng,
            &setup,
            Some(record),
            request,
            ACCOUNT,
            ServerLoginParameters {
                context: Some(binding),
                ..Default::default()
            },
        )
        .ok()?;
        Some((
            Self::Proof(Box::new(result.state)),
            result.message.serialize().to_vec(),
        ))
    }

    pub fn verify(self, binding: &[u8; 32], proof: &[u8]) -> Option<()> {
        let Self::Proof(login) = self else {
            return None;
        };
        login
            .finish(
                CredentialFinalization::deserialize(proof).ok()?,
                ServerLoginParameters {
                    context: Some(binding),
                    ..Default::default()
                },
            )
            .ok()?;
        Some(())
    }
}
