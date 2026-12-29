//! Snapping a resized window so the terminal ends on a whole character cell.
//!
//! Resize increments are not available on every system, so the window is nudged once the
//! size has stopped changing and the mouse button is up.

use eframe::egui::Vec2;
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct GridSnap {
    seen: Option<Vec2>,
    changed_at: Option<Instant>,
}

impl GridSnap {
    /// Returns true once, shortly after the window stops being resized.
    pub fn settled(&mut self, window: Vec2, held: bool, now: Instant) -> bool {
        if self.seen.is_none_or(|seen| (seen - window).length() > 0.5) {
            // The first size seen is the one the window opened with, not a resize.
            self.changed_at = self.seen.map(|_| now);
            self.seen = Some(window);
            return false;
        }
        let due = !held
            && self
                .changed_at
                .is_some_and(|at| now.duration_since(at) >= SETTLE);
        if due {
            self.changed_at = None;
        }
        due
    }

    /// The snapped size is our own doing, so it must not count as a resize.
    pub fn expect(&mut self, window: Vec2) {
        self.seen = Some(window);
        self.changed_at = None;
    }

    #[must_use]
    pub fn waiting(&self) -> bool {
        self.changed_at.is_some()
    }
}

/// How much to take off the window so that `area` holds a whole number of cells.
#[must_use]
pub fn leftover(area: Vec2, padding: Vec2, cell: Vec2) -> Vec2 {
    let spare = |length: f32, pad: f32, cell: f32| {
        let room = length - pad * 2.0;
        if cell <= 0.0 || room < cell {
            return 0.0;
        }
        let spare = room % cell;
        // Within a point of the next cell counts as already there.
        if cell - spare < 1.0 || spare < 1.0 {
            0.0
        } else {
            spare
        }
    };
    Vec2::new(
        spare(area.x, padding.x, cell.x),
        spare(area.y, padding.y, cell.y),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;

    #[test]
    fn leftover_is_the_part_of_a_cell() {
        let pad = vec2(10.0, 8.0);
        let cell = vec2(8.0, 16.0);
        assert_eq!(leftover(vec2(823.0, 500.0), pad, cell), vec2(3.0, 4.0));
        assert_eq!(leftover(vec2(820.0, 496.0), pad, cell), Vec2::ZERO);
    }

    #[test]
    fn snaps_once_after_the_resize_ends() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut snap = GridSnap::default();
        assert!(!snap.settled(vec2(800.0, 600.0), false, at(0)));
        assert!(!snap.settled(vec2(800.0, 600.0), false, at(500)));
        assert!(!snap.settled(vec2(900.0, 600.0), true, at(600)));
        assert!(!snap.settled(vec2(900.0, 600.0), true, at(900)));
        assert!(snap.settled(vec2(900.0, 600.0), false, at(1000)));
        assert!(!snap.settled(vec2(900.0, 600.0), false, at(2000)));
    }
}
