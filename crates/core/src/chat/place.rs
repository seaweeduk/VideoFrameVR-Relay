//! Where a message belongs in the video, on the clock of the headset's `currentTime`.

use crate::model::{PlayerState, Status};

/// A message is shown this long after it arrived, for a viewer at live: about as late as
/// the picture is, and time enough to send it before it is due.
const DELAY: f64 = 5.0;

/// An estimate for any live source. A stream's clock runs evenly, so one number turns
/// Relay's clock into the video's. It comes from the first status in which the picture
/// moves, and every later one is checked against it. Times are in seconds.
#[derive(Default)]
pub(super) struct Place {
    offset: Option<f64>,
    /// How far behind live the viewer was when that last made sense. The app can't say for
    /// a while after the clock jumps.
    behind: f64,
}

impl Place {
    /// Takes in what a headset said at `now`. `true` when messages have new places, and
    /// those sent before are wrong.
    pub(super) fn check(&mut self, status: &Status, now: f64) -> bool {
        let Some(position) = status.current_time else {
            return false;
        };
        if status.player_state != PlayerState::Playing || status.loading || status.buffering {
            return false;
        }
        if let Some(offset) = self.offset {
            let behind = now + offset - position;
            if fits(behind, status) {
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
        self.offset = Some(position + self.behind - now);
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
