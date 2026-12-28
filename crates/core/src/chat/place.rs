//! Where a message belongs in the video, on the clock of the headset's `currentTime`. Twitch's
//! streams carry a [clock](super::clock) that tells. Without it the place is estimated.

use crate::model::{PlayerState, Status};

/// A message is shown this long after it arrived, for a viewer at live: about as late as
/// the picture is, and time enough to send it before it is due.
const DELAY: f64 = 5.0;
/// With the stream's own clock, a message is shown this long before the picture of the moment
/// it was sent, as in Twitch's recordings: who wrote it saw a picture about that old.
const EARLY: f64 = 4.0;
/// Seconds the stream's clock may move a message without a fresh start.
const NEAR: f64 = 1.0;

/// A stream's clock runs evenly, so one number turns Relay's clock into the video's. The
/// stream's own clock gives it exactly. Otherwise it is estimated, for any live source, from
/// the first status in which the picture moves, and every later one is checked against it.
/// Times are in seconds.
#[derive(Default)]
pub(super) struct Place {
    offset: Option<f64>,
    /// How far behind live the viewer was when that last made sense. The app can't say for
    /// a while after the clock jumps.
    behind: f64,
}

impl Place {
    /// Takes in what a headset said at `now`. `true` when messages have new places, and
    /// those sent before are wrong. `clock` is what the stream's own clock says: how far the
    /// player's time is ahead of Relay's at the moment the picture shows.
    pub(super) fn check(&mut self, status: &Status, now: f64, clock: Option<f64>) -> bool {
        let Some(position) = status.current_time else {
            return false;
        };
        if status.player_state != PlayerState::Playing || status.loading || status.buffering {
            return false;
        }
        let exact = clock.map(|offset| offset - EARLY - DELAY);
        if let Some(offset) = self.offset {
            let behind = now + offset - position;
            if exact.map_or(fits(behind, status), |exact| (exact - offset).abs() <= NEAR) {
                self.behind = behind.max(0.0);
                return false;
            }
        }
        if let Some(behind) = status.behind_live {
            self.behind = behind;
        } else if !fits(self.behind, status) {
            // The stream was opened again, at live.
            self.behind = 0.0;
        }
        self.offset = Some(exact.unwrap_or(position + self.behind - now));
        true
    }

    /// What to add to the time a message arrived. `None` until the picture first moves.
    pub(super) fn offset(&self) -> Option<f64> {
        Some(self.offset? + DELAY)
    }
}

/// Whether the viewer can be `behind` live by so much, going by what the app says.
fn fits(behind: f64, status: &Status) -> bool {
    behind > -10.0
        && match status.behind_live {
            Some(said) => (behind - said).abs() <= 5.0,
            None if status.at_live == Some(true) => behind <= 15.0,
            None => behind < 12.0 * 60.0,
        }
}

/// Whether the picture can be `old` seconds old by the stream's own clock, going by what the
/// app says. A viewer at live sees it 10 to 15 s late, and more when Relay's feed lags.
pub(super) fn can_be(old: f64, status: &Status) -> bool {
    let at_live = (status.at_live == Some(true)).then_some(0.0);
    old >= 0.0
        && match status.behind_live.or(at_live) {
            Some(behind) => (behind - 5.0..=behind + 60.0).contains(&old),
            None => old <= 12.0 * 60.0,
        }
}
