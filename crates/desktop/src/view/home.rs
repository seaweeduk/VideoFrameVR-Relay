//! Home: the connection, recent videos and a place to send another.

use relay_core::{HeadsetState, Item, JobState, ListId, ListStatus, ToolsState, TwitchAccount};
use rune::{
    Align, Anim, Curve, Easing, Edge, El, GridTrack, ScrollSpec, SurfaceFit, Transition, col, el,
    icon, oklch, row, text,
};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};

use super::icons;
use super::parts::{SPACE, clock, heading, outcomes, para, quiet, warning, working};
use crate::state::{Origin, PICTURE_HEIGHT, PICTURE_WIDTH, Place, State};

const CARD_GAP: f32 = 20.0;
const CARD_LINE_GAP: f32 = 3.0;

pub fn view(s: &State, k: &Kit, size: (f32, f32)) -> El {
    let empty = s.sent().is_empty();
    let small = size.0 < 800.0 || size.1 < 580.0;
    let hint = "Or drop a video file or link here.";
    let send = col()
        .key("send-video")
        .w_full()
        .max_w(580.0)
        .gap(8.0)
        .child(field(s, k))
        .child(quiet(k, "hint", hint).w_full().align(Align::Center))
        .children(tools(s, k).map(|line| line.w_full().align(Align::Center)));
    let messages = outcomes(s, k, Place::Home).map(|lines| {
        lines
            .max_h(size.1 * 0.21)
            .scroll(ScrollSpec::default())
            .no_scroll_anchor()
    });
    let gap = if small { 14.0 } else { 16.0 };
    // Keep the field in place on the first send, and before the grid in the tab order.
    col()
        .key("page")
        .w_full()
        .h_full()
        .px(if small { 22.0 } else { 32.0 })
        .py(if small { 18.0 } else { 32.0 })
        .gap(gap)
        .grid_columns(&[GridTrack::fr(1.0)])
        .grid_rows(&[GridTrack::fr(1.0), GridTrack::auto()])
        .child(
            col()
                .grid_place(0, 1, 1, 1)
                .w_full()
                .items_center()
                .child(send),
        )
        .child(
            col()
                .grid_place(0, 1, 0, 1)
                .min_h(0.0)
                .w_full()
                .gap(gap)
                .child(connection(s, k, empty, small))
                .children((!empty).then(|| sent(s, k)))
                .children(messages),
        )
}

fn connection(s: &State, k: &Kit, empty: bool, small: bool) -> El {
    let connected = s.connected();
    let (title, message, detail) = if connected {
        let setup = empty
            && matches!(s.snapshot.twitch.account, TwitchAccount::SignedOut)
            && s.snapshot.youtube.channels.is_empty();
        (
            "Ready to watch",
            "Browse videos and streams in your headset.",
            setup.then_some("Add Twitch or YouTube in Sources."),
        )
    } else if s
        .snapshot
        .headsets
        .iter()
        .all(|h| matches!(h.state, HeadsetState::Asking { .. }))
    {
        ("Connect your headset", crate::text::CONNECT, None)
    } else {
        (
            "Waiting for your headset",
            "Open VideoFrameVR to reconnect automatically.",
            None,
        )
    };
    let large = empty && !small;
    let align = if empty { Align::Center } else { Align::Start };
    let title_font = if large {
        super::title_style(32.0, 40.0)
    } else {
        super::PAGE_TITLE
    };
    let instruction = if large {
        super::LEAD
    } else if small {
        k.ty.ui_medium
    } else {
        k.ty.body
    };
    let detail_font = if small { k.ty.small } else { k.ty.body };
    let gap = if large { 8.0 } else { 4.0 };
    let copy = col()
        .key("status")
        .gap(gap)
        .child(
            text(title)
                .key("title")
                .role("heading")
                .level(1)
                .font(title_font)
                .color(k.c.text_strong)
                .align(align)
                .w_full()
                .wrap(),
        )
        .child(
            para(k, "connection-help", message)
                .w_full()
                .align(align)
                .font(instruction),
        )
        .children(detail.map(|line| {
            para(k, "detail", line)
                .font(detail_font)
                .color(k.c.text_muted)
                .w_full()
                .align(align)
        }));
    if empty {
        // Reserve the optional second line so the devices stay still on reconnect.
        let copy_height =
            title_font.line_height + instruction.line_height + detail_font.line_height + 2.0 * gap;
        col()
            .key("connection")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .gap(if small { 12.0 } else { 26.0 })
            .child(devices(connected, if small { 0.65 } else { 1.0 }))
            .child(copy.w_full().min_h(copy_height))
    } else {
        row()
            .key("connection")
            .w_full()
            .center_y()
            .gap(16.0)
            .child(copy.min_w(0.0).grow(1.0))
            .children((!small).then(|| devices(connected, 0.44)))
    }
}

