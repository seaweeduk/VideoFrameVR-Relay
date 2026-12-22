//! The window's state: the core's latest snapshot, and what only the window knows (the text
//! being edited, which place shows, where each command was asked for). Views read it;
//! handlers and the core's pushes change it.

mod login;
mod logs;

pub use login::Login;
pub use logs::LogStatus;

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use relay_core::{
    Command, Control, HeadsetCommand, HeadsetState, Item, ItemId, Job, JobState, ListId, Relay,
    Snapshot, Target, YouTubeCommand,
};
use rune::{AppHandle, ColorScheme, TextEdit, Tray, Tx};

use crate::launch::is_web_link;
use crate::notify;
use crate::pictures::Pictures;
use crate::settings::{Living, Settings, SettingsFile};
use crate::tray;
use crate::updates::{Action, Update};

/// The four places of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Home,
    Playing,
    Sources,
    Settings,
}

impl Place {
    pub const ALL: [Place; 4] = [Place::Home, Place::Playing, Place::Sources, Place::Settings];

    pub fn name(self) -> &'static str {
        match self {
            Place::Home => "Home",
            Place::Playing => "Now playing",
            Place::Sources => "Sources",
            Place::Settings => "Settings",
        }
    }
}

/// Where the user asked for a command, so its outcome shows there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A link or a file to play.
    Play,
    /// A card in a grid.
    Card(ItemId),
    /// Now playing's controls for a headset.
    Control,
    Twitch,
    YouTube,
    Tools,
    Headsets,
}

