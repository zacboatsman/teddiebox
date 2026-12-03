//! Ears held for seconds, as stock firmware reads them: one ear for 3 s, both
//! for 5 s upright, both for 10 s upside down. Each counts once per press.

use crate::Millis;

/// One ear held longer than this: stock's 3 s.
pub const ONE_EAR_MS: Millis = 3_000;
/// Both ears held longer than this, the box upright: stock's 5 s.
pub const BOTH_EARS_MS: Millis = 5_000;
/// Both ears held longer than this, the box upside down: stock's 10 s.
pub const BOTH_EARS_UPSIDE_DOWN_MS: Millis = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    OneEar,
    BothEars,
    BothEarsUpsideDown,
}

/// Which gestures this press has already given.
#[derive(Debug, Clone, Copy, Default)]
pub struct Holds {
    one_ear: [bool; 2],
    both_ears: bool,
}

impl Holds {
    pub const fn new() -> Self {
        Self {
            one_ear: [false; 2],
            both_ears: false,
        }
    }

    /// An ear went down: a new press, which may give its gestures again.
    pub fn pressed(&mut self, ear: usize) {
        self.one_ear[ear] = false;
        self.both_ears = false;
    }

    /// What the ears held at `now` amount to: `down` is when each ear went
    /// down, if it is down.
    ///
    /// Both ears count from the later of the two. Once both are down, neither
    /// counts as one ear held for the rest of its press.
    pub fn check(
        &mut self,
        down: [Option<Millis>; 2],
        now: Millis,
        upside_down: bool,
    ) -> Option<Gesture> {
        match down {
            [Some(first), Some(second)] => {
                self.one_ear = [true; 2];
                let held = now.saturating_sub(first.max(second));
                let (gesture, limit) = if upside_down {
                    (Gesture::BothEarsUpsideDown, BOTH_EARS_UPSIDE_DOWN_MS)
                } else {
                    (Gesture::BothEars, BOTH_EARS_MS)
                };
                if held > limit && !self.both_ears {
                    self.both_ears = true;
                    return Some(gesture);
                }
                None
            }
            [Some(at), None] => self.one_ear(0, at, now),
            [None, Some(at)] => self.one_ear(1, at, now),
            [None, None] => None,
        }
    }

    fn one_ear(&mut self, ear: usize, at: Millis, now: Millis) -> Option<Gesture> {
        if now.saturating_sub(at) > ONE_EAR_MS && !self.one_ear[ear] {
            self.one_ear[ear] = true;
            return Some(Gesture::OneEar);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stock's 3 s, counted strictly.
    #[test]
    fn one_ear_held_for_more_than_3_s_is_a_gesture() {
        // Given
        let mut holds = Holds::new();

        // When
        let at = [
            holds.check([Some(0), None], 3_000, false),
            holds.check([Some(0), None], 3_001, false),
        ];

        // Then
        assert_eq!(at, [None, Some(Gesture::OneEar)]);
    }

    #[test]
    fn a_gesture_counts_once_per_press() {
        // Given
        let mut holds = Holds::new();
        holds.check([None, Some(0)], 3_001, false);

        // When
        let later = holds.check([None, Some(0)], 9_000, false);

        // Then
        assert_eq!(later, None);
    }

    #[test]
    fn a_new_press_may_give_the_gesture_again() {
        // Given
        let mut holds = Holds::new();
        holds.check([Some(0), None], 3_001, false);

        // When
        holds.pressed(0);
        let again = holds.check([Some(10_000), None], 13_001, false);

        // Then
        assert_eq!(again, Some(Gesture::OneEar));
    }

    /// Counted from when the second ear went down; stock's 5 s.
    #[test]
    fn both_ears_held_for_more_than_5_s_upright_is_a_gesture() {
        // Given
        let mut holds = Holds::new();

        // When
        let at = [
            holds.check([Some(0), Some(1_000)], 6_000, false),
            holds.check([Some(0), Some(1_000)], 6_001, false),
        ];

        // Then
        assert_eq!(at, [None, Some(Gesture::BothEars)]);
    }

    /// Stock's 10 s, and not the 5 s gesture on the way.
    #[test]
    fn both_ears_held_upside_down_wait_for_10_s() {
        // Given
        let mut holds = Holds::new();

        // When
        let at = [
            holds.check([Some(0), Some(0)], 6_000, true),
            holds.check([Some(0), Some(0)], 10_001, true),
        ];

        // Then
        assert_eq!(at, [None, Some(Gesture::BothEarsUpsideDown)]);
    }

    /// Pressing the second ear late is not a one-ear gesture.
    #[test]
    fn an_ear_held_with_the_other_is_not_one_ear_held() {
        // Given: both down, then the second let go after 4 s
        let mut holds = Holds::new();
        holds.check([Some(0), Some(500)], 1_000, false);

        // When
        let alone = holds.check([Some(0), None], 4_000, false);

        // Then
        assert_eq!(alone, None);
    }
}
