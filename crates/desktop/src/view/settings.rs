//! Settings: headsets, appearance, the tray, updates and diagnostic reports.

use relay_core::{Command, Discovery, Headset, HeadsetCommand, HeadsetState, Server};
use rune::login_item::LoginItemStatus;
use rune::{ColorScheme, El, Tx, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, Kit, Link, RadioGroup, RadioItem, SegmentedControl,
    SegmentedMetrics,
};

use super::icons;
use super::parts::{SPACE, open_browser, outcomes, page, para, quiet, section, warning, working};
use crate::settings::Living;
use crate::state::{LogStatus, Origin, Place, State, TrayState};
use crate::updates::{Action, Error, Update};

pub fn view(s: &State, k: &Kit, height: f32) -> El {
    let mut sections = vec![headsets(s, k), appearance(s, k), living(s, k)];
    sections.extend(startup(s, k));
    // A newer Relay leads the page, where the sidebar's dot points.
    if s.update_offered {
        sections.insert(0, updates(s, k));
    } else {
        sections.push(updates(s, k));
    }
    sections.push(logs(s, k));
    let gap = if height < 540.0 { 8.0 } else { SPACE };
    page(
        k,
        Place::Settings.name(),
        height,
        outcomes(s, k, Place::Settings)
            .into_iter()
            .chain(sections.into_iter().map(|section| section.gap(gap)))
            .collect(),
    )
}

fn logs(s: &State, k: &Kit) -> El {
    let busy = s.logs.busy();
    let mut lines = vec![para(k, "contents", crate::text::LOG_CONTENTS)];
    if let Some(code) = &s.report_code {
        lines.push(
            row()
                .key("report")
                .w_full()
                .flex_wrap()
                .center_y()
                .gap(SPACE)
                .child(
                    text(format!("Report code: {code}"))
                        .key("code")
                        .font(k.ty.body_medium)
                        .color(k.c.text_strong),
                )
                .child(
                    Button::new("Copy code")
                        .disabled(busy)
                        .on_press(State::copy_report_code)
                        .build(k)
                        .key("copy"),
                )
                .child(
                    Button::new("Dismiss")
                        .variant(ButtonVariant::Ghost)
                        .disabled(busy)
                        .on_press(|s: &mut State| {
                            s.report_code = None;
                            s.logs = LogStatus::Idle;
                        })
                        .build(k)
                        .key("dismiss")
                        .label("Dismiss report code"),
                ),
        );
    }
    match &s.logs {
        LogStatus::Idle => {}
        LogStatus::Working(message) => lines.push(working(k, "working", message)),
        LogStatus::Done(message) => lines.push(quiet(k, "done", message).wrap_anywhere()),
        LogStatus::Failed(message) => lines.push(warning(k, "failed", *message)),
    }
    lines.push(
        row()
            .key("actions")
            .w_full()
            .flex_wrap()
            .gap(SPACE)
            .child(
                Button::new("Send to developer")
                    .disabled(busy || s.report_code.is_some())
                    .on_press(State::send_logs)
                    .build(k)
                    .key("send"),
            )
            .child(
                Button::new("Save locally…")
                    .disabled(busy)
                    .on_press(State::save_logs)
                    .build(k)
                    .key("save"),
            )
            .child(
                Button::new("Open logs folder")
                    .disabled(busy)
                    .on_press(State::open_logs)
                    .build(k)
                    .key("open"),
            ),
    );
    section(k, "logs", "Share logs", lines).live_region(rune::LiveRegion::Polite)
}

