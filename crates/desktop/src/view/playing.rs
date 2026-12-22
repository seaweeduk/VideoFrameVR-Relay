//! Now playing: what each paired headset plays, and its controls.

use relay_core::{Control, Headset, HeadsetState, PlayerState, Status};
use rune::{El, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Slider};

use super::parts::{SPACE, clock, outcomes, page, quiet, section};
use crate::state::{Place, State};

pub fn view(s: &State, k: &Kit, height: f32) -> El {
    let mut content: Vec<El> = outcomes(s, k, Place::Playing).into_iter().collect();
    let headsets = &s.snapshot.headsets;
    if headsets
        .iter()
        .all(|h| matches!(h.state, HeadsetState::Asking { .. }))
    {
        content.push(quiet(k, "unpaired", "No headset is paired."));
    }
    let connected = headsets.iter().filter_map(|h| match &h.state {
        HeadsetState::Connected { status } => Some((h, status.as_ref())),
        _ => None,
    });
    let mut any = false;
    for (headset, status) in connected {
        any = true;
        content.push(headset_view(s, k, headset, status));
    }
    let away: Vec<&str> = headsets
        .iter()
        .filter(|h| matches!(h.state, HeadsetState::Away { .. }))
        .map(|h| h.name.as_str())
        .collect();
    if !away.is_empty() {
        let words = if any {
            format!("Not connected: {}.", away.join(", "))
        } else {
            "No headset is connected.".to_owned()
        };
        content.push(quiet(k, "away", &words));
    }
    page(k, Place::Playing.name(), height, content)
}

fn headset_view(s: &State, k: &Kit, headset: &Headset, status: Option<&Status>) -> El {
    let body = match status.filter(|st| plays(st)) {
        None => vec![quiet(k, "nothing", "Nothing is playing.")],
        Some(status) => playing(s, k, &headset.id, status),
    };
    section(k, &format!("headset-{}", headset.id), &headset.name, body)
}

/// Whether the status names something the headset has open.
fn plays(status: &Status) -> bool {
    (status.path.is_some() || status.title.is_some()) && status.player_state != PlayerState::Ended
}

fn playing(s: &State, k: &Kit, device: &str, status: &Status) -> Vec<El> {
    let title = status
        .title
        .clone()
        .unwrap_or_else(|| "Untitled".to_owned());
    let by = status
        .id
        .as_deref()
        .and_then(|id| {
            s.snapshot
                .catalog
                .lists
                .iter()
                .flat_map(|l| &l.items)
                .find(|item| item.id.as_str() == id)
        })
        .map(|item| item.by.clone());
    let state = if status.failed {
        "It couldn't play this."
    } else if status.loading {
        "Opening…"
    } else if status.buffering {
        "Loading…"
    } else if status.player_state == PlayerState::Playing {
        "Playing"
    } else {
        "Paused"
    };
    let mut lines = vec![
        text(title)
            .key("title")
            .font(super::LEAD)
            .color(k.c.text_strong)
            .wrap_anywhere()
            .max_lines(2),
    ];
    if let Some(by) = by {
        lines.push(quiet(k, "by", by));
    }
    lines.push(quiet(k, "state", state));
    if status.live {
        lines.push(live(k, device, status));
    } else if let Some(duration) = status.duration.filter(|d| *d > 0.0) {
        lines.push(seek(s, k, device, status, duration));
    }
    lines.push(buttons(k, device, status));
    lines
}

fn live(k: &Kit, device: &str, status: &Status) -> El {
    let behind = status.at_live == Some(false);
    let words = match (behind, status.behind_live) {
        (false, _) => "Live, at the live edge".to_owned(),
        (true, Some(seconds)) if seconds >= 1.0 => {
            format!("Live, {} behind", clock(seconds))
        }
        (true, _) => "Live, behind the live edge".to_owned(),
    };
    let mut e = row().key("live").gap(SPACE).center_y().child(
        text(words)
            .key("words")
            .font(k.ty.body)
            .color(k.c.text_base),
    );
    if behind {
        let device = device.to_owned();
        e = e.child(
            Button::new("Go to live")
                .on_press(move |s: &mut State| s.control(&device, Control::GoLive))
                .build(k)
                .key("go-live"),
        );
    }
    e
}

fn seek(s: &State, k: &Kit, device: &str, status: &Status, duration: f64) -> El {
    let at = s.seeking.unwrap_or(status.current_time.unwrap_or(0.0));
    let device = device.to_owned();
    row()
        .key("seek")
        .w_full()
        .max_w(640.0)
        .gap(SPACE)
        .center_y()
        .child(
            text(clock(at))
                .key("at")
                .font(k.ty.small.features("'tnum' 1"))
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
        .child(
            Slider::new("position", at as f32)
                .range(0.0..=duration as f32)
                .keyboard_step(10.0)
                .label("Position")
                .hide_label()
                .value_text(format!("{} of {}", clock(at), clock(duration)))
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    if done {
                        s.seeking = None;
                        s.control(
                            &device,
                            Control::Seek {
                                seconds: f64::from(value),
                            },
                        );
                    } else {
                        s.seeking = Some(f64::from(value));
                    }
                })
                .build(k)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(clock(duration))
                .key("duration")
                .font(k.ty.small.features("'tnum' 1"))
                .color(k.c.text_muted)
                .a11y_hidden(),
        )
}

fn buttons(k: &Kit, device: &str, status: &Status) -> El {
    let playing = status.player_state == PlayerState::Playing;
    let (label, action) = if playing {
        ("Pause", Control::Pause)
    } else {
        ("Play", Control::Resume)
    };
    let toggle_device = device.to_owned();
    let stop_device = device.to_owned();
    row()
        .key("controls")
        .gap(8.0)
        .child(
            Button::new(label)
                .variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut State| s.control(&toggle_device, action))
                .build(k)
                .key("toggle"),
        )
        .child(
            Button::new("Stop")
                .on_press(move |s: &mut State| s.control(&stop_device, Control::Stop))
                .build(k)
                .key("stop"),
        )
}
