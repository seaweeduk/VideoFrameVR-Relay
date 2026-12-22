//! Private source setup and the temporary phone page.

use super::count;

pub(crate) const SOURCES: &str = "Sources";
pub(crate) const INTRO: &str = "Set up sources on this headset.";
pub(crate) const YOUTUBE: &str = "YouTube";
pub(crate) const TWITCH: &str = "Twitch";
pub(crate) const SIGN_IN: &str = "Sign in";
pub(crate) const SIGN_OUT: &str = "Sign out";
pub(crate) const SIGN_IN_TITLE: &str = "Sign in to Twitch";
pub(crate) const SIGN_OUT_TITLE: &str = "Sign out of Twitch?";
pub(crate) const NO_ACCOUNT: &str = "Signed out";
pub(crate) const CHECK_SIGN_IN: &str = "Check your sign-in";
pub(crate) const CANCEL_SIGN_IN: &str = "Cancel sign-in";
pub(crate) const CHECKING: &str = "Checking your saved sign-in.";
pub(crate) const SIGNING_OUT: &str = "Signing out.";
pub(crate) const ACTIVATE: &str = "Open this address on your phone or PC and enter the code.";
pub(crate) const ACTIVATION_ADDRESS: &str = "twitch.tv/activate";
pub(crate) const SUBSCRIPTIONS: &str = "YouTube subscriptions";
pub(crate) const HANDLE: &str = "Channel name, @handle or YouTube link";
pub(crate) const ADD: &str = "Add channel";
pub(crate) const FINDING: &str = "Looking for channels on YouTube.";
pub(crate) const NO_MATCH: &str = "No matching channels. Try another name or a channel link.";
pub(crate) const TAKEOUT: &str = "How to get your subscriptions file";
pub(crate) const GUIDE: &str = "1. Choose the YouTube channel whose subscriptions you want. One Google account can have several.\n\
2. On your phone or PC, open takeout.google.com/settings/takeout/custom/youtube with that account.\n\
3. Under YouTube and YouTube Music, select only Subscriptions.\n\
4. Choose Next step, then Create export.\n\
5. Download the ZIP from the email before starting the transfer. You can also use subscriptions.csv inside it.";
pub(crate) const IMPORT: &str = "Import a file on this headset";
pub(crate) const DOWNLOADS: &str = "Look in Downloads or choose another folder.";
pub(crate) const PREVIOUS: &str = "Previous";
pub(crate) const NEXT: &str = "Next";
pub(crate) const BACK: &str = "Back";
pub(crate) const CANCEL: &str = "Cancel";
pub(crate) const INELIGIBLE: &str =
    "You can't add a channel from this result. Choose another result or add a channel by link.";
pub(crate) const REMOVE: &str = "Remove channel";
pub(crate) const REMOVE_TITLE: &str = "Remove channel?";
pub(crate) const CHANGED: &str = "Your list changed. Choose the channel again.";

pub(crate) fn matches(query: &str) -> String {
    format!("Choose a channel matching “{query}”.")
}

pub(crate) fn identity(name: &str, added: bool) -> String {
    if added {
        format!("{name} · Already added")
    } else {
        name.into()
    }
}

pub(crate) fn confirm_add(title: &str, identity: &str, added: bool) -> String {
    if added {
        format!("{title} ({identity}) is already in your subscriptions.")
    } else {
        format!("Add {title} ({identity}) to your subscriptions?")
    }
}

pub(crate) fn remove(title: &str) -> String {
    format!("Remove {title}")
}

pub(crate) fn confirm_removal(title: &str) -> String {
    format!("Remove {title} from this headset and every Relay sharing your subscriptions?")
}

pub(crate) fn subscriptions(n: usize) -> String {
    count(n, "subscription", "subscriptions")
}

pub(crate) const PAGE: &str = include_str!("upload.html");
pub(crate) const PHONE: &str = "Import from phone or PC";
pub(crate) const CONFIRM: &str = "Confirm import";
pub(crate) const RETRY: &str = "Try again";
pub(crate) const CHOOSE_NETWORK: &str =
    "Choose a trusted home network shared by both devices. The transfer is unencrypted.";
pub(crate) const SEND_FILE: &str = "On your phone or PC, open this address, enter the code and choose the file. Use trusted Wi-Fi. The transfer isn’t encrypted.";
pub(crate) const UNAVAILABLE: &str =
    "Can't receive a file here. Check your home Wi-Fi or import a file on the headset.";
pub(crate) const LOST: &str = "Your network changed. Start the transfer again on your home Wi-Fi.";
pub(crate) const EXPIRED: &str = "The transfer expired. Start again to get a new code.";
pub(crate) const DROPPED: &str =
    "The file didn't arrive. Check both devices are on the same network and try again.";
pub(crate) const WRONG_CODE: &str = "Check the code on your headset.";
pub(crate) const TOO_MANY_CODES: &str = "Too many wrong codes. Start again to get a new one.";
pub(crate) const FILE_LIMIT: &str = "Choose a subscriptions file up to 16 MiB.";
pub(crate) const SENT: &str = "File sent. Check your headset to finish importing.";

pub(crate) fn preview(entries: usize, duplicates: usize, elsewhere: usize) -> String {
    let mut message = format!(
        "Import {}? Removed channels stay removed.",
        count(entries, "channel entry", "distinct channel entries")
    );
    if duplicates > 0 {
        message.push_str(&format!(
            " Skipped {}.",
            count(duplicates, "duplicate", "duplicates")
        ));
    }
    if elsewhere > 0 {
        message.push_str(&format!(
            " Skipped {} on other sites.",
            count(elsewhere, "address", "addresses")
        ));
    }
    message
}
