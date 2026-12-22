//! What a launch asks for, read from its command line.

use std::ffi::OsStr;
use std::path::PathBuf;

use relay_core::TwitchService;

pub const LOGIN: &str = "--login";

pub struct Launch {
    pub what: What,
    /// Keep everything under this folder instead of the usual places.
    pub root: Option<PathBuf>,
    /// Where Twitch sign-in and API requests go, for a stand-in server.
    pub twitch_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// Start, or bring the running program's window forward.
    Open,
    /// The desktop launched Relay at sign-in. Leave the window closed.
    Login,
    /// Play a web link on the headset, through the running program.
    Send(String),
}

impl Launch {
    pub fn twitch(&self) -> TwitchService {
        let mut twitch = TwitchService::default();
        if let Some(at) = &self.twitch_at {
            twitch.id_base.clone_from(at);
            twitch.api_base.clone_from(at);
        }
        twitch
    }
}

pub fn usage() -> String {
    let program = env!("CARGO_BIN_NAME");
    format!(
        "Usage:\n  {program} [--root DIR]            open the window\n  {program} [--root DIR] send URL   send a web link to the headset\n\n--root keeps everything under DIR instead of the usual folders.\n--twitch-at URL sends Twitch requests to URL instead of Twitch."
    )
}

pub fn parse<S: AsRef<OsStr>>(args: &[S]) -> Result<Launch, String> {
    let mut launch = Launch {
        what: What::Open,
        root: None,
        twitch_at: None,
    };
    let mut rest = Vec::new();
    let mut args = args.iter().map(AsRef::as_ref);
    while let Some(arg) = args.next() {
        if arg == "--root" {
            launch.root = Some(args.next().ok_or_else(usage)?.into());
        } else if arg == "--twitch-at" {
            let at = args.next().and_then(OsStr::to_str).ok_or_else(usage)?;
            launch.twitch_at = Some(at.trim_end_matches('/').to_owned());
        } else {
            rest.push(arg);
        }
    }
    launch.what = match rest.as_slice() {
        [] => What::Open,
        [arg] if *arg == LOGIN && launch.root.is_none() && launch.twitch_at.is_none() => {
            What::Login
        }
        [command, link] if *command == "send" => {
            let link = link.to_str().ok_or("The link is not valid text.")?;
            if is_web_link(link) {
                What::Send(link.to_owned())
            } else {
                return Err(format!(
                    "\"{link}\" is not a web link. It must start with http:// or https://."
                ));
            }
        }
        _ => return Err(usage()),
    };
    Ok(launch)
}

/// Whether `text` is one web link and nothing else.
pub fn is_web_link(text: &str) -> bool {
    let rest = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.is_empty() && !text.chars().any(char::is_whitespace))
}