fn updates(s: &State, k: &Kit) -> El {
    let mut lines = vec![];
    let mut buttons = vec![];
    let button = |label: &str, key: &str, variant: ButtonVariant, action: Action| {
        Button::new(label)
            .variant(variant)
            .on_press(move |s: &mut State| s.update_action(action))
            .build(k)
            .key(key)
    };
    let install_now = || {
        Button::new("Install now")
            .variant(ButtonVariant::Contrast)
            .on_press(|s: &mut State, tx: &mut Tx| s.install_update_now(tx))
            .build(k)
            .key("install")
    };
    match &s.update {
        Update::Manual => lines.push(quiet(k, "manual", "Update this copy manually.")),
        Update::Checking => lines.push(working(k, "checking", "Checking for updates…")),
        Update::Current => {
            lines.push(quiet(k, "current", "Relay is up to date."));
            buttons.push(button(
                "Check for updates",
                "check",
                ButtonVariant::Neutral,
                Action::Check,
            ));
        }
        Update::Available(next) => {
            lines.push(para(
                k,
                "available",
                format!(
                    "Relay {} is available ({} MB).",
                    next.version,
                    next.size.div_ceil(1_000_000)
                ),
            ));
            buttons.push(button(
                "Update",
                "update",
                ButtonVariant::Contrast,
                Action::Download,
            ));
            buttons.push(whats_new(k, next.notes()));
        }
        Update::Downloading(_) => {
            lines.push(working(k, "download", "Downloading the update…"));
            buttons.push(button(
                "Cancel",
                "cancel",
                ButtonVariant::Neutral,
                Action::Cancel,
            ));
        }
        Update::Cancelling => lines.push(working(k, "cancel", "Cancelling download…")),
        Update::Scheduled(staged) => {
            lines.push(para(
                k,
                "scheduled",
                format!("Relay {} installs when you quit.", staged.version()),
            ));
            buttons.push(install_now());
            buttons.push(button(
                "Don't install",
                "defer",
                ButtonVariant::Neutral,
                Action::Defer,
            ));
        }
        Update::Ready(staged) => {
            lines.push(para(
                k,
                "ready",
                format!("Relay {} is downloaded.", staged.version()),
            ));
            buttons.push(install_now());
            buttons.push(button(
                "Install when I quit",
                "schedule",
                ButtonVariant::Neutral,
                Action::Schedule,
            ));
        }
        Update::Failed(reason) => {
            let message = match reason {
                Error::Network => "Relay couldn't download the update. Check your connection.",
                Error::Invalid => "Relay couldn't verify the update. Try again later.",
                Error::Unsupported => "This update isn't available for this computer.",
                Error::Disk => "Relay couldn't save the update. Check your free space.",
                Error::Recovery => "Relay couldn't back up the current version. Try again.",
            };
            lines.push(warning(k, "failed", message));
            buttons.push(button(
                "Try again",
                "retry",
                ButtonVariant::Neutral,
                Action::Check,
            ));
        }
    }
    if !buttons.is_empty() {
        lines.push(
            row()
                .key("buttons")
                .w_full()
                .flex_wrap()
                .center_y()
                .gap(SPACE)
                .children(buttons),
        );
    }
    section(
        k,
        "updates",
        concat!("Relay ", env!("CARGO_PKG_VERSION")),
        lines,
    )
    .live_region(rune::LiveRegion::Polite)
}

/// The release notes of an update, in the browser.
pub fn whats_new(k: &Kit, notes: String) -> El {
    Link::new("What's new")
        .href(notes.clone())
        .trailing_icon(&icons::EXTERNAL_LINK)
        .color(k.c.text_accent)
        .on_press(move |s: &mut State, tx: &mut Tx| open_browser(s, tx, &notes, Place::Settings))
        .build(k)
        .key("notes")
        .px(4.0)
        .py(6.0)
}

fn headsets(s: &State, k: &Kit) -> El {
    let mut content: Vec<El> = server(s, k).into_iter().collect();
    let paired: Vec<&Headset> = s
        .snapshot
        .headsets
        .iter()
        .filter(|h| !matches!(h.state, HeadsetState::Asking { .. }))
        .collect();
    if paired.is_empty() {
        content.push(para(k, "none", crate::text::CONNECT));
    } else {
        content.push(para(k, "sharing", crate::text::SHARING));
    }
    for headset in paired {
        let device = headset.id.clone();
        let sharing_device = device.clone();
        let allow = !headset.share_subscriptions;
        let action = if allow {
            "Allow sharing"
        } else {
            "Stop sharing"
        };
        let state = match headset.state {
            HeadsetState::Connected { .. } => "Connected",
            _ => "Not connected",
        };
        content.push(
            row()
                .key(format!("headset-{}", headset.id))
                .w_full()
                .gap(SPACE)
                .py(4.0)
                .center_y()
                .child(
                    rune::col()
                        .key("about")
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(headset.name.as_str())
                                .key("name")
                                .font(k.ty.body_medium)
                                .color(k.c.text_strong)
                                .truncate(),
                        )
                        .child(quiet(k, "state", state))
                        .child(quiet(
                            k,
                            "permission",
                            if allow {
                                "Playback only"
                            } else {
                                "Sharing allowed"
                            },
                        )),
                )
                .child(
                    Button::new(action)
                        .on_press(move |s: &mut State| {
                            s.send(
                                Command::Headset(HeadsetCommand::ShareSubscriptions {
                                    device: sharing_device.clone(),
                                    allow,
                                }),
                                Origin::Headsets,
                            )
                        })
                        .build(k)
                        .key("sharing")
                        .label(format!("{action} with {}", headset.name)),
                )
                .child(
                    Button::new("Forget")
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |s: &mut State| {
                            s.send(
                                Command::Headset(HeadsetCommand::Forget {
                                    device: device.clone(),
                                }),
                                Origin::Headsets,
                            )
                        })
                        .build(k)
                        .key("forget")
                        .label(format!("Forget {}", headset.name)),
                ),
        );
    }
    section(k, "headsets", "Headsets", content)
}

