//! What the box tells teddyCloud of what happens to it, as stock does
//! (`rtnl.events`): each reducer event, with the actions it led to, becomes
//! the entries stock sends for it (see `teddiebox_cloud::rtnl`).
//!
//! The audio id of what starts playing comes from the story's file, which
//! only the firmware reads.

use heapless::Vec;
use teddiebox_cloud::freshness::checked_uid;
use teddiebox_cloud::rtnl::{event, Entry};

use crate::{Action, Ear, Event, Output, Side};

/// Entries one event gives at most: a placed figure's event and log entry,
/// and its story starting.
pub const PER_EVENT: usize = 3;

/// What the box has told so far, to tell only changes.
#[derive(Debug, Clone, Copy)]
pub struct Telemetry {
    /// The figure on the box, by teddyCloud's UID, for its lift.
    placed: Option<u64>,
    charging: Option<bool>,
    output: Output,
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

impl Telemetry {
    pub const fn new() -> Self {
        Self {
            placed: None,
            charging: None,
            output: Output::Speaker,
        }
    }

    /// The entries for `event`, which led to `actions`.
    pub fn note(&mut self, event: Event, actions: &[Action]) -> Vec<Entry, PER_EVENT> {
        let mut entries = Vec::new();
        let mut tell = |entry| {
            let _ = entries.push(entry);
        };
        let did = |wanted: fn(&Action) -> bool| actions.iter().any(wanted);
        match event {
            Event::TagPresent(tag) if !actions.is_empty() => {
                let uid = checked_uid(tag.ruid());
                self.placed = Some(uid);
                tell(Entry::Event(event::FIGURE_PLACED));
                tell(Entry::TagPlaced(uid));
            }
            Event::TagAbsent => {
                if let Some(uid) = self.placed.take() {
                    tell(Entry::Event(event::FIGURE_LIFTED));
                    tell(Entry::TagLifted(uid));
                }
            }
            // Stock tells an ear on its release, with the volume step it made.
            Event::EarUp(ear, _) => {
                if let Some(volume) = self.volume(actions) {
                    tell(Entry::Event(match ear {
                        Ear::Larger => event::EAR_BIG,
                        Ear::Smaller => event::EAR_SMALL,
                    }));
                    tell(volume);
                }
            }
            Event::Slap(..) if did(|a| matches!(a, Action::NextTrack)) => {
                tell(Entry::Event(event::SLAP_FORWARD));
            }
            Event::Slap(..) if did(|a| matches!(a, Action::PrevTrack | Action::RestartChapter)) => {
                tell(Entry::Event(event::SLAP_BACK));
            }
            Event::Tilt(Side::Right, _) if did(|a| matches!(a, Action::FastForward)) => {
                tell(Entry::Event(event::TILT_FORWARD));
            }
            Event::Tilt(Side::Left, _) if did(|a| matches!(a, Action::Rewind)) => {
                tell(Entry::Event(event::TILT_BACK));
            }
            // The first reading is not a change: the box may have been on
            // its charger all along.
            Event::Charger(on) => {
                let was = self.charging.replace(on);
                if was.is_some_and(|was| was != on) {
                    tell(Entry::Event(if on {
                        event::CHARGER_ON
                    } else {
                        event::CHARGER_OFF
                    }));
                }
            }
            Event::Headphones(plugged, _) => {
                self.output = if plugged {
                    Output::Headphones
                } else {
                    Output::Speaker
                };
                tell(Entry::Event(if plugged {
                    event::HEADPHONES_IN
                } else {
                    event::HEADPHONES_OUT
                }));
                if let Some(volume) = self.volume(actions) {
                    tell(volume);
                }
            }
            _ => {}
        }
        if did(|a| matches!(a, Action::Play { .. })) {
            let _ = entries.push(Entry::Event(event::AUDIO_STARTED));
        }
        entries
    }

