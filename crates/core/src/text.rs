//! Every sentence the core shows a user, in English. Logic asks for wording here and never
//! spells it out itself, so a second language is a change to this module alone.

use crate::model::{
    Control, Failure, HeadsetCommand, ListId, Notice, Reason, Target, ToolsState, TwitchCommand,
    YouTubeCommand,
};
use crate::source::About;
use crate::{DISPLAY_NAME, time};

pub(crate) mod browse;
#[cfg(target_os = "linux")]
pub(crate) mod setup;

// The tools.

pub(crate) fn tools_message(state: &ToolsState) -> String {
    match state {
        ToolsState::Checking => "Checking the video tools".into(),
        ToolsState::Installing { step, of } => format!("Getting ready: downloading {step} of {of}"),
        ToolsState::Ready { .. } => "Ready".into(),
        ToolsState::Failed { failure } => failure.message.clone(),
    }
}

pub(crate) fn tools_offline() -> Failure {
    Failure::new(
        Reason::Network,
        "Can't download the video tools: no connection. Relay will try again.",
    )
}

pub(crate) fn tools_unsupported() -> Failure {
    Failure::new(
        Reason::Tools,
        "The video tools aren't available for this kind of computer.",
    )
}

pub(crate) fn tools_install_failed() -> Failure {
    Failure::new(
        Reason::Tools,
        "Can't set up the video tools. Relay will try again.",
    )
}

pub(crate) fn tools_broken() -> Failure {
    Failure::new(
        Reason::Tools,
        "Relay's video tools aren't working right now.",
    )
}

pub(crate) fn tools_still_installing() -> Failure {
    Failure::new(
        Reason::Tools,
        "Relay is still getting its video tools ready. Try again in a minute.",
    )
}

pub(crate) fn lookup_timed_out() -> Failure {
    Failure::new(Reason::Network, "Looking that up took too long. Try again.")
}

// What a lookup found.

pub(crate) fn gone_private() -> Failure {
    Failure::new(Reason::Gone, "This video is private.")
}

pub(crate) fn gone() -> Failure {
    Failure::new(
        Reason::Gone,
        "This video has been removed or isn't available.",
    )
}

pub(crate) fn blocked_age() -> Failure {
    Failure::new(
        Reason::Blocked,
        "This video is age-restricted and needs a signed-in account.",
    )
}

pub(crate) fn blocked_region() -> Failure {
    Failure::new(
        Reason::Blocked,
        "This video isn't available in your country.",
    )
}

pub(crate) fn blocked_paid() -> Failure {
    Failure::new(
        Reason::Blocked,
        "This video is only for members or paying viewers.",
    )
}

pub(crate) fn blocked_sign_in() -> Failure {
    Failure::new(
        Reason::Blocked,
        "This site needs you to sign in to play this video.",
    )
}

pub(crate) fn protected_video() -> Failure {
    Failure::new(
        Reason::Blocked,
        "Relay can't play this copy-protected video.",
    )
}

pub(crate) fn site_refused() -> Failure {
    Failure::new(
        Reason::Blocked,
        "The site refused to let Relay open this video.",
    )
}

pub(crate) fn separate_streams() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "Relay can't join separate video and audio tracks for this live stream.",
    )
}

pub(crate) fn blocked_bot() -> Failure {
    Failure::new(
        Reason::Blocked,
        "YouTube isn't answering Relay right now. Try again later.",
    )
}

pub(crate) fn offline() -> Failure {
    Failure::new(Reason::Offline, "This stream isn't live right now.")
}

pub(crate) fn channel_offline(name: &str) -> Failure {
    Failure::new(Reason::Offline, format!("{name} isn't live right now."))
}

pub(crate) fn stream_failed() -> Failure {
    Failure::new(Reason::Failed, "The stream couldn't be opened. Try again.")
}

pub(crate) fn not_served() -> Failure {
    Failure::new(Reason::Failed, "Relay doesn't serve this video itself.")
}

/// While the stream sends nothing because Twitch shows an ad break, which Relay
/// leaves out.
pub(crate) fn ad_break(seconds: Option<u32>) -> Notice {
    let text = match seconds {
        Some(seconds) => format!(
            "Twitch is showing an ad break. The stream plays when it ends, in about {}.",
            count(seconds as usize, "second", "seconds")
        ),
        None => "Twitch is showing an ad break. The stream plays when it ends.".into(),
    };
    Notice { text, seconds }
}

