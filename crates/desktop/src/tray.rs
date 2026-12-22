//! The tray icon and its menu, for people who keep the program in the tray.

use relay_core::{APP_ID, DISPLAY_NAME};
use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use crate::state::{State, TrayState};

/// Shows the icon. Keep the returned tray alive for as long as the icon should show.
pub fn start(app: &AppHandle<State>) -> Option<Tray> {
    let icon = match TrayIcon::from_png(include_bytes!("../assets/icon-32.png")) {
        Ok(icon) => icon,
        Err(e) => {
            eprintln!("relay: tray icon: {e}");
            app.update(|s, _| s.tray = TrayState::Failed);
            return None;
        }
    };
    let spec = TraySpec::new(APP_ID, DISPLAY_NAME, icon)
        .tooltip(DISPLAY_NAME)
        .menu(vec![
            TrayItem::action("open", "Open"),
            TrayItem::Separator,
            TrayItem::action("quit", "Quit"),
        ]);
    let events = app.clone();
    let tray = Tray::new(spec, move |event| match event {
        TrayEvent::Activate { token: Some(token) } => events.activate(token),
        TrayEvent::Activate { token: None } => events.open(),
        TrayEvent::Menu(id) if id == "open" => events.open(),
        TrayEvent::Menu(id) if id == "quit" => events.quit(),
        TrayEvent::HostChanged(shown) => {
            eprintln!("relay: tray host shows the icon: {shown}");
            events.update(move |s, _| {
                s.tray = if shown {
                    TrayState::Shown
                } else {
                    TrayState::NotShown
                }
            });
        }
        _ => {}
    });
    match tray {
        Ok(tray) => {
            if let Some(shown) = tray.host_shown() {
                app.update(move |s, _| {
                    s.tray = if shown {
                        TrayState::Shown
                    } else {
                        TrayState::NotShown
                    }
                });
            }
            Some(tray)
        }
        Err(e) => {
            eprintln!("relay: tray unavailable: {e}");
            app.update(|s, _| s.tray = TrayState::Failed);
            None
        }
    }
}
