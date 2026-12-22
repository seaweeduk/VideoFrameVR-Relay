//! The desktop's login entry is the setting. Never recreate it on launch.

use std::time::Duration;

use relay_core::{APP_ID, DISPLAY_NAME};
use rune::login_item::{self, LoginItemOptions, LoginItemStatus};

use super::State;
use crate::launch::LOGIN;
use crate::settings::Living;

#[derive(Default)]
pub struct Login {
    pub status: Option<LoginItemStatus>,
    pub busy: bool,
    pub failed: bool,
}

impl Login {
    pub fn registered(&self) -> bool {
        matches!(
            self.status,
            Some(LoginItemStatus::Enabled | LoginItemStatus::RequiresApproval)
        )
    }
}

pub(super) enum Action {
    Read,
    Enable,
    Disable,
    DisableAndQuitOnClose,
}

impl State {
    /// The desktop's tray host can start after Relay. Never leave a hidden
    /// process behind if it doesn't appear.
    pub fn wait_for_tray(&self) {
        let Some(relay) = self.relay.upgrade() else {
            return;
        };
        let app = self.app.clone();
        relay.runtime_handle().spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            app.update(|s, tx| {
                if !s.app.is_visible() && !s.closing_keeps_running() {
                    tx.quit();
                }
            });
        });
    }

    pub fn toggle_login(&mut self) {
        if self.login.as_ref().is_some_and(Login::registered) {
            self.login_action(Action::Disable);
        } else if self.closing_keeps_running() {
            self.login_action(Action::Enable);
        }
    }

    pub(super) fn login_action(&mut self, action: Action) {
        let (Some(login), Some(relay)) = (&mut self.login, self.relay.upgrade()) else {
            return;
        };
        if login.busy {
            return;
        }
        login.busy = true;
        login.failed = false;
        let app = self.app.clone();
        relay.runtime_handle().spawn_blocking(move || {
            let options = LoginItemOptions::new()
                .app_id(APP_ID)
                .display_name(DISPLAY_NAME)
                .arg(LOGIN);
            let result = match action {
                Action::Read => Ok(login_item::status_with(&options)),
                Action::Enable => login_item::enable_with(&options),
                Action::Disable | Action::DisableAndQuitOnClose => {
                    login_item::disable_with(&options)
                }
            };
            if let Err(e) = &result {
                eprintln!("relay: can't change startup: {e}");
            }
            app.update(move |s, _| {
                let Some(login) = &mut s.login else { return };
                login.busy = false;
                login.failed = result.is_err();
                if let Ok(status) = result {
                    login.status = Some(status);
                    if matches!(action, Action::DisableAndQuitOnClose)
                        && status == LoginItemStatus::Disabled
                    {
                        s.set_living(Living::PlainWindow);
                    }
                }
            });
        });
    }
}
