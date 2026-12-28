//! Directory labels, headings and empty pages.

use crate::{Failure, Reason};

pub(crate) const YOUTUBE: &str = "YouTube";
pub(crate) const TWITCH: &str = "Twitch";
pub(crate) const SUBS: &str = "Subscriptions";
pub(crate) const LIVE: &str = "Live";
pub(crate) const OFFLINE: &str = "Offline";
pub(crate) const CHANNELS: &str = "Channels";
pub(crate) const CHANNEL: &str = "Channel";
pub(crate) const VIDEOS: &str = "Videos";
pub(crate) const FOLLOWING: &str = "Following";
pub(crate) const CATEGORIES: &str = "Categories";
pub(crate) const POPULAR: &str = "Most viewers";
pub(crate) const RECENT: &str = "Recently watched";
pub(crate) const TOP: &str = "Top streams";
pub(crate) const PAST: &str = "Past broadcasts";
pub(crate) const RECENT_BROADCASTS: &str = "Recent broadcasts";
pub(crate) const NEWEST: &str = "Newest";
pub(crate) const MOST_VIEWED: &str = "Most viewed";
pub(crate) const TRENDING: &str = "Trending";
pub(crate) const FORMAT: &str = "Format";
pub(crate) const SORT: &str = "Sort";
pub(crate) const PERIOD: &str = "Upload date";
pub(crate) const RELEVANCE: &str = "Relevance";
pub(crate) const POPULARITY: &str = "Popularity";
pub(crate) const ANY_TIME: &str = "Any time";
pub(crate) const LIVE_NOW: &str = "Live now";
pub(crate) const TODAY: &str = "Today";
pub(crate) const THIS_WEEK: &str = "This week";
pub(crate) const THIS_MONTH: &str = "This month";
pub(crate) const THIS_YEAR: &str = "This year";
pub(crate) const LENGTH: &str = "Length";
pub(crate) const ANY_LENGTH: &str = "Any length";
pub(crate) const UNDER_3: &str = "Under 3 minutes";
pub(crate) const FROM_3_TO_20: &str = "3 to 20 minutes";
pub(crate) const OVER_20: &str = "Over 20 minutes";
pub(crate) const SHORTS: &str = "Shorts";
pub(crate) const ALL_VIDEOS: &str = "All videos";
pub(crate) const NO_SHORTS: &str = "No Shorts";
pub(crate) const LANGUAGE: &str = "Language";
pub(crate) const ANY_FORMAT: &str = "Any format";
pub(crate) const ALL_VR: &str = "All VR";
pub(crate) const VIDEO_360: &str = "360°";
pub(crate) const VR180: &str = "VR180";
pub(crate) const VIDEO_3D: &str = "3D";
pub(crate) const MISSING_360: &str = "360° didn't load. Showing VR180 videos only.";
pub(crate) const MISSING_180: &str = "VR180 didn't load. Showing 360° videos only.";
pub(crate) const NO_MATCH: &str = "No results. Try another search.";
pub(crate) const NO_VIDEOS: &str = "No videos available on this channel.";
pub(crate) const ONLY_SHORTS: &str = "No videos here besides Shorts.";
pub(crate) const NO_LIVE: &str = "Nobody you follow is live right now.";
pub(crate) const NO_STREAMS: &str = "No live streams right now.";
pub(crate) const NO_LANGUAGE: &str = "Nobody is streaming in this language right now.";
pub(crate) const NO_CATEGORY: &str = "No categories available.";
pub(crate) const NO_RECENT: &str = "Watch a stream to see its category here.";
pub(crate) const NO_PAST: &str = "No past broadcasts from the channels you follow.";
pub(crate) const NO_ARCHIVES: &str = "No past broadcasts available on this channel.";

pub(crate) const EXPIRED: &str = "This list changed. Open it again to see the latest results.";

pub(crate) fn expired() -> Failure {
    Failure::new(Reason::Gone, EXPIRED)
}

pub(crate) const LANGUAGES: &[(&str, &str)] = &[
    ("", "All languages"),
    ("ar", "Arabic"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("zh", "Chinese"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("nl", "Dutch"),
    ("en", "English"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("de", "German"),
    ("el", "Greek"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("ms", "Malay"),
    ("no", "Norwegian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sk", "Slovak"),
    ("es", "Spanish"),
    ("sv", "Swedish"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("vi", "Vietnamese"),
    ("other", "Other"),
];