fn devices(connected: bool, scale: f32) -> El {
    el().key("devices")
        .size(
            icons::CONNECTION_WIDTH * scale,
            icons::CONNECTION_WIDTH * 0.4 * scale,
        )
        .pixels(icons::connection())
        .a11y_hidden()
        .children(connected.then(|| {
            // Join the dotted path between the devices in the illustration.
            el().key("linked")
                .absolute(169.0 * scale, 78.0 * scale)
                .size(67.0 * scale, 4.0 * scale)
                .radius(2.0 * scale)
                .linear_gradient(
                    std::f32::consts::FRAC_PI_2,
                    [
                        (0.0, oklch(0.63, 0.17, 257.0)),
                        (1.0, oklch(0.75, 0.15, 163.0)),
                    ],
                )
                .transition(Transition::reveal(Edge::Leading))
                .transition_motion(Curve::tween(0.26, Easing::EASE_OUT), Anim::INSTANT)
        }))
}

fn field(s: &State, k: &Kit) -> El {
    let input = TextInput::new(&s.link);
    let input = if s.link.text.is_empty() {
        input
    } else {
        input.clear_button()
    };
    row()
        .key("field-row")
        .w_full()
        .max_w(720.0)
        .center_y()
        .gap(8.0)
        .child(
            input
                .label("Video link")
                .placeholder("Paste a video or stream link")
                .leading_icon(&icons::LINK)
                .large()
                .width(None)
                .on_edit(|s: &mut State| &mut s.link)
                .on_change(|s: &mut State, _| s.notice = None)
                .on_submit(|s: &mut State, _| s.submit_link())
                .build(k)
                .border(1.0, k.c.border_base)
                .key("field")
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            Button::new("Send")
                .icon(&icons::SEND)
                .variant(if s.link.text.trim().is_empty() {
                    ButtonVariant::Neutral
                } else {
                    ButtonVariant::Contrast
                })
                .control_size(rune_kit::ControlSize::ExtraLarge)
                .on_press(|s: &mut State| s.submit_link())
                .build(k)
                .press_scale(0.96)
                .key("go"),
        )
}

/// While the tools install or fail, one line; links wait for them.
fn tools(s: &State, k: &Kit) -> Option<El> {
    let tools = &s.snapshot.tools;
    match &tools.state {
        ToolsState::Installing { step, of } => Some(quiet(
            k,
            "tools",
            format!("Setting up video links ({step} of {of})…"),
        )),
        ToolsState::Failed { failure } => Some(warning(k, "tools", &failure.message)),
        ToolsState::Checking | ToolsState::Ready { .. } => None,
    }
}

