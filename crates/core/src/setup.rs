//! One player's private setup session. Only the effects behind the current
//! buttons can run. None of those effects are part of the wire format.

mod channel;
mod phone;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::source::youtube::{Candidate, Confirmed, Creator, Revision};
use crate::source::{twitch, youtube};
use crate::text::setup as words;
use crate::{
    Changes, Channel, Command, JobState, Relay, SUBSCRIPTION_EXTENSIONS, Snapshot, TwitchAccount,
    TwitchCommand, YouTubeCommand, text,
};

// Four controls, two page buttons and Back share the 14-action limit.
const PAGE_SIZE: usize = 14 - 4 - 2 - 1;
const INPUT_BYTES: usize = 2048;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Open {
        item: Option<String>,
    },
    Submit {
        revision: u64,
        id: String,
        value: Option<String>,
    },
    Close {},
    Lock {},
}

#[derive(Clone, PartialEq, Eq)]
enum Page {
    Closed,
    Sources,
    Account,
    SignOut,
    Channels(usize),
    Guide(usize),
    Remove(Channel, usize),
    Finding,
    Matches(Arc<channel::Matches>),
    Choose(Candidate, Option<Arc<channel::Matches>>),
    Problem(String),
}

#[derive(Clone, PartialEq, Eq)]
enum Effect {
    Show(Page),
    SignIn,
    CancelSignIn,
    SignOut,
    Add,
    Import,
    Phone,
    Listen(phone::Network),
    Confirm,
    Find(String, usize),
    Subscribe(Channel),
    Remove(String, usize),
}

#[derive(Serialize, PartialEq, Eq)]
#[serde(tag = "role", rename_all = "lowercase")]
enum Role {
    SignIn,
    SignOut,
    Add,
    Remove { subject: String },
    Guide,
    Next,
    Previous,
    Back,
    Cancel,
    File,
    Transfer,
}

#[derive(Serialize, PartialEq, Eq)]
struct Action {
    id: String,
    label: String,
    #[serde(flatten)]
    role: Option<Role>,
    #[serde(skip_serializing_if = "Option::is_none")]
    button: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<Value>,
    #[serde(skip)]
    effect: Effect,
}

#[derive(Default, Serialize, PartialEq, Eq)]
struct View {
    title: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'static str>,
    instructions: String,
    page: usize,
    pages: usize,
    actions: Vec<Action>,
    prompt: Option<Value>,
    operation: Option<Value>,
    // Including invisible removals: a bulk sync can change the meaning of an add.
    #[serde(skip)]
    membership: Option<String>,
}

impl View {
    fn button(&mut self, label: impl Into<String>, role: Role, effect: Effect) {
        self.action(label, effect, None, None, Some(role));
    }

    fn action(
        &mut self,
        label: impl Into<String>,
        effect: Effect,
        source: Option<&'static str>,
        note: Option<String>,
        role: Option<Role>,
    ) {
        let button = match (source, &role) {
            (Some(twitch::NAME), Some(Role::SignIn)) => Some(words::SIGN_IN),
            (Some(twitch::NAME), Some(Role::SignOut)) => Some(words::SIGN_OUT),
            _ => None,
        };
        let input = match effect {
            Effect::Add => {
                Some(json!({"kind":"text","hint":words::HANDLE,"max_bytes":INPUT_BYTES}))
            }
            Effect::Import => Some(
                json!({"kind":"file","hint":words::DOWNLOADS,"extensions":SUBSCRIPTION_EXTENSIONS,"max_bytes":INPUT_BYTES}),
            ),
            _ => None,
        };
        self.actions.push(Action {
            id: self.actions.len().to_string(),
            label: label.into(),
            role,
            button,
            source,
            note,
            input,
            effect,
        });
    }

    fn twitch(&mut self, account: &TwitchAccount) {
        let (status, role, effect) = match account {
            TwitchAccount::SignedOut => {
                (words::NO_ACCOUNT.into(), Some(Role::SignIn), Effect::SignIn)
            }
            TwitchAccount::Failed { .. } => (
                words::CHECK_SIGN_IN.into(),
                Some(Role::SignIn),
                Effect::SignIn,
            ),
            TwitchAccount::SignedIn { name } => (
                text::twitch_signed_in(&short(name)),
                Some(Role::SignOut),
                Effect::Show(Page::SignOut),
            ),
            TwitchAccount::SavedSignInError { .. } => (
                words::CHECK_SIGN_IN.into(),
                Some(Role::SignOut),
                Effect::Show(Page::SignOut),
            ),
            TwitchAccount::SigningOut => {
                (words::SIGNING_OUT.into(), None, Effect::Show(Page::Account))
            }
            TwitchAccount::Loading | TwitchAccount::Waiting { .. } => {
                (words::CHECKING.into(), None, Effect::Show(Page::Account))
            }
        };
        self.action(
            words::TWITCH,
            effect,
            Some(twitch::NAME),
            Some(status),
            role,
        );
    }

