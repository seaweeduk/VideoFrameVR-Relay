//! Pieces every place uses: its frame, sections, paragraphs and the outcome of what the user
//! asked for there.

use relay_core::{Activity, Job, JobState};
use rune::{El, LiveRegion, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, Spinner};

use crate::state::{Origin, Place, State};

/// The base step of the window's spacing.
pub const SPACE: f32 = 12.0;
/// How many outcomes a place lists at once.
const JOBS_SHOWN: usize = 3;

/// A fixed heading above the scrolling page.
pub fn page(k: &Kit, title: &str, height: f32, content: Vec<El>) -> El {
    let compact = height < 540.0;
    let body = col()
        .key("content")
        .w_full()
        .gap(if compact { 20.0 } else { 28.0 })
        .px(32.0)
        .pb(if compact { 12.0 } else { 32.0 })
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .children(content);
    col()
        .key("page")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            text(title)
                .key("title")
                .role("heading")
                .level(1)
                .font(super::PAGE_TITLE)
                .color(k.c.text_strong)
                .px(32.0)
                .pt(if compact { 16.0 } else { 28.0 })
                .pb(if compact { 12.0 } else { 20.0 }),
        )
        .child(body)
}

/// Opens a web address, saying in `place` if the browser couldn't be opened.
pub fn open_browser(s: &mut State, tx: &mut Tx, address: &str, place: Place) {
    let url = address.to_owned();
    let request = tx.open_url_then(address, move |s: &mut State, result, _| {
        if result.is_err() {
            s.say(place, crate::text::browser_failed(&url));
        }
    });
    if let Err(e) = request {
        eprintln!("relay: can't open the browser: {e}");
        s.say(place, crate::text::browser_failed(address));
    }
}

pub fn heading(k: &Kit, title: &str) -> El {
    text(title)
        .key("heading")
        .role("heading")
        .level(2)
        .font(super::SECTION_TITLE)
        .color(k.c.text_strong)
        .wrap_anywhere()
}

/// A titled group of a place's content.
pub fn section(k: &Kit, key: &str, title: &str, content: Vec<El>) -> El {
    col()
        .key(key)
        .w_full()
        .max_w(720.0)
        .gap(SPACE)
        .child(heading(k, title))
        .children(content)
}

pub fn para(k: &Kit, key: &str, words: impl Into<String>) -> El {
    text(words.into())
        .key(key)
        .font(k.ty.body)
        .color(k.c.text_base)
        .wrap()
}

pub fn quiet(k: &Kit, key: &str, words: impl Into<String>) -> El {
    text(words.into())
        .key(key)
        .font(k.ty.small)
        .color(k.c.text_muted)
        .wrap()
}

pub fn warning(k: &Kit, key: &str, words: impl Into<String>) -> El {
    text(words.into())
        .key(key)
        .font(k.ty.small)
        .color(k.c.danger.fg)
        .wrap()
}

/// Background work's state, when there is something to say.
pub fn activity(k: &Kit, key: &str, activity: &relay_core::Activity) -> Option<El> {
    match activity {
        Activity::Idle => None,
        Activity::Working { message } => Some(working(k, key, message)),
        Activity::Failed { failure } => Some(warning(k, key, &failure.message)),
    }
}

pub fn working(k: &Kit, key: &str, words: &str) -> El {
    row()
        .key(key)
        .w_full()
        .gap(8.0)
        .center_y()
        .child(Spinner::new().size(14.0).build(k).key("spinner"))
        .child(quiet(k, "words", words).grow(1.0).min_w(0.0))
}

/// The outcome of what the user asked for in this place, newest first, each with a way to
/// put it away once it has finished.
pub fn outcomes(s: &State, k: &Kit, place: Place) -> Option<El> {
    let mut lines = col()
        .key("outcomes")
        .w_full()
        .max_w(720.0)
        .gap(6.0)
        .live_region(LiveRegion::Polite);
    let mut any = false;
    if let Some(notice) = s.notice.as_ref().filter(|n| n.place == place) {
        any = true;
        lines = lines.child(line(
            k,
            "notice".to_owned(),
            &notice.text,
            true,
            Some(
                Button::new("Dismiss")
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut State| s.notice = None),
            ),
        ));
    }
    for job in s
        .jobs_in(place)
        .filter(|(job, origin)| listed(job, origin))
        .map(|(job, _)| job)
        .take(JOBS_SHOWN)
    {
        any = true;
        let key = format!("job-{}", job.command);
        let command = job.command;
        let dismiss = Button::new("Dismiss")
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State| s.dismiss(command));
        lines = lines.child(match &job.state {
            JobState::Working => working(k, &key, &format!("{}…", job.what)),
            JobState::Done { message } => line(k, key, message, false, Some(dismiss)),
            JobState::Failed { failure } => line(k, key, &failure.message, true, Some(dismiss)),
        });
    }
    any.then_some(lines)
}

/// Twitch shows the current account error beside its retry action. A second copy in
/// the job history would still tell the user to retry after a successful sign-out.
fn listed(job: &Job, origin: &Origin) -> bool {
    if matches!(origin, Origin::Twitch) {
        return false;
    }
    match job.state {
        JobState::Failed { .. } | JobState::Working => true,
        JobState::Done { .. } => !matches!(origin, Origin::Control | Origin::Headsets),
    }
}

fn line(k: &Kit, key: String, words: &str, failed: bool, dismiss: Option<Button>) -> El {
    let mut e = row()
        .key(key)
        .w_full()
        .gap(SPACE)
        .center_y()
        .px(SPACE)
        .py(6.0)
        .radius(k.radius.md)
        .fill(if failed {
            k.c.danger.bg
        } else {
            k.c.surface_weak
        })
        .child(
            text(words)
                .key("words")
                .grow(1.0)
                .min_w(0.0)
                .font(k.ty.small)
                .color(if failed { k.c.danger.fg } else { k.c.text_base })
                .wrap(),
        );
    if let Some(dismiss) = dismiss {
        e = e.child(dismiss.build(k).key("dismiss"));
    }
    e
}

/// Seconds as a clock: `4:05`, `1:02:03`.
pub fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// How long a code or a request still works.
pub fn countdown(seconds: i64) -> String {
    if seconds <= 0 {
        "Time is up.".to_owned()
    } else {
        format!("{} left", clock(seconds as f64))
    }
}