impl Origin {
    pub fn place(&self) -> Place {
        match self {
            Origin::Play | Origin::Card(_) => Place::Home,
            Origin::Control => Place::Playing,
            Origin::Twitch | Origin::YouTube | Origin::Tools => Place::Sources,
            Origin::Headsets => Place::Settings,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayState {
    /// The person chose a plain window.
    Off,
    /// Made, and no tray host has said yet whether it shows the icon.
    Waiting,
    Shown,
    /// No tray host shows the icon, so closing the window quits rather than hiding the program.
    NotShown,
    Failed,
}

/// Something the window says about the user's own action, with no job in the core behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub place: Place,
    pub text: String,
}

/// A card picture's width in points.
pub const PICTURE_WIDTH: f32 = 224.0;
pub const PICTURE_HEIGHT: f32 = 126.0;
/// How many commands' origins are remembered; the core keeps fewer jobs than this.
const ORIGINS_KEPT: usize = 64;

pub struct State {
    pub app: AppHandle<State>,
    relay: Weak<Relay>,
    pub snapshot: Arc<Snapshot>,
    pub place: Place,
    /// The link field.
    pub link: TextEdit,
    pub channel: TextEdit,
    /// The channel being added from `channel`: the field clears once it is added, and keeps
    /// the words to fix if it can't be.
    adding_channel: Option<u64>,
    pub pictures: Pictures,
    /// Each command this window sent, newest last, and where it was asked for.
    origins: Vec<(u64, Origin)>,
    pub notice: Option<Notice>,
    /// The position being dragged on Now playing's slider, before it is sent.
    pub seeking: Option<f64>,
    pub settings: Settings,
    pub update: Update,
    /// A newer Relay was found during this run, so Settings leads with updates.
    pub update_offered: bool,
    /// The person answered the update dialog during this run, so it stays closed.
    update_answered: bool,
    pub logs: LogStatus,
    pub report_code: Option<String>,
    settings_file: SettingsFile,
    pub tray: TrayState,
    pub login: Option<Login>,
    tray_icon: Option<Tray>,
    /// Unix seconds, for the countdowns; moves only while one shows.
    pub now: i64,
    /// Headsets asking to pair that a notification was posted for.
    notified: HashSet<String>,
    /// The links sent while the window was closed, whose outcome gets a notification.
    unseen_links: Vec<u64>,
    /// The grid's rows on screen, by item.
    shown: Range<usize>,
}

impl State {
    pub fn new(app: AppHandle<State>, relay: &Arc<Relay>, settings_file: SettingsFile) -> State {
        let settings = settings_file.load();
        app.set_color_scheme(settings.appearance);
        let mut pictures = Pictures::new(PICTURE_WIDTH);
        pictures.connect(relay.runtime_handle(), app.clone(), |s: &mut State| {
            &mut s.pictures
        });
        State {
            app,
            relay: Arc::downgrade(relay),
            snapshot: relay.snapshot(),
            place: Place::Home,
            link: TextEdit::new(""),
            channel: TextEdit::new(""),
            adding_channel: None,
            pictures,
            origins: Vec::new(),
            notice: None,
            seeking: None,
            tray: match settings.living {
                Living::InTray => TrayState::Waiting,
                Living::PlainWindow => TrayState::Off,
            },
            settings,
            update: Update::Manual,
            update_offered: false,
            update_answered: false,
            logs: LogStatus::Idle,
            report_code: None,
            settings_file,
            tray_icon: None,
            login: None,
            now: unix_now(),
            notified: HashSet::new(),
            unseen_links: Vec::new(),
            shown: 0..0,
        }
    }

    pub fn check_for_updates(&mut self) {
        if let Some(relay) = self.relay.upgrade() {
            self.update.start(&relay, self.app.clone());
        }
    }

    pub fn update_action(&mut self, action: Action) {
        if let Some(relay) = self.relay.upgrade() {
            self.update.act(action, &relay, self.app.clone());
        }
    }

    pub fn set_update(&mut self, update: Update) {
        self.update_offered |= matches!(update, Update::Available(_));
        self.update = update;
    }

    /// Whether the update dialog shows: once a run, when an update is found, never over pairing.
    pub fn update_prompt(&self) -> bool {
        !self.update_answered && matches!(self.update, Update::Available(_)) && !self.pairing()
    }

    /// The update dialog's answer: download now, or leave it to Settings.
    pub fn answer_update(&mut self, download: bool) {
        self.update_answered = true;
        if download {
            self.update_action(Action::Download);
        }
    }

    /// Quits so the downloaded installer opens, unless a headset is playing.
    pub fn install_update_now(&mut self, tx: &mut Tx) {
        let Some(relay) = self.relay.upgrade() else {
            return;
        };
        if !crate::updates::idle(&relay) {
            self.say(Place::Settings, crate::text::UPDATE_WAITS_FOR_PLAYBACK);
            return;
        }
        self.update.act(Action::Schedule, &relay, self.app.clone());
        if matches!(self.update, Update::Scheduled(_)) {
            tx.quit();
        }
    }

    /// Sends a command to the core and remembers where it was asked for.
    pub fn send(&mut self, command: Command, origin: Origin) {
        self.send_numbered(command, origin);
    }

    /// Adds the channel in the channel field.
    pub fn add_channel(&mut self) {
        let link = self.channel.text.trim().to_owned();
        if link.is_empty() {
            return;
        }
        self.adding_channel = self.send_numbered(
            Command::YouTube(YouTubeCommand::AddChannel { link }),
            Origin::YouTube,
        );
    }

    fn send_numbered(&mut self, command: Command, origin: Origin) -> Option<u64> {
        let relay = self.relay.upgrade()?;
        let number = relay.send(command);
        self.origins.push((number, origin));
        if self.origins.len() > ORIGINS_KEPT {
            self.origins.remove(0);
        }
        Some(number)
    }

    pub fn origin(&self, job: &Job) -> Option<&Origin> {
        self.origins
            .iter()
            .find(|(number, _)| *number == job.command)
            .map(|(_, origin)| origin)
    }

    /// The jobs asked for from `place`, newest first.
    pub fn jobs_in(&self, place: Place) -> impl Iterator<Item = (&Job, &Origin)> {
        self.snapshot
            .jobs
            .iter()
            .filter_map(move |job| Some((job, self.origin(job)?)))
            .filter(move |(_, origin)| origin.place() == place)
    }

    pub fn dismiss(&mut self, command: u64) {
        if let Some(relay) = self.relay.upgrade() {
            relay.send(Command::Dismiss { command });
        }
        self.origins.retain(|(number, _)| *number != command);
    }

    pub fn say(&mut self, place: Place, text: impl Into<String>) {
        self.notice = Some(Notice {
            place,
            text: text.into(),
        });
    }

    /// The field's Enter and its button: plays the link, or says the field takes only links.
    pub fn submit_link(&mut self) {
        let text = self.link.text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if is_web_link(&text) {
            self.play_link(text);
            self.link = TextEdit::new("");
        } else {
            self.say(Place::Home, crate::text::field_takes_a_link());
        }
    }

    /// Text dropped on the window: a link plays.
    pub fn dropped_text(&mut self, text: &str) {
        let text = text.trim();
        self.go(Place::Home);
        if is_web_link(text) {
            self.play_link(text.to_owned());
        } else {
            self.say(Place::Home, crate::text::dropped_not_a_link());
        }
    }

    pub fn play_link(&mut self, url: String) {
        self.notice = None;
        let number = self.send_numbered(
            Command::Send {
                what: Target::Link { url },
                to: None,
            },
            Origin::Play,
        );
        if let Some(number) = number.filter(|_| !self.app.is_visible()) {
            self.unseen_links.push(number);
        }
    }

    pub fn play_item(&mut self, id: ItemId) {
        self.send(
            Command::Send {
                what: Target::Item { id: id.clone() },
                to: None,
            },
            Origin::Card(id),
        );
    }

    /// Files dropped on the window: subscription exports are imported, anything else plays.
    pub fn dropped(&mut self, files: &[PathBuf]) {
        for file in files {
            if is_subscription_export(file) {
                self.import(file.clone());
            } else {
                self.go(Place::Home);
                self.send(
                    Command::Send {
                        what: Target::File { path: file.clone() },
                        to: None,
                    },
                    Origin::Play,
                );
            }
        }
    }

    pub fn import(&mut self, path: PathBuf) {
        self.go(Place::Sources);
        self.send(
            Command::YouTube(YouTubeCommand::Import { path }),
            Origin::YouTube,
        );
    }

    pub fn control(&mut self, device: &str, action: Control) {
        self.send(
            Command::Headset(HeadsetCommand::Control {
                device: Some(device.to_owned()),
                action,
            }),
            Origin::Control,
        );
    }

    /// A new snapshot from the core.
    pub fn changed(&mut self, snapshot: Arc<Snapshot>) {
        self.snapshot = snapshot;
        self.finish_adding_channel();
        self.notify_pairing();
        self.notify_failed_links();
        self.load_pictures();
    }

    fn finish_adding_channel(&mut self) {
        let Some(number) = self.adding_channel else {
            return;
        };
        match self.snapshot.jobs.iter().find(|job| job.command == number) {
            Some(Job {
                state: JobState::Working,
                ..
            }) => {}
            Some(Job {
                state: JobState::Done { .. },
                ..
            }) => {
                self.channel = TextEdit::new("");
                self.adding_channel = None;
            }
            _ => self.adding_channel = None,
        }
    }

    /// A link sent from outside the window (`send`) while it was closed says how
    /// it went in a notification, as nothing else would show it.
    fn notify_failed_links(&mut self) {
        let jobs = &self.snapshot.jobs;
        self.unseen_links.retain(|number| {
            match jobs
                .iter()
                .find(|job| job.command == *number)
                .map(|job| &job.state)
            {
                Some(JobState::Working) => true,
                Some(JobState::Failed { failure }) => {
                    notify::link_failed(&failure.message);
                    false
                }
                Some(JobState::Done { message }) => {
                    notify::link_sent(message);
                    false
                }
                None => false,
            }
        });
    }

    /// Posts a notification for each headset that starts asking to pair while the window is
    /// closed.
    fn notify_pairing(&mut self) {
        let asking: Vec<(&str, &str)> = self
            .snapshot
            .headsets
            .iter()
            .filter(|h| matches!(h.state, HeadsetState::Asking { .. }))
            .map(|h| (h.id.as_str(), h.name.as_str()))
            .collect();
        self.notified
            .retain(|id| asking.iter().any(|(asking, _)| asking == id));
        let window_shown = self.app.is_visible();
        for (id, name) in asking {
            if self.notified.insert(id.to_owned()) && !window_shown {
                notify::pairing(id, name);
            }
        }
    }

    /// What was sent recently, which the grid shows.
    pub fn sent(&self) -> &[Item] {
        items_of(&self.snapshot, ListId::Sent)
    }

    pub fn set_shown_rows(&mut self, rows: Range<usize>) {
        self.shown = rows;
        self.load_pictures();
    }

    /// Fetches the pictures on screen and a screen's worth either side, keeps those up to
    /// three screens away, and lets the rest go. Other places leave them as they are.
    pub fn load_pictures(&mut self) {
        if self.place != Place::Home {
            return;
        }
        let items = items_of(&self.snapshot, ListId::Sent);
        let shown = self.shown.start.min(items.len())..self.shown.end.min(items.len());
        let screen = shown.len().max(12);
        let around = |screens: usize| {
            shown.start.saturating_sub(screen * screens)
                ..(shown.end + screen * screens).min(items.len())
        };
        let pictures =
            |range: Range<usize>| items[range].iter().filter_map(|i| i.picture.as_deref());
        self.pictures.show(
            pictures(shown.clone()).chain(pictures(around(1))),
            pictures(around(3)),
        );
    }

    pub fn go(&mut self, place: Place) {
        self.place = place;
        if place == Place::Settings {
            self.login_action(login::Action::Read);
        }
        self.load_pictures();
    }

    pub fn set_appearance(&mut self, appearance: ColorScheme) {
        if self.settings.appearance == appearance {
            return;
        }
        self.settings.appearance = appearance;
        self.app.set_color_scheme(appearance);
        self.save_settings();
    }

    pub fn set_living(&mut self, living: Living) {
        if self.settings.living == living {
            return;
        }
        if living == Living::PlainWindow && self.login.as_ref().is_some_and(Login::registered) {
            self.login_action(login::Action::DisableAndQuitOnClose);
            return;
        }
        self.settings.living = living;
        self.save_settings();
        self.apply_living();
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings_file.save(&self.settings) {
            eprintln!("relay: can't save the window's settings: {e}");
            self.say(Place::Settings, crate::text::settings_not_saved());
        }
    }

    /// Shows or takes away the tray icon to match the setting.
    pub fn apply_living(&mut self) {
        match self.settings.living {
            Living::InTray if self.tray_icon.is_none() => {
                self.tray = TrayState::Waiting;
                self.tray_icon = tray::start(&self.app);
                if self.tray_icon.is_none() {
                    self.tray = TrayState::Failed;
                }
            }
            Living::InTray => {}
            Living::PlainWindow => {
                self.tray_icon = None;
                self.tray = TrayState::Off;
            }
        }
    }

    /// Whether closing the window should leave the program running: only while a tray icon
    /// shows, so the person always has a way back to it.
    pub fn closing_keeps_running(&self) -> bool {
        self.settings.living == Living::InTray && self.tray == TrayState::Shown
    }

    pub fn connected(&self) -> bool {
        self.snapshot
            .headsets
            .iter()
            .any(|h| matches!(h.state, HeadsetState::Connected { .. }))
    }

    pub fn pairing(&self) -> bool {
        self.snapshot
            .headsets
            .iter()
            .any(|h| matches!(h.state, HeadsetState::Asking { .. }))
    }

    /// Whether something on screen counts down.
    pub fn counting_down(&self) -> bool {
        let waiting = matches!(
            self.snapshot.twitch.account,
            relay_core::TwitchAccount::Waiting { .. }
        );
        self.pairing() || waiting
    }
}

fn items_of(snapshot: &Snapshot, list: ListId) -> &[Item] {
    snapshot
        .catalog
        .lists
        .iter()
        .find(|l| l.id == list)
        .map(|l| l.items.as_slice())
        .unwrap_or_default()
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn is_subscription_export(file: &std::path::Path) -> bool {
    file.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        relay_core::SUBSCRIPTION_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str())
    })
}