    fn account(&mut self, account: &TwitchAccount, busy: bool, signing_in: bool, confirm: bool) {
        self.source = Some(twitch::NAME);
        self.title = if signing_in {
            words::SIGN_IN_TITLE
        } else if confirm {
            words::SIGN_OUT_TITLE
        } else {
            words::TWITCH
        };
        if busy && !signing_in {
            return;
        }
        self.instructions = match account {
            TwitchAccount::Loading => words::CHECKING.into(),
            TwitchAccount::SigningOut => words::SIGNING_OUT.into(),
            TwitchAccount::SignedOut => words::NO_ACCOUNT.into(),
            TwitchAccount::SignedIn { name } => text::twitch_signed_in(&short(name)),
            TwitchAccount::Failed { failure } | TwitchAccount::SavedSignInError { failure } => {
                short(&failure.message)
            }
            TwitchAccount::Waiting { code, until, .. }
                if signing_in && *until > crate::time::now() =>
            {
                self.prompt =
                    Some(json!({"address":words::ACTIVATION_ADDRESS,"code":code,"until":until}));
                words::ACTIVATE.into()
            }
            TwitchAccount::Waiting { .. } => words::CHECKING.into(),
        };
        if !busy {
            match account {
                TwitchAccount::SignedOut => {
                    self.button(words::SIGN_IN, Role::SignIn, Effect::SignIn)
                }
                TwitchAccount::Failed { .. } => {
                    self.button(words::RETRY, Role::SignIn, Effect::SignIn)
                }
                TwitchAccount::SignedIn { .. } | TwitchAccount::SavedSignInError { .. }
                    if confirm =>
                {
                    self.button(words::SIGN_OUT, Role::SignOut, Effect::SignOut)
                }
                _ => {}
            }
        }
    }

    fn channels(&mut self, channels: &[Channel], page: usize, busy: bool) {
        self.title = words::SUBSCRIPTIONS;
        self.pages = channels.len().div_ceil(PAGE_SIZE).max(1);
        let page = page.min(self.pages - 1);
        self.page = page + 1;
        self.instructions = words::subscriptions(channels.len());
        if busy {
            return;
        }
        self.button(words::PHONE, Role::Transfer, Effect::Phone);
        self.button(words::IMPORT, Role::File, Effect::Import);
        self.button(words::TAKEOUT, Role::Guide, Effect::Show(Page::Guide(page)));
        self.button(words::ADD, Role::Add, Effect::Add);
        for channel in channels.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE) {
            let subject = short(&channel.title);
            self.button(
                words::remove(&subject),
                Role::Remove { subject },
                Effect::Show(Page::Remove(channel.clone(), page)),
            );
        }
        if page > 0 {
            self.button(
                words::PREVIOUS,
                Role::Previous,
                Effect::Show(Page::Channels(page - 1)),
            );
        }
        if self.page < self.pages {
            self.button(
                words::NEXT,
                Role::Next,
                Effect::Show(Page::Channels(page + 1)),
            );
        }
    }
}

fn short(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect()
}

struct Operation {
    request: u64,
    job: u64,
    sign_in: bool,
    state: JobState,
    message: String,
}

impl Operation {
    fn view(&self) -> Value {
        let (state, message) = match &self.state {
            JobState::Working => ("working", self.message.clone()),
            JobState::Done { message } => ("done", message.clone()),
            JobState::Failed { failure } => ("failed", failure.message.clone()),
        };
        json!({"request":self.request,"job":self.job,"state":state,"message":message.chars().filter(|c| !c.is_control()).take(512).collect::<String>()})
    }
}

pub struct Setup<'a> {
    relay: &'a Relay,
    changes: Changes,
    membership: watch::Receiver<Option<Revision>>,
    page: Page,
    operation: Option<Operation>,
    request: u64,
    revision: u64,
    view: Option<View>,
    keep_alive: bool,
    transfer: phone::Transfer,
    lookup: JoinSet<Page>,
}