pub(crate) fn not_started() -> Failure {
    Failure::new(Reason::Offline, "This stream hasn't started yet.")
}

pub(crate) fn nothing_plays() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "Your headset can't play any version of this video.",
    )
}

pub(crate) fn network() -> Failure {
    Failure::new(
        Reason::Network,
        "Can't reach the site. Check your connection.",
    )
}

pub(crate) fn lookup_failed() -> Failure {
    Failure::new(Reason::Failed, "Couldn't look this video up.")
}

pub(crate) fn item_gone() -> Failure {
    Failure::new(Reason::Gone, "This video is no longer in Relay's lists.")
}

pub(crate) fn stopped() -> Failure {
    Failure::new(Reason::Failed, "Relay has stopped.")
}

// Links and files.

pub(crate) fn not_a_link() -> Failure {
    Failure::new(Reason::Unsupported, "That isn't a web link.")
}

pub(crate) fn unsupported_link() -> Failure {
    Failure::new(Reason::Unsupported, "Nothing on that page can be played.")
}

pub(crate) fn playlist_link() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "That link is a playlist or a channel. Paste the link of one video.",
    )
}

pub(crate) fn not_a_file() -> Failure {
    Failure::new(Reason::Unsupported, "That isn't a video file.")
}

pub(crate) fn file_unreadable() -> Failure {
    Failure::new(Reason::Failed, "Can't read that file.")
}

pub(crate) fn file_gone() -> Failure {
    Failure::new(Reason::Gone, "Can't find that file.")
}

pub(crate) fn file_changed() -> Failure {
    Failure::new(
        Reason::Gone,
        "That file has changed since it was sent. Send it again.",
    )
}

// Twitch.

pub(crate) fn twitch_needs_sign_in() -> String {
    "Sign in to Twitch in Relay's Sources.".into()
}

pub(crate) fn twitch_not_signed_in() -> Failure {
    Failure::new(Reason::Blocked, "You aren't signed in to Twitch.")
}

pub(crate) fn twitch_already_signed_in(name: &str) -> Failure {
    Failure::new(
        Reason::Failed,
        format!("You're already signed in to Twitch as {name}. Sign out first."),
    )
}

pub(crate) fn twitch_sign_in_ended() -> Failure {
    Failure::new(
        Reason::Blocked,
        "Your Twitch sign-in has ended. Sign in again in Relay's Sources.",
    )
}

pub(crate) fn twitch_code_expired() -> Failure {
    Failure::new(
        Reason::Failed,
        "The code ran out before it was entered. Start the sign-in again.",
    )
}

pub(crate) fn twitch_denied() -> Failure {
    Failure::new(Reason::Blocked, "The sign-in was turned down on Twitch.")
}

pub(crate) fn twitch_refused() -> Failure {
    Failure::new(
        Reason::Failed,
        "Twitch didn't accept the sign-in. Try again later.",
    )
}

pub(crate) fn twitch_chat_refused() -> String {
    "Twitch didn't let Relay read this chat.".into()
}

pub(crate) fn twitch_unreachable() -> Failure {
    Failure::new(
        Reason::Network,
        "Can't reach Twitch. Check your connection.",
    )
}

pub(crate) fn twitch_busy() -> Failure {
    Failure::new(
        Reason::Network,
        "Twitch is asking Relay to slow down. The lists will update in a minute.",
    )
}

pub(crate) fn twitch_list_failed() -> Failure {
    Failure::new(
        Reason::Failed,
        "Twitch didn't send this list. It will try again.",
    )
}

pub(crate) fn twitch_signed_in(name: &str) -> String {
    format!("Signed in to Twitch as {name}")
}

pub(crate) fn twitch_signed_out() -> String {
    "Signed out of Twitch".into()
}

pub(crate) fn twitch_sign_out_failed() -> Failure {
    Failure::new(
        Reason::Failed,
        "Couldn't remove the saved Twitch sign-in. Try signing out again before you quit.",
    )
}

