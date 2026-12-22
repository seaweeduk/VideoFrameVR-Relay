//! The window's own sentences. What the core says comes from the core; these are about the
//! desktop: the tray, the keyring, files and the window itself.

use std::path::Path;

use rune::credentials::CredentialError;

pub const CONNECT: &str = "In your headset, open VideoFrameVR Settings → Relay.";
pub const PAIR_CHECK: &str =
    "Enter this code in your headset. If you didn't start pairing, choose Refuse.";
pub const PAIR_MATCH: &str = "Pair only if you just entered this code in your headset.";
pub const SHARING: &str =
    "Sharing combines YouTube subscriptions across headsets. Allow it only within your household.";

pub const LOG_CONTENTS: &str = "Logs can include video titles and channels. Reports are encrypted for the developer and expire after 7 days.";
pub const REPORT_SENT: &str = "Report sent. Include this code in your bug report.";
pub const STARTUP_FAILED: &str =
    "Relay couldn't change your startup settings. Check your account permissions and try again.";
pub const READ_FAILED: &str = "Relay couldn't read the logs. Check the logs folder and try again.";
pub const SEND_FAILED: &str =
    "Relay couldn't send the report. Check your connection and try again, or save it locally.";
pub const COPY_FAILED: &str = "Relay couldn't copy the code. Type it into your bug report instead.";
pub const SAVE_FAILED: &str =
    "Relay couldn't save the report. Check your free space or choose a different folder.";
pub const SAVE_DIALOG_FAILED: &str =
    "This desktop couldn't show a save dialog. Open the logs folder to see the files.";
pub const UPDATE_OFFER: &str = "Update now and Relay installs it when you quit.";
pub const UPDATE_WAITS_FOR_PLAYBACK: &str = "Stop playback on your headset first.";

pub fn report_saved(path: &Path) -> String {
    format!("Saved the report to {}", path.display())
}

pub fn logs_folder(path: &Path) -> String {
    format!("Logs folder: {}", path.display())
}

pub fn pairing_title(name: &str) -> String {
    format!("{name} wants to pair")
}

pub fn pairing_body() -> &'static str {
    "Open Relay to see the code for your headset."
}

pub fn field_takes_a_link() -> &'static str {
    "Paste a link starting with http:// or https://. To search, use your headset."
}

pub fn dropped_not_a_link() -> &'static str {
    "That isn't a link. Drop a link to a video or stream, or a video file."
}

pub fn link_failed_title() -> &'static str {
    "The link didn't play on the headset"
}

pub fn settings_not_saved() -> &'static str {
    "This setting couldn't be saved, so it lasts until the program quits."
}

pub fn keyring_failed(e: &CredentialError) -> String {
    match e {
        CredentialError::Unsupported => {
            "No keyring is running, so the Twitch sign-in lasts only until the program quits."
        }
        CredentialError::Denied => "The keyring is locked or refused access.",
        CredentialError::Empty | CredentialError::Invalid | CredentialError::Failed(_) => {
            "The keyring couldn't keep the Twitch sign-in."
        }
    }
    .to_owned()
}

pub fn chooser_failed() -> &'static str {
    "This desktop couldn't show a file chooser. Drop the file on this window instead."
}

pub fn browser_failed(address: &str) -> String {
    format!("The browser couldn't be opened. Go to {address} instead.")
}