fn sent(s: &State, k: &Kit) -> El {
    let Some(list) = s
        .snapshot
        .catalog
        .lists
        .iter()
        .find(|l| l.id == ListId::Sent)
    else {
        return col().key("sent");
    };
    let status = match &list.status {
        ListStatus::Ready => None,
        ListStatus::Loading => Some(working(k, "status", "Loading…")),
        ListStatus::Needs { message } => Some(quiet(k, "status", message)),
        ListStatus::Failed { failure } => Some(warning(k, "status", &failure.message)),
    };
    let results = col()
        .key("sent")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(SPACE)
        .child(
            row()
                .key("sent-head")
                .gap(SPACE)
                .center_y()
                .child(heading(k, "Sent"))
                .children(status),
        );
    let card_kit = k.clone();
    let card_text = k.ty.ui_medium.line_height + 2.0 * k.ty.small.line_height + 3.0 * CARD_LINE_GAP;
    results.child(
        col()
            .key("grid")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .no_scroll_anchor()
            .child(
                col()
                    .key("cards")
                    .w_full()
                    .gap(CARD_GAP)
                    .padding(5.0)
                    .virtual_grid(
                        list.items.len(),
                        (PICTURE_WIDTH, PICTURE_HEIGHT + card_text),
                        |s: &State, i| s.sent()[i].id.as_str().into(),
                        move |s: &State, i| card(s, &card_kit, &s.sent()[i]),
                    )
                    .on_visible_rows(|s: &mut State, rows| {
                        s.set_shown_rows(rows);
                        false
                    }),
            ),
    )
}

fn card(s: &State, k: &Kit, item: &Item) -> El {
    let sending = s.snapshot.jobs.iter().any(|job| {
        job.state == JobState::Working && s.origin(job) == Some(&Origin::Card(item.id.clone()))
    });
    let mut picture = el()
        .key("picture")
        .size(PICTURE_WIDTH, PICTURE_HEIGHT)
        .radius(k.radius.lg)
        .clip_rounded(k.radius.lg)
        .fill(k.c.layer_02);
    if let Some(image) = item.picture.as_deref().and_then(|p| s.pictures.get(p)) {
        picture = picture.pixels_fit(image.pixels(), SurfaceFit::Fill);
    } else if item.picture.is_none() {
        picture = picture
            .center()
            .child(icon(&icons::PLAY, 32.0).color(k.c.icon_muted).a11y_hidden());
    }
    if item.live {
        picture = picture
            .child(badge(k, "live", "Live", rune::oklch(0.52, 0.19, 27.0)).absolute(8.0, 8.0));
    }
    if let Some(length) = item.length.filter(|_| !item.live) {
        picture = picture.child(
            row()
                .key("corner")
                .absolute(0.0, PICTURE_HEIGHT - 28.0)
                .w(PICTURE_WIDTH)
                .px(8.0)
                .justify_end()
                .child(badge(
                    k,
                    "length",
                    &clock(f64::from(length)),
                    rune::Color::BLACK.alpha(0.72),
                )),
        );
    }
    let note = if sending {
        "Sending to the headset…"
    } else {
        item.note.as_str()
    };
    let id = item.id.clone();
    col()
        .key(item.id.as_str())
        .w(PICTURE_WIDTH)
        .gap(CARD_LINE_GAP)
        .role("button")
        .label(format!("Send {}", item.title))
        .help(item.title.as_str())
        .focusable(true)
        .radius(k.radius.lg)
        .focus_ring(2.0, 3.0, k.c.border_focus)
        .hover(k.c.hover)
        .press(k.c.pressed)
        .on_press(move |s: &mut State| s.play_item(id.clone()))
        .child(picture)
        .child(
            text(item.title.as_str())
                .key("title")
                .font(k.ty.ui_medium)
                .color(k.c.text_strong)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(item.by.as_str())
                .key("by")
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(note)
                .key("note")
                .font(k.ty.small)
                .color(if sending {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .truncate(),
        )
}

fn badge(k: &Kit, key: &str, words: &str, fill: rune::Color) -> El {
    row()
        .key(key)
        .h(20.0)
        .px(6.0)
        .center_y()
        .radius(k.radius.sm)
        .fill(fill)
        .child(
            text(words)
                .font(k.ty.text_xsmall_medium)
                .color(rune::Color::WHITE)
                .a11y_hidden(),
        )
}