pub(crate) fn twitch_sign_in_cancelled() -> String {
    "Sign-in cancelled".into()
}

pub(crate) fn twitch_sign_in_replaced() -> String {
    "Replaced by a new sign-in".into()
}

pub(crate) fn twitch_job(command: &TwitchCommand) -> String {
    match command {
        TwitchCommand::SignIn => "Signing in to Twitch".into(),
        TwitchCommand::CancelSignIn => "Cancelling the Twitch sign-in".into(),
        TwitchCommand::SignOut => "Signing out of Twitch".into(),
    }
}

// YouTube subscriptions.

pub(crate) fn youtube_needs_channels() -> String {
    "Import your YouTube subscriptions or add a channel in Relay's Sources.".into()
}

pub(crate) fn not_a_channel() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "That isn't a YouTube channel. Paste the channel's link or its @handle.",
    )
}

pub(crate) fn not_youtube() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "That address isn't on YouTube. Paste the YouTube channel's link or its @handle.",
    )
}

pub(crate) fn channel_not_found() -> Failure {
    Failure::new(Reason::Gone, "YouTube has no channel with that id.")
}

pub(crate) fn not_subscribed() -> Failure {
    Failure::new(Reason::Failed, "That channel isn't in your subscriptions.")
}

pub(crate) fn invalid_subscriptions() -> Failure {
    Failure::new(
        Reason::Failed,
        "Can't read the YouTube subscription list. Check the saved file and restart Relay.",
    )
}

pub(crate) fn subscriptions_too_large() -> Failure {
    Failure::new(
        Reason::Failed,
        "This YouTube subscription list is too large. No changes were saved.",
    )
}

pub(crate) fn subscriptions_unsaved() -> Failure {
    Failure::new(
        Reason::Failed,
        "Can't save your YouTube subscriptions. Check the available disk space and try again.",
    )
}

pub(crate) fn removed_during_add() -> Failure {
    Failure::new(
        Reason::Failed,
        "This channel was removed while Relay was looking it up. Add it again to restore it.",
    )
}

pub(crate) fn no_channels() -> Failure {
    Failure::new(
        Reason::Failed,
        "There are no channels yet. Import your subscriptions or add a channel.",
    )
}

pub(crate) fn refresh_failed() -> Failure {
    Failure::new(
        Reason::Network,
        "Can't get your channels' latest videos: no connection.",
    )
}

pub(crate) fn import_unreadable() -> Failure {
    Failure::new(Reason::Failed, "Can't read that file.")
}

pub(crate) fn import_not_a_file() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "That isn't a file. Choose subscriptions.csv from Google Takeout, or an OPML file.",
    )
}

pub(crate) fn import_too_big() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "The file or its contents exceed 16 MiB. Export only subscriptions or choose subscriptions.csv.",
    )
}

pub(crate) fn import_too_many() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "Import up to 10,000 channels at a time. Split the list and try again.",
    )
}

pub(crate) fn zip_invalid() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "Can't read this ZIP. Download it again or choose subscriptions.csv.",
    )
}

pub(crate) fn zip_missing() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "No subscriptions.csv in this ZIP. Export your YouTube subscriptions in Google Takeout.",
    )
}

pub(crate) fn zip_ambiguous() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "This ZIP has more than one subscriptions.csv. Choose the CSV you want to import.",
    )
}

pub(crate) fn zip_too_many() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "This ZIP has more than 4,096 entries. Choose subscriptions.csv instead.",
    )
}

pub(crate) fn import_no_channels() -> Failure {
    Failure::new(
        Reason::Unsupported,
        "That file has no YouTube channels in it. Use subscriptions.csv from Google Takeout, or an OPML file.",
    )
}

pub(crate) fn refreshing(channels: usize) -> String {
    format!("Updating {}", count(channels, "channel", "channels"))
}

pub(crate) fn refreshed(channels: usize, failed: usize) -> String {
    let updated = format!("Updated {}", count(channels, "channel", "channels"));
    match failed {
        0 => updated,
        1 => format!("{updated}. 1 couldn't be updated."),
        _ => format!("{updated}. {failed} couldn't be updated."),
    }
}

