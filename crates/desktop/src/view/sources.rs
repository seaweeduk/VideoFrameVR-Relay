//! Sources: the Twitch account, the YouTube channels, and the video tools.

use relay_core::{Command, JobState, ToolsState, TwitchAccount, TwitchCommand, YouTubeCommand};
use rune::{El, FileDialogOptions, GrowthSpec, LiveRegion, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Link, TextInput};

use super::icons;
use super::parts::{
    SPACE, activity, countdown, open_browser, outcomes, page, para, quiet, section, warning,
    working,
};
use crate::state::{Origin, Place, State};

const CHANNEL_ROW: f32 = 46.0;
const TAKEOUT_URL: &str = "https://takeout.google.com/settings/takeout/custom/youtube";

pub fn view(s: &State, k: &Kit, height: f32) -> El {
    let gap = if height < 540.0 { 8.0 } else { SPACE };
    let sections = [twitch(s, k), youtube(s, k)].into_iter().chain(tools(s, k));
    page(
        k,
        Place::Sources.name(),
        height,
        outcomes(s, k, Place::Sources)
            .into_iter()
            .chain(sections.map(|section| section.gap(gap)))
            .collect(),
    )
}

/// Whether a sign-in, cancel or sign-out asked for here is still on its way.
fn twitch_working(s: &State) -> bool {
    s.jobs_in(Place::Sources)
        .any(|(job, origin)| matches!(origin, Origin::Twitch) && job.state == JobState::Working)
}

fn twitch(s: &State, k: &Kit) -> El {
    let sign_in = |label: &str, variant| {
        Button::new(label)
            .variant(variant)
            .control_size(rune_kit::ControlSize::ExtraLarge)
            .on_press(|s: &mut State| {
                s.send(Command::Twitch(TwitchCommand::SignIn), Origin::Twitch)
            })
            .build(k)
            .press_scale(0.96)
            .key("sign-in")
            .self_start()
    };
    let sign_out = |variant| {
        Button::new("Sign out")
            .variant(variant)
            .control_size(rune_kit::ControlSize::ExtraLarge)
            .on_press(|s: &mut State| {
                s.send(Command::Twitch(TwitchCommand::SignOut), Origin::Twitch)
            })
            .build(k)
            .key("sign-out")
    };
    let content = match &s.snapshot.twitch.account {
        TwitchAccount::Loading => vec![quiet(k, "account", "Checking the Twitch sign-in…")],
        TwitchAccount::SigningOut => vec![working(k, "account", "Signing out of Twitch…")],
        TwitchAccount::SavedSignInError { failure } => vec![
            warning(k, "account", &failure.message),
            row()
                .key("actions")
                .gap(SPACE)
                .child(sign_out(ButtonVariant::Contrast))
                .child(sign_in("Sign in again", ButtonVariant::Neutral)),
        ],
        TwitchAccount::SignedOut if twitch_working(s) => {
            vec![working(k, "account", "Asking Twitch for a sign-in code…")]
        }
        TwitchAccount::SignedOut => vec![
            para(
                k,
                "account",
                "Sign in to see who’s live and watch past broadcasts.",
            ),
            sign_in("Sign in to Twitch", ButtonVariant::Contrast),
        ],
        TwitchAccount::Waiting {
            code,
            address,
            until,
        } => {
            let address = address.clone();
            vec![
                para(
                    k,
                    "account",
                    "Open Twitch's activation page and enter this code:",
                ),
                text(code.as_str())
                    .key("code")
                    .font(rune::TextStyle {
                        size: 36.0,
                        line_height: 44.0,
                        ..k.ty.ui_medium
                    })
                    .color(k.c.text_strong)
                    .selectable(true),
                row()
                    .key("actions")
                    .gap(8.0)
                    .center_y()
                    .child(
                        Button::new("Open Twitch")
                            .variant(ButtonVariant::Contrast)
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                open_browser(s, tx, &address, Place::Sources)
                            })
                            .build(k)
                            .key("open"),
                    )
                    .child(
                        Button::new("Cancel")
                            .on_press(|s: &mut State| {
                                s.send(Command::Twitch(TwitchCommand::CancelSignIn), Origin::Twitch)
                            })
                            .build(k)
                            .key("cancel"),
                    )
                    .child(quiet(k, "time-left", countdown(until - s.now))),
            ]
        }
        TwitchAccount::SignedIn { name } => vec![
            row()
                .key("account")
                .w_full()
                .gap(SPACE)
                .center_y()
                .child(
                    text(format!("Signed in as {name}"))
                        .key("name")
                        .min_w(0.0)
                        .shrink()
                        .wrap_anywhere()
                        .font(k.ty.body)
                        .color(k.c.text_base),
                )
                .child(sign_out(ButtonVariant::Neutral)),
        ],
        TwitchAccount::Failed { failure } => vec![
            warning(k, "account", &failure.message),
            sign_in("Sign in again", ButtonVariant::Contrast),
        ],
    };
    section(k, "twitch", "Twitch", content)
}

