//! Desktop notifications, for what needs the user while the window is closed.

use std::time::{Duration, Instant};

use relay_core::{APP_ID, DISPLAY_NAME};
use rune::AppHandle;

use crate::state::State;

/// Names the program on its notifications (its desktop entry gives their icon) and starts
/// looking for the notification server, so the first notification needn't wait for it.
pub fn start() {
    let identity = rune_notify::Identity::new(APP_ID, DISPLAY_NAME).icon_name(APP_ID);
    if let Err(e) = rune_notify::register(&identity) {
        eprintln!("relay: notifications: {e}");
    }
    rune_notify::prepare();
}

/// Clicking any of the program's notifications opens the window.
pub fn on_click(app: AppHandle<State>) {
    rune_notify::on_click(move |click| match click.activation_token() {
        Some(token) => app.activate(token),
        None => app.open(),
    });
}

pub fn pairing(device: &str, name: &str) {
    post(
        rune_notify::Notification::new(format!("pair-{device}"), crate::text::pairing_title(name))
            .body(crate::text::pairing_body()),
    );
}

pub fn link_failed(sentence: &str) {
    post(rune_notify::Notification::new("link", crate::text::link_failed_title()).body(sentence));
}

pub fn link_sent(sentence: &str) {
    post(rune_notify::Notification::new("link", DISPLAY_NAME).body(sentence));
}

/// How long a notification waits for a notification server that hasn't answered yet.
const SERVER_WAIT: Duration = Duration::from_secs(3);

/// Waits off the UI thread for a server that is still starting (or still being found).
fn post(notification: rune_notify::Notification) {
    std::thread::spawn(move || {
        let start = Instant::now();
        while !rune_notify::available() && start.elapsed() < SERVER_WAIT {
            std::thread::sleep(Duration::from_millis(100));
        }
        if !rune_notify::post(&notification) {
            eprintln!("relay: no notification server took the notification");
        }
    });
}