impl<'a> Setup<'a> {
    pub fn new(relay: &'a Relay) -> Self {
        Self {
            relay,
            changes: relay.changes(),
            membership: relay.membership(),
            page: Page::Closed,
            operation: None,
            request: 0,
            revision: 0,
            view: None,
            keep_alive: false,
            transfer: phone::Transfer::Off,
            lookup: JoinSet::new(),
        }
    }

    fn working(&self) -> bool {
        self.operation
            .as_ref()
            .is_some_and(|op| op.state == JobState::Working)
    }

    fn signing_in(&self) -> bool {
        self.working() && self.operation.as_ref().is_some_and(|op| op.sign_in)
    }

    fn project(&self, snapshot: &Snapshot) -> Option<View> {
        let busy = self.working();
        let mut view = View {
            page: 1,
            pages: 1,
            operation: self.operation.as_ref().map(Operation::view),
            ..View::default()
        };
        if self.transfer.show(&mut view) {
            view.source = Some(youtube::NAME);
            view.button(words::CANCEL, Role::Cancel, Effect::Show(self.page.clone()));
            return Some(view);
        }
        let mut back = Page::Sources;
        match &self.page {
            Page::Closed => return None,
            Page::Sources => {
                view.title = words::SOURCES;
                view.instructions = words::INTRO.into();
                if !busy {
                    let count = self
                        .membership
                        .borrow()
                        .as_ref()
                        .map(|_| words::subscriptions(snapshot.youtube.channels.len()));
                    view.action(
                        words::YOUTUBE,
                        Effect::Show(Page::Channels(0)),
                        Some(youtube::NAME),
                        count,
                        None,
                    );
                    view.twitch(&snapshot.twitch.account);
                }
                return Some(view);
            }
            Page::Account | Page::SignOut => view.account(
                &snapshot.twitch.account,
                busy,
                self.signing_in(),
                self.page == Page::SignOut,
            ),
            page => {
                view.source = Some(youtube::NAME);
                view.membership = self
                    .membership
                    .borrow()
                    .as_ref()
                    .map(|r| r.revision.clone());
                if view.membership.is_none() {
                    view.title = words::YOUTUBE;
                    view.instructions = text::invalid_subscriptions().message;
                } else {
                    match page {
                        Page::Channels(page) => {
                            view.channels(&snapshot.youtube.channels, *page, busy)
                        }
                        Page::Guide(page) => {
                            back = Page::Channels(*page);
                            view.title = words::TAKEOUT;
                            view.instructions = words::GUIDE.into();
                        }
                        Page::Remove(channel, page) => {
                            view.title = words::REMOVE_TITLE;
                            back = Page::Channels(*page);
                            if snapshot.youtube.channels.contains(channel) {
                                let subject = short(&channel.title);
                                view.instructions = words::confirm_removal(&subject);
                                view.button(
                                    words::REMOVE,
                                    Role::Remove { subject },
                                    Effect::Remove(channel.id.clone(), *page),
                                );
                            } else {
                                view.instructions = words::CHANGED.into();
                            }
                        }
                        _ => back = view.selection(page, &snapshot.youtube.channels, busy),
                    }
                }
            }
        }
        if self.signing_in() {
            view.button(words::CANCEL_SIGN_IN, Role::Cancel, Effect::CancelSignIn);
        } else if self.page == Page::SignOut {
            view.button(words::CANCEL, Role::Cancel, Effect::Show(back));
        } else if !busy {
            view.button(words::BACK, Role::Back, Effect::Show(back));
        }
        Some(view)
    }

    fn refresh(&mut self) -> bool {
        if self.page == Page::Closed && !self.keep_alive {
            return false;
        }
        let snapshot = self.relay.snapshot();
        if let Some(op) = &mut self.operation
            && let Some(job) = snapshot.jobs.iter().find(|job| job.command == op.job)
        {
            op.state = job.state.clone();
        }
        let view = self.project(&snapshot);
        let keep_alive = view.is_some() || self.working();
        if view == self.view && keep_alive == self.keep_alive {
            return false;
        }
        self.view = view;
        self.keep_alive = keep_alive;
        self.revision += 1;
        true
    }

    pub async fn changed(&mut self) -> Value {
        loop {
            tokio::select! {
                _ = self.changes.next() => {},
                _ = self.membership.changed() => {},
                _ = self.transfer.changed() => {},
                result = self.lookup.join_next(), if !self.lookup.is_empty() => {
                    self.page = result.and_then(Result::ok)
                        .unwrap_or_else(|| Page::Problem(text::stopped().message));
                },
            }
            if self.refresh() {
                return self.event(true);
            }
        }
    }

