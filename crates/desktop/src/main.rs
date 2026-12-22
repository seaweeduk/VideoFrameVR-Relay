//! The desktop window and tray over Relay core. The core runs in this process and
//! answers headsets while the program runs; the window shows its snapshots and sends it
//! commands.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod launch;
mod notify;
mod pictures;
mod secrets;
mod settings;
mod state;
mod text;
mod tray;
mod updates;
mod upload;
mod view;

use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use relay_core::{APP_ID, DISPLAY_NAME, Options, Relay, Serve};
use rune::{App, AppSpec, KeyEvent, Tx, Waker};

use crate::launch::What;
use crate::settings::SettingsFile;
use crate::state::{Place, State};

fn main() -> ExitCode {
    // Preserve the packager's identity record in stripped GUI builds too.
    std::hint::black_box(env!("RELAY_IDENTITY"));
    let launch = match launch::parse(rune::extra_args()) {
        Ok(launch) => launch,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let scope = launch.root.as_deref().map(folder_scope);
    let instance = match &scope {
        Some(scope) => format!("{APP_ID}.{scope}"),
        None => APP_ID.to_owned(),
    };
    rune::set_app_id(APP_ID);
    // Arguments reach the running program through `on_open_args` only, never as opened links.
    rune::url_schemes(std::iter::empty::<&str>());
    if !rune::is_headless() && !rune::single_instance(&instance) {
        return ExitCode::SUCCESS;
    }
    if !rune::is_headless() {
        notify::start();
    }

    let relay = match Relay::start(Options {
        root: launch.root.clone(),
        secrets: Some(Arc::new(secrets::Keyring::new(scope.unwrap_or_default()))),
        twitch: launch.twitch(),
        // Rune's headless runs (pictures, scripts) answer no headsets.
        serve: if rune::is_headless() {
            Serve::Off
        } else {
            Serve::Lan
        },
    }) {
        Ok(relay) => Arc::new(relay),
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    if !rune::is_headless() {
        let icon = if cfg!(target_os = "macos") {
            &include_bytes!("../assets/icon-512.png")[..]
        } else {
            &include_bytes!("../assets/icon-256.png")[..]
        };
        if let Err(e) = rune::set_app_icon(icon) {
            eprintln!("relay: window icon: {e}");
        }
    }
    let spec = AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        min_size: Some((640.0, 480.0)),
        ..AppSpec::new(DISPLAY_NAME, (1000.0, 700.0), unreachable_init, view::view)
    };
    let mut app = App::new(spec)
        .keep_running()
        .release_gpu_when_closed()
        .on_close(on_close)
        .on_quit(on_quit)
        .on_key_capture(on_key);
    let login = launch.what == What::Login;
    if login {
        app = app.windowless();
    }
    let handle = app.handle();
    let init_handle = handle.clone();
    let settings_file = SettingsFile::new(relay.folder());
    // Weak: the core must go when `main` drops it, so headsets see it leave.
    let core = Arc::downgrade(&relay);
    app = app.init(move || match core.upgrade() {
        Some(core) => State::new(init_handle, &core, settings_file),
        None => unreachable!("the core outlives the app"),
    });
    let opener = handle.clone();
    app = app.on_open_args(
        move |s, args, _| match launch::parse(args.args()).map(|l| l.what) {
            Ok(What::Open) => opener.open(),
            Ok(What::Login) => {}
            Ok(What::Send(link)) => s.play_link(link),
            Err(message) => eprintln!("relay: ignored a launch: {message}"),
        },
    );
    let ready = handle.clone();
    app = app.on_ready(move |_| {
        // Runs each time the window is made again: its pictures come back with it.
        ready.update(|s, _| s.load_pictures());
    });

    let mut changes = relay.changes();
    let pushes = handle.clone();
    relay.runtime_handle().spawn(async move {
        while let Some(snapshot) = changes.next().await {
            pushes.update(move |s, tx| {
                let pairing = s.pairing();
                let connected = s.connected();
                s.changed(snapshot);
                // Reveal the link on Home, but never crossfade one pairing code into another.
                let animate = if s.pairing() {
                    !pairing
                } else {
                    s.place == Place::Home && !connected && s.connected()
                };
                if animate {
                    tx.animated();
                }
            });
        }
    });
    let normal_profile = launch.root.is_none() && launch.twitch_at.is_none();
    handle.update(move |s, _| {
        let snapshot = s.snapshot.clone();
        s.changed(snapshot);
        if !rune::is_headless() {
            s.apply_living();
            if login {
                s.wait_for_tray();
            }
            if normal_profile {
                if cfg!(any(windows, target_os = "linux")) {
                    s.login = Some(Default::default());
                }
                s.check_for_updates();
            }
        }
    });
    notify::on_click(handle.clone());
    if let What::Send(link) = launch.what {
        handle.update(move |s, _| s.play_link(link));
    }

    *CORE.lock().unwrap_or_else(|e| e.into_inner()) = Some(relay);
    app.run();
    drop(take_core());
    ExitCode::SUCCESS
}

/// `App::init` builds the state; this is never called.
fn unreachable_init() -> State {
    unreachable!("the state is built by App::init")
}

fn setup(s: &mut State, waker: Waker) {
    view::load_artwork(s.pictures.set_waker(waker));
}

/// Moves the countdowns on once a second while one shows.
fn poll(s: &mut State, _: f64, tx: &mut Tx) -> bool {
    if !s.counting_down() {
        return false;
    }
    tx.wake_after(std::time::Duration::from_millis(250));
    let now = state::unix_now();
    let changed = now != s.now;
    s.now = now;
    changed
}

/// The core, held here so that quitting can stop it: Rune ends the process when the app quits
/// rather than returning from `App::run`.
static CORE: Mutex<Option<Arc<Relay>>> = Mutex::new(None);

fn take_core() -> Option<Arc<Relay>> {
    CORE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn on_quit(s: &mut State, _: &mut Tx) {
    s.update.on_quit(take_core());
}

fn on_close(s: &mut State, tx: &mut Tx) {
    if s.closing_keeps_running() {
        s.pictures.clear();
    } else {
        tx.quit();
    }
}

/// Ctrl+1 to Ctrl+4 go to the four places, wherever the focus is.
fn on_key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.pairing() || s.update_prompt() {
        return false;
    }
    let place = ('1'..='4')
        .zip(Place::ALL)
        .find(|(digit, _)| event.is_command(*digit))
        .map(|(_, place)| place);
    match place {
        Some(place) => {
            s.go(place);
            // Focus would otherwise fall on whatever took the old place's spot.
            tx.focus(view::tab_key(place), true);
            true
        }
        None => false,
    }
}

/// A short name for a data folder, the same on every run.
fn folder_scope(root: &Path) -> String {
    // Not canonicalize: it would change once the folder exists.
    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let hash = root
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("f{:08x}", hash as u32)
}
