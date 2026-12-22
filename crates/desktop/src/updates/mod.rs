//! Application updates belong to the desktop. Downloads never quit the app.

mod install;
mod release;

use std::path::PathBuf;

use relay_core::{HeadsetState, PlayerState, Relay};
use rune::{AppHandle, QuitReason};
use tokio::sync::oneshot;

use crate::state::State;
use install::Staged;
use release::Installer;

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Network,
    Invalid,
    Unsupported,
    Disk,
    Recovery,
}

pub enum Update {
    Manual,
    Checking,
    Current,
    Available(Installer),
    Downloading(oneshot::Sender<()>),
    Cancelling,
    Ready(Staged),
    Scheduled(Staged),
    Failed(Error),
}

#[derive(Clone, Copy)]
pub enum Action {
    Check,
    Download,
    Cancel,
    Schedule,
    Defer,
}

async fn check() -> Result<Update> {
    if !install::installed() {
        return Ok(Update::Manual);
    }
    Ok(match release::check(&release::client()?).await? {
        Some(next) => Update::Available(next),
        None => Update::Current,
    })
}

fn folder(relay: &Relay) -> PathBuf {
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local)
            .join(relay_core::APP_ID)
            .join("updates");
    }
    relay.folder().join("updates")
}

impl Update {
    pub fn start(&mut self, relay: &Relay, app: AppHandle<State>) {
        if release::key().is_some() {
            *self = Self::Checking;
            relay.runtime_handle().spawn(async move {
                let result = check().await.unwrap_or_else(Self::Failed);
                app.update(move |s, _| s.set_update(result));
            });
        }
    }

    pub fn act(&mut self, action: Action, relay: &Relay, app: AppHandle<State>) {
        let old = std::mem::replace(self, Self::Manual);
        *self = match (old, action) {
            (Self::Current | Self::Failed(_), Action::Check) => {
                self.start(relay, app);
                return;
            }
            (Self::Available(next), Action::Download) => {
                let folder = folder(relay);
                let (cancel, cancelled) = oneshot::channel();
                relay.runtime_handle().spawn(async move {
                    let download =
                        async { install::stage(&release::client()?, &folder, next.clone()).await };
                    let result = tokio::select! {
                        _ = cancelled => None,
                        result = download => Some(result),
                    };
                    app.update(move |s, _| {
                        let update = match result {
                            // One choice: a finished download installs when Relay quits.
                            Some(result) if !matches!(s.update, Self::Cancelling) => {
                                result.map(Self::Scheduled).unwrap_or_else(Self::Failed)
                            }
                            _ => Self::Available(next),
                        };
                        s.set_update(update);
                    });
                });
                Self::Downloading(cancel)
            }
            (Self::Downloading(cancel), Action::Cancel) => {
                let _ = cancel.send(());
                Self::Cancelling
            }
            (Self::Ready(staged), Action::Schedule) => Self::Scheduled(staged),
            (Self::Scheduled(staged), Action::Defer) => Self::Ready(staged),
            (state, _) => state,
        };
    }

    /// Whether there is an update the person hasn't installed or scheduled yet.
    pub fn waiting(&self) -> bool {
        matches!(self, Self::Available(_) | Self::Ready(_))
    }

    pub fn on_quit(&mut self, relay: Option<std::sync::Arc<Relay>>) {
        if !relay.as_deref().is_some_and(idle) {
            return;
        }
        // Only a quit the person asked for: an installer started while the system shuts down,
        // or while another installer closes Relay, could be cut off halfway.
        let reason = rune::quit_reason();
        if !matches!(reason, Some(QuitReason::User | QuitReason::Update)) {
            if matches!(self, Self::Scheduled(_)) {
                eprintln!("relay: left the update for later: quitting for {reason:?}");
            }
            return;
        }
        drop(relay);
        if let Self::Scheduled(staged) = std::mem::replace(self, Self::Manual)
            && let Err(error) = staged.launch()
        {
            eprintln!("relay: could not open the update installer: {error:?}");
        }
    }
}

/// Whether nothing is playing, so quitting may hand over to the installer.
pub fn idle(relay: &Relay) -> bool {
    !relay.has_live_feed()
        && !relay.snapshot().headsets.iter().any(|h| {
            matches!(&h.state, HeadsetState::Connected { status: Some(s) }
            if s.loading || s.buffering || s.player_state == PlayerState::Playing
            || (s.player_state == PlayerState::Paused && s.id.is_some()))
        })
}