    fn event(&self, accepted: bool) -> Value {
        json!({"event":"setup","request":self.request,"accepted":accepted,
            "revision":self.revision,"keep_alive":self.keep_alive,"view":self.view})
    }

    pub fn respond(&mut self, request: u64, command: Request) -> Value {
        self.refresh();
        self.request = request;
        let accepted = match command {
            Request::Open { item } => {
                if self.page == Page::Closed {
                    if !self.working() {
                        self.operation = None;
                    }
                    self.page = match item {
                        None => Page::Sources,
                        Some(id) => match self
                            .relay
                            .browser()
                            .and_then(|browser| browser.creator(&id))
                        {
                            Some(Creator::Known(candidate)) => Page::Choose(candidate, None),
                            Some(Creator::Lookup(link)) => self.find(link, 0),
                            None => Page::Problem(words::INELIGIBLE.into()),
                        },
                    };
                    true
                } else {
                    false
                }
            }
            Request::Close {} | Request::Lock {} => {
                self.transfer = phone::Transfer::Off;
                self.lookup = JoinSet::new();
                if self.signing_in() {
                    self.send(Command::Twitch(TwitchCommand::CancelSignIn));
                }
                self.page = Page::Closed;
                true
            }
            Request::Submit {
                revision,
                id,
                value,
            } => revision == self.revision && self.submit(&id, value),
        };
        self.refresh();
        self.event(accepted)
    }

    fn submit(&mut self, id: &str, value: Option<String>) -> bool {
        let Some(action) = self
            .view
            .as_ref()
            .and_then(|v| v.actions.iter().find(|a| a.id == id))
        else {
            return false;
        };
        if action.input.is_some() != value.is_some() {
            return false;
        }
        let value = match value {
            Some(s) if s.trim().is_empty() || s.len() > INPUT_BYTES || s.contains('\0') => {
                return false;
            }
            Some(s) => s,
            None => String::new(),
        };
        let command = match action.effect.clone() {
            Effect::Show(page) => {
                self.transfer = phone::Transfer::Off;
                self.lookup = JoinSet::new();
                self.page = page;
                self.operation = None;
                return true;
            }
            Effect::SignIn => {
                self.page = Page::Account;
                Command::Twitch(TwitchCommand::SignIn)
            }
            Effect::CancelSignIn => Command::Twitch(TwitchCommand::CancelSignIn),
            Effect::SignOut => {
                self.page = Page::Account;
                Command::Twitch(TwitchCommand::SignOut)
            }
            Effect::Add => {
                self.page = self.find(value.trim().to_owned(), 0);
                return true;
            }
            Effect::Find(query, number) => {
                self.page = self.find(query, number);
                return true;
            }
            Effect::Subscribe(channel) => {
                let Some(revision) = self.view.as_ref().and_then(|view| view.membership.clone())
                else {
                    return false;
                };
                self.confirm(Confirmed::Channel { channel, revision });
                return true;
            }
            Effect::Import if std::path::Path::new(&value).is_absolute() => {
                self.page = Page::Channels(0);
                Command::YouTube(YouTubeCommand::Import { path: value.into() })
            }
            Effect::Import => return false,
            Effect::Phone => {
                self.operation = None;
                self.transfer = phone::Transfer::choose();
                return true;
            }
            Effect::Listen(network) => {
                self.transfer = phone::Transfer::start(network);
                return true;
            }
            Effect::Confirm => {
                let Some(parsed) = self.transfer.confirm() else {
                    return false;
                };
                self.confirm(Confirmed::Import(parsed));
                return true;
            }
            Effect::Remove(id, page) => {
                self.page = Page::Channels(page);
                Command::YouTube(YouTubeCommand::RemoveChannel { id })
            }
        };
        self.send(command);
        true
    }

    fn confirm(&mut self, choice: Confirmed) {
        self.page = Page::Channels(0);
        self.operation = Some(Operation {
            request: self.request,
            message: choice.message(),
            job: self.relay.confirm(choice),
            state: JobState::Working,
            sign_in: false,
        });
    }

    fn send(&mut self, command: Command) {
        let message = match &command {
            Command::Twitch(command) => text::twitch_job(command),
            Command::YouTube(command) => text::youtube_job(command),
            _ => unreachable!(),
        };
        self.operation = Some(Operation {
            request: self.request,
            sign_in: matches!(command, Command::Twitch(TwitchCommand::SignIn)),
            job: self.relay.send(command),
            state: JobState::Working,
            message,
        });
    }
}