pub(crate) fn channel_removed(title: &str) -> String {
    format!("Removed {title}")
}

pub(crate) fn channels_added(
    new: usize,
    already: usize,
    skipped: usize,
    unresolved: usize,
    elsewhere: usize,
    first: Option<&str>,
) -> String {
    let mut parts = Vec::new();
    let alone = skipped == 0 && unresolved == 0 && elsewhere == 0;
    match (new, first) {
        (1, Some(title)) if already == 0 && alone => return format!("Added {title}"),
        (0, Some(title)) if already == 1 && alone => {
            return format!("{title} is already in your subscriptions");
        }
        (0, _) => parts.push("No channels were added.".to_owned()),
        _ => parts.push(format!("Added {}.", count(new, "channel", "channels"))),
    }
    if already > 0 {
        parts.push(format!(
            "Skipped {}.",
            count(already, "duplicate", "duplicates")
        ));
    }
    if skipped > 0 {
        parts.push(format!(
            "Skipped {} you removed. Add each one separately to restore it.",
            count(skipped, "channel", "channels")
        ));
    }
    if unresolved > 0 {
        parts.push(format!(
            "{} couldn't be found. Check the links and try again.",
            count(unresolved, "channel", "channels")
        ));
    }
    if elsewhere > 0 {
        parts.push(format!(
            "{} from other sites {} left out.",
            count(elsewhere, "address", "addresses"),
            if elsewhere == 1 { "was" } else { "were" }
        ));
    }
    parts.join(" ")
}

// Jobs.

pub(crate) fn sending(what: &Target) -> String {
    match what {
        Target::Item { .. } => "Sending a video".into(),
        Target::Link { .. } => "Sending a link".into(),
        Target::File { .. } => "Sending a file".into(),
    }
}

pub(crate) fn import_job() -> String {
    "Importing YouTube subscriptions".into()
}

pub(crate) fn add_job() -> String {
    "Adding a YouTube channel".into()
}

pub(crate) fn youtube_job(command: &YouTubeCommand) -> String {
    match command {
        YouTubeCommand::Import { .. } => import_job(),
        YouTubeCommand::AddChannel { .. } => add_job(),
        YouTubeCommand::RemoveChannel { .. } => "Removing a YouTube channel".into(),
        YouTubeCommand::Refresh => "Updating YouTube channels".into(),
    }
}

// Lists.

pub(crate) fn list_name(id: ListId) -> String {
    match id {
        ListId::YouTubeSubscriptions => "YouTube: Subscriptions",
        ListId::YouTubeLive => "YouTube: Live now",
        ListId::Sent => "Sent",
    }
    .into()
}

pub(crate) fn list_empty(id: ListId) -> String {
    match id {
        ListId::YouTubeSubscriptions => "No videos from your channels yet.",
        ListId::YouTubeLive => "None of your channels is live right now.",
        ListId::Sent => "Videos you send from your PC appear here.",
    }
    .into()
}

/// The third line of a card.
pub(crate) fn note(about: &About, now: i64) -> String {
    match *about {
        About::Uploaded(at) => capitalised(&ago(now - at, at, now)),
        About::Streamed(at) => format!("Streamed {}", ago(now - at, at, now)),
        About::LiveNow => "Live now".into(),
        About::Views(views) => format!("{} views", short_number(views)),
        About::Watching {
            viewers,
            ref category,
        } => {
            let watching = format!("{} watching", grouped(viewers));
            if category.is_empty() {
                watching
            } else {
                format!("{watching} · {category}")
            }
        }
        About::PastBroadcast { at, length, .. } => {
            let when = format!("Streamed {}", ago(now - at, at, now));
            match length {
                Some(length) => format!("{when} · {}", duration(length)),
                None => when,
            }
        }
        About::Nothing => String::new(),
    }
}

/// 12,345: viewer counts read better whole than shortened.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A length as people say it: "3 h 24 min", "45 min", "50 s".
fn duration(seconds: u32) -> String {
    let (hours, minutes) = (seconds / 3600, seconds % 3600 / 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds} s"),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub(crate) fn sent_note(at: i64, now: i64) -> String {
    format!("Sent {}", ago(now - at, at, now))
}