/// Why headsets can't reach this PC, if they can't.
fn server(s: &State, k: &Kit) -> Option<El> {
    Some(match &s.snapshot.server {
        Server::Listening {
            discovery: Discovery::Advertised,
            ..
        } => return None,
        Server::Listening {
            discovery: Discovery::Unavailable { message },
            ..
        } => warning(k, "server", message),
        Server::Failed { message } => warning(k, "server", message),
        Server::Off
        | Server::Listening {
            discovery: Discovery::Off,
            ..
        } => quiet(k, "server", "Headsets can't reach this PC."),
    })
}

fn appearance(s: &State, k: &Kit) -> El {
    let choices = [
        (ColorScheme::System, "System", &icons::MONITOR),
        (ColorScheme::Light, "Light", &icons::SUN),
        (ColorScheme::Dark, "Dark", &icons::MOON),
    ];
    let selected = choices.iter().position(|c| c.0 == s.settings.appearance);
    let mut segments = k.clone();
    segments.ty.ui = k.ty.ui_medium;
    segments.c.layer_01 = k.c.bg_deep;
    segments.c.text_base = k.c.text_accent;
    // Dark: the chosen segment is a tint of the accent, like the chosen place in the sidebar.
    // Light: a white segment on the groove. Either way a soft accent edge, and a hovered
    // segment lights only its label, so it never reads as a second chosen one.
    if k.dark {
        segments.c.bg_base = k.c.text_accent.alpha(0.13);
    }
    let edge = match (k.is_increased_contrast(), k.dark) {
        (true, _) => 1.0,
        (false, true) => 0.22,
        (false, false) => 0.3,
    };
    segments.c.border_strong = k.c.text_accent.alpha(edge);
    segments.c.hover = rune::Color::TRANSPARENT;
    segments.metrics.segmented = Some(SegmentedMetrics {
        inset: 3.0,
        radius: k.radius.md + 3.0,
        ..SegmentedMetrics::kit(k)
    });
    let control = SegmentedControl::new(&choices.map(|c| c.1), selected)
        .label("Appearance")
        .icons(&choices.map(|c| Some(c.2)))
        .icon_size(18.0)
        .segment_size(110.0, 42.0)
        .on_pick(move |s: &mut State, i, _| s.set_appearance(choices[i].0))
        .build(&segments)
        .key("scheme");
    section(k, "appearance", "Appearance", vec![control])
}

fn living(s: &State, k: &Kit) -> El {
    let living = s.settings.living;
    let quit = if s.login.as_ref().is_some_and(|login| login.registered()) {
        "This also turns off starting Relay at sign-in."
    } else {
        "Headsets can't connect until you open Relay again."
    };
    // RadioItem sets its own 11-point description lines, even when the text wraps.
    let mut radios = k.with_text_scale(1.25);
    radios.ty = k.ty;
    radios.ty.ui = k.ty.ui_medium;
    let mut content = vec![
        RadioGroup::new()
            .disabled(s.login.as_ref().is_some_and(|login| login.busy))
            .item(
                RadioItem::new("Keep running in the tray", living == Living::InTray)
                    .description("Headsets can still play from this PC.")
                    .on_select(|s: &mut State| s.set_living(Living::InTray)),
            )
            .item(
                RadioItem::new("Quit", living == Living::PlainWindow)
                    .description(quit)
                    .on_select(|s: &mut State| s.set_living(Living::PlainWindow)),
            )
            .build(&radios)
            .key("living"),
    ];
    let tray = match s.tray {
        TrayState::NotShown => {
            Some("This desktop shows no tray icons, so closing the window quits.")
        }
        TrayState::Failed => Some("The tray icon couldn't be shown, so closing the window quits."),
        TrayState::Off | TrayState::Waiting | TrayState::Shown => None,
    };
    content.extend(tray.map(|words| warning(k, "tray", words)));
    section(k, "living", "When the window closes", content)
}

fn startup(s: &State, k: &Kit) -> Option<El> {
    let login = s.login.as_ref()?;
    if matches!(
        login.status,
        Some(LoginItemStatus::Unsupported | LoginItemStatus::NotFound)
    ) {
        return None;
    }
    let mut checkbox = k.clone();
    checkbox.ty.text_small = k.ty.ui_medium;
    let mut content = vec![
        Checkbox::new(login.registered())
            .label("Start Relay in the tray when I sign in")
            .gap(8.0)
            .wrap()
            .disabled(login.busy || (!login.registered() && !s.closing_keeps_running()))
            .on_toggle(State::toggle_login)
            .build(&checkbox)
            .key("login"),
    ];
    if login.failed {
        content.push(warning(k, "login-error", crate::text::STARTUP_FAILED));
    } else if login.status == Some(LoginItemStatus::RequiresApproval) {
        content.push(warning(
            k,
            "approval",
            "Windows has blocked automatic startup. Enable Relay in Settings > Apps > Startup.",
        ));
    } else if !login.registered() && s.settings.living == Living::PlainWindow {
        content.push(quiet(
            k,
            "tray-required",
            "Choose “Keep running in the tray” to start Relay at sign-in.",
        ));
    }
    Some(section(k, "startup", "Startup", content))
}
