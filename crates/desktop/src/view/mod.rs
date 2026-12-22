//! What the window shows: a pure function of its state.

mod home;
mod icons;
mod parts;
mod playing;
mod settings;
mod sources;

pub use icons::load as load_artwork;

use relay_core::{DISPLAY_NAME, HeadsetCommand, HeadsetState};
use rune::{
    Anim, ColorScheme, Curve, Cx, Easing, El, LiveRegion, TextStyle, Transition, col, el, icon,
    oklch, row, text,
};
use rune_kit::{Button, ButtonVariant, Dialog, Kit};

use crate::state::{Origin, Place, State};
use crate::updates::Update;
use parts::{SPACE, countdown};

const PAGE_TITLE: TextStyle = title_style(28.0, 36.0);
const SECTION_TITLE: TextStyle = title_style(20.0, 26.0);
const LEAD: TextStyle = TextStyle::new(18.0, 500.0).lh(26.0);

// Inter's single-storey a and tighter spacing for headings.
const fn title_style(size: f32, line: f32) -> TextStyle {
    TextStyle::new(size, 600.0)
        .lh(line)
        .tracking(-0.02 * size)
        .features("'cv11' 1")
}

fn kit(cx: &Cx<State>, appearance: ColorScheme) -> Kit {
    let dark = match appearance {
        ColorScheme::System => cx.system_dark(),
        ColorScheme::Light => false,
        ColorScheme::Dark => true,
    };
    let mut k = Kit::neutral(dark);
    let accent = if dark {
        oklch(0.83, 0.11, 168.0)
    } else {
        oklch(0.46, 0.15, 258.0)
    };
    k.c.bg_deep = oklch(if dark { 0.2 } else { 0.965 }, 0.019, 258.0);
    k.c.bg_base = oklch(
        if dark { 0.247 } else { 1.0 },
        if dark { 0.023 } else { 0.0 },
        258.0,
    );
    k.c.text_strong = oklch(if dark { 0.97 } else { 0.255 }, 0.035, 263.0);
    k.c.layer_01 = if dark {
        oklch(0.29, 0.027, 258.0)
    } else {
        k.c.bg_base
    };
    k.c.text_accent = accent;
    k.c.scrim = oklch(0.14, 0.022, 258.0).alpha(if dark { 0.72 } else { 0.55 });
    k.c.border_focus = accent;
    k.c.border_base = oklch(if dark { 0.5 } else { 0.71 }, 0.026, 255.0);
    k.c.bg_contrast = accent;
    k.c.text_muted = oklch(if dark { 0.76 } else { 0.46 }, 0.015, 236.0);
    k.c.text_faint = k.c.text_muted;
    k.c.danger.fg = oklch(if dark { 0.82 } else { 0.46 }, 0.15, 25.0);
    k.ty.body = TextStyle::new(16.0, 400.0).lh(24.0);
    k.ty.body_medium = TextStyle::new(16.0, 600.0).lh(24.0);
    k.ty.ui = TextStyle::new(15.0, 400.0).lh(22.0);
    k.ty.ui_compact = k.ty.ui;
    k.ty.ui_medium = TextStyle::new(15.0, 500.0).lh(22.0);
    k.ty.small = TextStyle::new(14.0, 400.0).lh(20.0);
    k.radius.md = 8.0;
    let mut buttons = rune_kit::ButtonMetrics::kit(&k);
    buttons.regular.height = 36.0;
    buttons.regular.padding_x = 14.0;
    buttons.large.height = 40.0;
    buttons.extra_large.height = 42.0;
    buttons.extra_large.icon = 18.0;
    k.metrics.button = Some(buttons);
    k.metrics.dialog = Some(rune_kit::DialogMetrics {
        radius: 18.0,
        padding: 24.0,
        ..rune_kit::DialogMetrics::kit(&k)
    });
    k.metrics.field = Some(rune_kit::FieldMetrics {
        focus_width: 2.0,
        focus_offset: -1.0,
        height: buttons.large.height,
        large_height: buttons.extra_large.height,
        padding_x: 12.0,
        ..rune_kit::FieldMetrics::kit(&k)
    });
    k.motion = k
        .motion
        .press_motion(Anim::INSTANT, Curve::tween(0.14, Easing::EASE_OUT));
    if cx.system_increased_contrast() {
        k.increased_contrast()
    } else {
        k
    }
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    cx.press_on_return();
    let k = kit(cx, s.settings.appearance);
    let mut layer = Vec::new();
    let size = cx.window_size();
    let place = match s.place {
        Place::Home => home::view(s, &k, size),
        Place::Playing => playing::view(s, &k, size.1),
        Place::Sources => sources::view(s, &k, size.1),
        Place::Settings => settings::view(s, &k, size.1),
    };
    let body = row()
        .key("window")
        .w_full()
        .h_full()
        .fill(k.c.bg_base)
        .on_drop_files(|s: &mut State, files, _| s.dropped(files))
        .on_drop_text(|s: &mut State, text, _| s.dropped_text(text))
        .child(sidebar(s, &k))
        .child(
            col()
                .key(place_key(s.place))
                .transition(Transition::opacity().combined(Transition::offset(0.0, 4.0)))
                .transition_motion(Curve::tween(0.14, Easing::EASE_OUT), Anim::INSTANT)
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .child(place),
        );
    pairing(s, &k, &mut layer);
    update_prompt(s, &k, &mut layer);
    rune_kit::root(body, layer)
}