/// No finer than hours, so ages alone change a list at most once an hour.
fn ago(seconds: i64, at: i64, now: i64) -> String {
    const HOUR: i64 = 60 * 60;
    const DAY: i64 = 24 * HOUR;
    const TWO_DAYS: i64 = 2 * DAY;
    const WEEK: i64 = 7 * DAY;
    if seconds < HOUR {
        "less than an hour ago".into()
    } else if seconds < DAY {
        let hours = (seconds / HOUR) as usize;
        format!("{} ago", count(hours, "hour", "hours"))
    } else if seconds < TWO_DAYS {
        "yesterday".into()
    } else if seconds < WEEK {
        format!("{} days ago", seconds / DAY)
    } else {
        let (year, month, day) = time::civil(at);
        let month = MONTHS[(month - 1) as usize];
        if year == time::civil(now).0 {
            format!("on {day} {month}")
        } else {
            format!("on {day} {month} {year}")
        }
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub(crate) fn short_number(n: u64) -> String {
    let scaled = |divisor: f64, unit: &str| {
        let value = n as f64 / divisor;
        if value < 10.0 {
            format!("{:.1}{unit}", (value * 10.0).floor() / 10.0).replace(".0", "")
        } else {
            format!("{}{unit}", value.floor())
        }
    };
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        scaled(1e3, "K")
    } else if n < 1_000_000_000 {
        scaled(1e6, "M")
    } else {
        scaled(1e9, "B")
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

// Headsets.

pub(crate) fn this_pc() -> String {
    "This PC".into()
}

pub(crate) fn a_headset() -> String {
    "Headset".into()
}

pub(crate) fn headset_job(command: &HeadsetCommand) -> String {
    match command {
        HeadsetCommand::Confirm { .. } => "Pairing a headset".into(),
        HeadsetCommand::Refuse { .. } => "Refusing a headset".into(),
        HeadsetCommand::Forget { .. } => "Forgetting a headset".into(),
        HeadsetCommand::ShareSubscriptions { .. } => "Changing subscription sharing".into(),
        HeadsetCommand::Control { action, .. } => match action {
            Control::Pause => "Pausing".into(),
            Control::Resume => "Playing".into(),
            Control::Seek { seconds } => format!("Going to {}", position(*seconds)),
            Control::GoLive => "Going to live".into(),
            Control::Stop => "Stopping".into(),
        },
    }
}

fn position(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    let (h, m, s) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub(crate) fn paired(name: &str) -> String {
    format!("Paired with {name}")
}

pub(crate) fn refused(name: &str) -> String {
    format!("Didn't pair with {name}")
}

pub(crate) fn forgotten(name: &str) -> String {
    format!("Forgot {name}")
}

pub(crate) fn sharing(name: &str, allow: bool) -> String {
    if allow {
        format!("Sharing allowed for {name}. Choose Share subscriptions in the headset.")
    } else {
        format!("Stopped sharing with {name}. Each device keeps its subscriptions.")
    }
}

pub(crate) fn headsets_unsaved() -> Failure {
    Failure::new(
        Reason::Failed,
        "Headset settings didn't change. Check the available disk space and try again.",
    )
}

pub(crate) fn controlled(action: Control, name: &str) -> String {
    match action {
        Control::Pause => format!("Paused on {name}"),
        Control::Resume => format!("Playing on {name}"),
        Control::Seek { seconds } => format!("Went to {} on {name}", position(seconds)),
        Control::GoLive => format!("Went to live on {name}"),
        Control::Stop => format!("Stopped on {name}"),
    }
}

pub(crate) fn sent_to(title: &str, name: &str) -> String {
    format!("Sent “{title}” to {name}")
}

/// Sent to a headset, which couldn't play it.
pub(crate) fn not_played(title: &str, name: &str, why: &Failure) -> Failure {
    Failure::new(
        why.reason,
        format!("Couldn't play “{title}” on {name}. {}", why.message),
    )
}

/// Why a headset says a video didn't open: the app's reason codes, or Relay's own
/// passed back.
pub(crate) fn headset_failed(reason: Option<&str>) -> Failure {
    let own = reason.and_then(|r| serde_json::from_value(serde_json::Value::from(r)).ok());
    match (reason.unwrap_or_default(), own) {
        (_, Some(Reason::Offline)) => offline(),
        (_, Some(Reason::Gone)) => gone(),
        (_, Some(Reason::Blocked)) => Failure::new(Reason::Blocked, "The site won't let it play."),
        (_, Some(Reason::Unsupported)) => nothing_plays(),
        (_, Some(Reason::Tools)) => tools_broken(),
        (_, Some(Reason::Network)) => network(),
        ("unreachable", _) => {
            Failure::new(Reason::Network, "The headset couldn't reach the video.")
        }
        ("not_video", _) => Failure::new(Reason::Unsupported, "The headset found no video there."),
        ("decoder_refused", _) => {
            Failure::new(Reason::Unsupported, "The headset can't decode this video.")
        }
        ("gpu_memory", _) => Failure::new(
            Reason::Failed,
            "The headset ran out of graphics memory. Try a smaller version.",
        ),
        ("locked", _) => Failure::new(
            Reason::Blocked,
            "The headset is locked or still being set up.",
        ),
        _ => Failure::new(Reason::Failed, "The headset couldn't open it."),
    }
}

/// The video is in Sent, but no headset got an open request.
pub(crate) fn sent_not_played(title: &str, why: &Failure) -> String {
    format!(
        "{} On the headset you want to use, open Sent and select “{title}”.",
        why.message
    )
}

pub(crate) fn saved_to_sent(title: &str) -> String {
    format!("Saved “{title}” in Sent. Open it from the headset.")
}

pub(crate) fn not_asking() -> Failure {
    Failure::new(
        Reason::Gone,
        "That headset isn't asking to pair any more. Turn on Relay in it again.",
    )
}

pub(crate) fn unknown_headset() -> Failure {
    Failure::new(Reason::Gone, "That headset isn't paired.")
}

pub(crate) fn not_live(name: &str) -> Failure {
    Failure::new(
        Reason::Failed,
        format!("{name} isn't playing a live stream."),
    )
}

pub(crate) fn no_headset() -> Failure {
    Failure::new(Reason::Offline, "No headset is connected.")
}

pub(crate) fn headset_away() -> Failure {
    Failure::new(Reason::Offline, "That headset isn't connected.")
}

pub(crate) fn choose_headset() -> Failure {
    Failure::new(Reason::Failed, "More than one headset is connected.")
}

pub(crate) fn pairing_failed() -> Failure {
    Failure::new(
        Reason::Failed,
        "The PC couldn't make a pairing code. Try again.",
    )
}

/// Shown in the headset.
pub(crate) fn pairing_refused() -> String {
    "Pairing was refused on the PC.".into()
}

/// Shown in the headset.
pub(crate) fn pairing_timed_out() -> String {
    "Nobody confirmed the code on the PC in time. Try again.".into()
}

/// Shown in the headset, whose app speaks another version of the protocol.
pub(crate) fn other_version(app_is_newer: bool) -> String {
    if app_is_newer {
        format!("This headset needs a newer {DISPLAY_NAME}. Update it on your PC.")
    } else {
        format!("{DISPLAY_NAME} needs a newer VideoFrameVR. Update it on this headset.")
    }
}

pub(crate) fn no_port() -> String {
    "Headsets can't connect: Relay couldn't open a network port.".into()
}

pub(crate) fn local_name() -> String {
    "This Frame".into()
}

pub(crate) fn local_failed() -> String {
    "Can't connect to Relay on this headset. Start it again.".into()
}

pub(crate) fn no_discovery() -> String {
    "Headsets on this network can't find the PC by themselves: it can't send multicast.".into()
}

// The store.

pub(crate) fn store_unusable() -> String {
    "Relay can't use its folders on this computer.".into()
}

pub(crate) fn already_running() -> String {
    "Relay is already running on this computer. Use that one, or quit it first.".into()
}

pub(crate) fn secrets_damaged() -> String {
    "Relay's saved sign-ins are damaged. Sign in again.".into()
}

pub(crate) fn secrets_unreadable() -> String {
    "Relay can't read its saved sign-ins.".into()
}

pub(crate) fn secrets_unwritable() -> String {
    "Relay can't save sign-ins on this computer.".into()
}