    fn volume(&self, actions: &[Action]) -> Option<Entry> {
        actions.iter().find_map(|action| match *action {
            Action::SetVolume { step, db } => Some(Entry::Volume {
                output: self.output as u32,
                db: i32::from(db),
                step: i32::from(step.0),
            }),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Position, TagUid, Volume};

    const TAG: TagUid = TagUid([0xE0, 0x04, 0x03, 0x50, 0x4F, 0x3E, 0x2D, 0x1C]);

    fn play() -> Action {
        Action::Play {
            tag: TAG,
            from: Position::Start,
        }
    }

    /// teddyCloud's UID, as the freshness check uses it.
    const UID: u64 = 0xE004_0350_4F3E_2D1C;

    #[test]
    fn a_placed_figure_is_told_with_its_uid_and_a_lift_with_the_same() {
        // Given
        let mut t = Telemetry::new();

        // When
        let placed = t.note(Event::TagPresent(TAG), &[play()]);
        let lifted = t.note(Event::TagAbsent, &[Action::Pause]);

        // Then
        assert_eq!(
            placed.as_slice(),
            &[
                Entry::Event(event::FIGURE_PLACED),
                Entry::TagPlaced(UID),
                Entry::Event(event::AUDIO_STARTED)
            ]
        );
        assert_eq!(
            lifted.as_slice(),
            &[Entry::Event(event::FIGURE_LIFTED), Entry::TagLifted(UID)]
        );
    }

    /// Stock: the big ear's release, with the step it made.
    #[test]
    fn an_ear_that_changed_the_volume_is_told_with_the_step() {
        // Given
        let mut t = Telemetry::new();
        let step = Action::SetVolume {
            step: Volume(9),
            db: -34,
        };

        // When
        let told = t.note(Event::EarUp(Ear::Larger, 0), &[step]);

        // Then
        assert_eq!(
            told.as_slice(),
            &[
                Entry::Event(event::EAR_BIG),
                Entry::Volume {
                    output: 0,
                    db: -34,
                    step: 9
                }
            ]
        );
    }

    #[test]
    fn an_ear_that_changed_nothing_is_not_told() {
        // Given
        let mut t = Telemetry::new();

        // When
        let told = t.note(Event::EarUp(Ear::Smaller, 0), &[]);

        // Then
        assert!(told.is_empty());
    }

    /// Stock's directions: slap side 1 forward is 3, tilt right is 5.
    #[test]
    fn slaps_and_tilts_are_told_by_what_they_did() {
        // Given
        let mut t = Telemetry::new();

        // When
        let told = [
            t.note(Event::Slap(Side::Left, 0), &[Action::NextTrack]),
            t.note(Event::Slap(Side::Right, 0), &[Action::RestartChapter]),
            t.note(Event::Tilt(Side::Right, 0), &[Action::FastForward]),
            t.note(Event::Tilt(Side::Left, 0), &[Action::Rewind]),
        ];

        // Then
        assert_eq!(
            told.map(|entries| entries[0]),
            [
                Entry::Event(event::SLAP_FORWARD),
                Entry::Event(event::SLAP_BACK),
                Entry::Event(event::TILT_FORWARD),
                Entry::Event(event::TILT_BACK),
            ]
        );
    }

    #[test]
    fn only_a_change_of_charger_is_told() {
        // Given
        let mut t = Telemetry::new();

        // When
        let told = [true, true, false].map(|on| t.note(Event::Charger(on), &[]));

        // Then
        assert!(told[0].is_empty() && told[1].is_empty());
        assert_eq!(told[2].as_slice(), &[Entry::Event(event::CHARGER_OFF)]);
    }

    #[test]
    fn a_story_that_starts_is_told() {
        // Given
        let mut t = Telemetry::new();

        // When
        let told = t.note(Event::ContentReady(TAG), &[play()]);

        // Then
        assert_eq!(told.as_slice(), &[Entry::Event(event::AUDIO_STARTED)]);
    }
}