/// The update found at startup, once a run, so nobody has to find it in Settings.
fn update_prompt(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Update::Available(next) = &s.update else {
        return;
    };
    if !s.update_prompt() {
        return;
    }
    let title = format!("Relay {} is available", next.version);
    let centred = |words: El| words.w_full().align(rune::Align::Center).wrap();
    let header = col()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(
            el().key("mark")
                .size(icons::MARK_SIDE, icons::MARK_SIDE)
                .pixels(icons::mark())
                .a11y_hidden(),
        )
        .child(centred(
            text(title.clone())
                .role("heading")
                .level(1)
                .font(title_style(24.0, 30.0))
                .color(k.c.text_strong),
        ))
        .child(centred(
            text(crate::text::UPDATE_OFFER)
                .font(k.ty.body)
                .color(k.c.text_base),
        ));
    let details = row()
        .key("details")
        .w_full()
        .center()
        .child(settings::whats_new(k, next.notes()));
    let actions = row()
        .key("update-actions")
        .w_full()
        .gap(SPACE)
        .child(
            Button::new("Later")
                .control_size(rune_kit::ControlSize::ExtraLarge)
                .on_press(|s: &mut State| s.answer_update(false))
                .build(k)
                .w(0.0)
                .grow(1.0)
                .key("later"),
        )
        .child(
            Button::new("Update")
                .control_size(rune_kit::ControlSize::ExtraLarge)
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut State| s.answer_update(true))
                .build(k)
                .w(0.0)
                .grow(1.0)
                .press_scale(0.96)
                .key("update"),
        );
    Dialog::new("update", title)
        .header(false)
        .open(true)
        .modal(true)
        .close_button(false)
        .click_outside(false)
        .on_close(|s: &mut State| s.answer_update(false))
        .width(420.0)
        .fit()
        .body_padded(true)
        .child(
            col()
                .key("update-body")
                .w_full()
                .gap(20.0)
                .child(header)
                .child(details)
                .child(actions),
        )
        .build(k, layer);
}

/// The key of a place's tab in the sidebar.
pub fn tab_key(place: Place) -> String {
    format!("tab-{}", place_key(place))
}

fn place_key(place: Place) -> &'static str {
    match place {
        Place::Home => "home",
        Place::Playing => "playing",
        Place::Sources => "sources",
        Place::Settings => "settings",
    }
}