fn youtube(s: &State, k: &Kit) -> El {
    let youtube = &s.snapshot.youtube;
    let mut content = vec![
        para(
            k,
            "about",
            "Add channels to see their new videos and live streams.",
        ),
        col()
            .key("import")
            .w_full()
            .gap(6.0)
            .items_start()
            .child(
                row()
                    .key("actions")
                    .center_y()
                    .gap(SPACE)
                    .child(
                        Button::new("Import subscriptions…")
                            .on_press(|_: &mut State, tx: &mut Tx| choose_takeout(tx))
                            .build(k)
                            .key("choose"),
                    )
                    .child(
                        Link::new("Google Takeout")
                            .href(TAKEOUT_URL)
                            .trailing_icon(&icons::EXTERNAL_LINK)
                            .color(k.c.text_accent)
                            .on_press(|s: &mut State, tx: &mut Tx| {
                                open_browser(s, tx, TAKEOUT_URL, Place::Sources)
                            })
                            .build(k)
                            .key("takeout")
                            .px(4.0)
                            .py(6.0),
                    ),
            )
            .child(
                quiet(
                    k,
                    "how",
                    "Export only your subscriptions, then import the ZIP.",
                )
                .w_full(),
            ),
        row()
            .key("add")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                TextInput::new(&s.channel)
                    .label("Channel link")
                    .placeholder("Channel link or @handle")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.channel)
                    .on_submit(|s: &mut State, _| s.add_channel())
                    .build(k)
                    .border(1.0, k.c.border_base)
                    .key("channel")
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                Button::new("Add channel")
                    .control_size(rune_kit::ControlSize::Large)
                    .on_press(|s: &mut State| s.add_channel())
                    .build(k)
                    .key("add-channel"),
            ),
    ];
    content.extend(activity(k, "refresh", &youtube.refresh));
    content.push(channels(s, k));
    section(k, "youtube", "YouTube", content)
}

fn choose_takeout(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Import YouTube subscriptions".into(),
        ..FileDialogOptions::default()
    }
    .filter("Subscriptions", relay_core::SUBSCRIPTION_EXTENSIONS);
    tx.open_file(options, |s: &mut State, chosen, _| match chosen {
        Ok(Some(path)) => s.import(path),
        Ok(None) => {}
        Err(e) => {
            eprintln!("relay: file chooser: {e}");
            s.say(Place::Sources, crate::text::chooser_failed());
        }
    });
}

fn channels(s: &State, k: &Kit) -> El {
    let channels = &s.snapshot.youtube.channels;
    if channels.is_empty() {
        return quiet(k, "channels", "No channels yet.");
    }
    let count = match channels.len() {
        1 => "1 channel".to_owned(),
        n => format!("{n} channels"),
    };
    let row_kit = k.clone();
    col()
        .key("channels")
        .w_full()
        .gap(6.0)
        .child(quiet(k, "count", count))
        .child(
            col()
                .key("channel-scroll")
                .w_full()
                .h((channels.len() as f32 * CHANNEL_ROW).min(320.0))
                .radius(k.radius.md)
                .border(1.0, k.c.border_weak)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .key("channel-rows")
                        .w_full()
                        .growth(GrowthSpec::default())
                        .virtual_rows(
                            channels.len(),
                            CHANNEL_ROW,
                            |s: &State, i| s.snapshot.youtube.channels[i].id.as_str().into(),
                            move |s: &State, i| {
                                channel_row(&row_kit, &s.snapshot.youtube.channels[i])
                            },
                        ),
                ),
        )
}

fn channel_row(k: &Kit, channel: &relay_core::Channel) -> El {
    let id = channel.id.clone();
    row()
        .key(channel.id.as_str())
        .w_full()
        .h(CHANNEL_ROW)
        .px(SPACE)
        .gap(SPACE)
        .center_y()
        .child(
            text(channel.title.as_str())
                .key("title")
                .grow(1.0)
                .min_w(0.0)
                .font(k.ty.body)
                .color(k.c.text_base)
                .truncate(),
        )
        .child(
            Button::new("Remove")
                .variant(ButtonVariant::Ghost)
                .help(format!("Remove {}", channel.title))
                .on_press(move |s: &mut State| {
                    s.send(
                        Command::YouTube(YouTubeCommand::RemoveChannel { id: id.clone() }),
                        Origin::YouTube,
                    )
                })
                .build(k)
                .key("remove")
                .label(format!("Remove {}", channel.title)),
        )
}

fn tools(s: &State, k: &Kit) -> Option<El> {
    let tools = &s.snapshot.tools;
    let content = match &tools.state {
        ToolsState::Ready { .. } => return None,
        ToolsState::Checking | ToolsState::Installing { .. } => {
            vec![working(k, "state", &tools.message)]
        }
        ToolsState::Failed { failure } => vec![
            warning(k, "state", &failure.message),
            Button::new("Retry")
                .on_press(|s: &mut State| s.send(Command::UpdateTools, Origin::Tools))
                .build(k)
                .key("retry")
                .self_start(),
        ],
    };
    Some(section(k, "tools", "Video tools", content).live_region(LiveRegion::Polite))
}