fn sidebar(s: &State, k: &Kit) -> El {
    let mut tabs = col().key("places").role("tablist").label("Places").gap(4.0);
    for (i, place) in Place::ALL.into_iter().enumerate() {
        let chosen = s.place == place;
        let glyph = match place {
            Place::Home => &icons::HOME,
            Place::Playing => &icons::PLAY,
            Place::Sources => &icons::SOURCES,
            Place::Settings => &icons::SETTINGS,
        };
        let ink = if chosen {
            k.c.text_accent
        } else {
            k.c.text_muted
        };
        let update = place == Place::Settings && s.update.waiting();
        let label = if update {
            format!("{}, update available", place.name())
        } else {
            place.name().to_owned()
        };
        tabs = tabs.child(
            row()
                .key(tab_key(place))
                .role("tab")
                .label(label)
                .checked(chosen)
                .help(format!("{} (Ctrl+{})", place.name(), i + 1))
                .focusable(true)
                .h(44.0)
                .px(SPACE)
                .gap(10.0)
                .center_y()
                .radius(k.radius.md)
                .fill(if chosen {
                    ink.alpha(0.1)
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(k.c.hover)
                .press(k.c.pressed)
                .focus_ring(2.0, 0.0, k.c.border_focus)
                .on_press(move |s: &mut State| s.go(place))
                .children(chosen.then(|| {
                    el().key("selection")
                        .absolute(0.0, 12.0)
                        .size(3.0, 20.0)
                        .radius(1.5)
                        .fill(ink)
                        .matched("place-indicator")
                        .matched_motion(Curve::tween(0.18, Easing::EASE_OUT))
                        .a11y_hidden()
                }))
                .child(icon(glyph, 20.0).key("icon").color(ink).a11y_hidden())
                .child(
                    text(place.name())
                        .key("label")
                        .font(if chosen { k.ty.body_medium } else { k.ty.body })
                        .color(ink)
                        .a11y_hidden(),
                )
                .children(update.then(|| el().key("update-space").grow(1.0)))
                .children(update.then(|| {
                    el().key("update")
                        .size(8.0, 8.0)
                        .radius(4.0)
                        .fill(k.c.text_accent)
                        .a11y_hidden()
                })),
        );
    }
    col()
        .key("sidebar")
        .w(200.0)
        .h_full()
        .px(12.0)
        .py(24.0)
        .gap(24.0)
        .fill(k.c.bg_deep)
        .child(brand(k))
        .child(tabs)
        .child(col().key("spacer").grow(1.0))
        .child(headset_summary(s, k))
}

fn brand(k: &Kit) -> El {
    let name = DISPLAY_NAME
        .rsplit_once(' ')
        .map_or(DISPLAY_NAME, |(_, name)| name);
    row()
        .key("brand")
        .center_y()
        .px(8.0)
        .gap(9.0)
        .child(
            el().size(icons::MARK_SIDE, icons::MARK_SIDE)
                .pixels(icons::mark())
                .a11y_hidden(),
        )
        .child(
            col()
                .gap(3.0)
                .child(
                    el().size(icons::WORDMARK_WIDTH, 11.0)
                        .pixels(icons::wordmark(k.dark))
                        .a11y_hidden(),
                )
                .child(
                    text(name)
                        .label(DISPLAY_NAME)
                        .font(SECTION_TITLE)
                        .color(k.c.text_strong),
                ),
        )
}

fn headset_summary(s: &State, k: &Kit) -> El {
    let headsets = &s.snapshot.headsets;
    let mut connected = headsets
        .iter()
        .filter(|h| matches!(h.state, HeadsetState::Connected { .. }));
    let first = connected.next();
    let (status, name) = match (first, connected.count()) {
        (Some(h), 0) => ("Connected".to_owned(), Some(&h.name)),
        (Some(_), n) => (format!("{} connected", n + 1), None),
        _ if headsets.is_empty() => ("Not paired".to_owned(), None),
        _ if s.pairing() => ("Pairing…".to_owned(), None),
        _ => (
            "Paired, offline".to_owned(),
            headsets
                .first()
                .filter(|_| headsets.len() == 1)
                .map(|h| &h.name),
        ),
    };
    let dot = if first.is_some() {
        k.c.success.icon
    } else {
        k.c.icon_muted
    };
    col()
        .key("headset-summary")
        .gap(3.0)
        .px(SPACE)
        .live_region(LiveRegion::Polite)
        .child(
            row()
                .center_y()
                .gap(9.0)
                .child(el().size(9.0, 9.0).radius(4.5).fill(dot).a11y_hidden())
                .child(text(status).font(k.ty.ui_medium).color(k.c.text_base)),
        )
        .children(name.map(|n| {
            text(n.as_str())
                .pl(18.0)
                .font(k.ty.small)
                .color(k.c.text_muted)
                .wrap_anywhere()
                .max_lines(2)
                .help(n.as_str())
        }))
}

/// The pairing request, over every place: the first headset asking.
fn pairing(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some((headset, request, code, until)) =
        s.snapshot.headsets.iter().find_map(|h| match &h.state {
            HeadsetState::Asking {
                request,
                code,
                until,
            } => Some((h, *request, code, *until)),
            _ => None,
        })
    else {
        return;
    };
    let title = if code.is_some() {
        "Pair a headset".to_owned()
    } else {
        format!("Pair with {}?", headset.name)
    };
    let header = col()
        .w_full()
        .gap(6.0)
        .child(
            text(title.clone())
                .role("heading")
                .level(1)
                .font(title_style(24.0, 30.0))
                .color(k.c.text_strong)
                .w_full()
                .align(rune::Align::Center)
                .wrap_anywhere(),
        )
        .child(
            text(if code.is_some() {
                crate::text::PAIR_CHECK
            } else {
                crate::text::PAIR_MATCH
            })
            .font(k.ty.body)
            .color(k.c.text_base)
            .w_full()
            .align(rune::Align::Center)
            .wrap(),
        );
    let match_code = col()
        .w_full()
        .items_center()
        .py(14.0)
        .gap(4.0)
        .radius(12.0)
        .fill(k.c.text_accent.alpha(0.08))
        .child(
            text(code.as_deref().unwrap_or("✓"))
                .key("code")
                .pl(7.0)
                .font(
                    TextStyle::new(46.0, 600.0)
                        .features("'tnum' 1, 'ss01' 1")
                        .tracking(7.0)
                        .lh(56.0),
                )
                .color(k.c.text_accent)
                .selectable(true),
        )
        .child(
            text(countdown(until - s.now))
                .key("time-left")
                .font(k.ty.small.features("'tnum' 1"))
                .color(k.c.text_muted),
        );
    let actions = row()
        .key("pairing-actions")
        .w_full()
        .gap(SPACE)
        .child(
            Button::new("Refuse")
                .control_size(rune_kit::ControlSize::ExtraLarge)
                .on_press(move |s: &mut State| {
                    s.send(
                        relay_core::Command::Headset(HeadsetCommand::Refuse { request }),
                        Origin::Headsets,
                    )
                })
                .build(k)
                .w(0.0)
                .grow(1.0)
                .key(format!("refuse-{request}")),
        )
        .child(
            Button::new("Pair")
                .disabled(code.is_some())
                .control_size(rune_kit::ControlSize::ExtraLarge)
                .variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut State| {
                    s.send(
                        relay_core::Command::Headset(HeadsetCommand::Confirm { request }),
                        Origin::Headsets,
                    )
                })
                .build(k)
                .w(0.0)
                .grow(1.0)
                .press_scale(0.96)
                .key(format!("pair-{request}")),
        );
    Dialog::new("pairing", title)
        .header(false)
        .open(true)
        .modal(true)
        .close_button(false)
        .click_outside(false)
        .width(420.0)
        .fit()
        .body_padded(true)
        .child(
            col()
                .key("pairing-body")
                .w_full()
                .gap(20.0)
                .child(header)
                .child(match_code)
                .child(actions),
        )
        .build(k, layer);
}
