//! What the box tells teddyCloud of what happens to it, as stock does
//! (`rtnl.events`): each reducer event, with the actions it led to, becomes
//! the entries stock sends for it (see `teddiebox_cloud::rtnl`).
//!
//! The audio id of what starts playing comes from the story's file, which
//! only the firmware reads.

use heapless::Vec;
use teddiebox_cloud::freshness::checked_uid;
use teddiebox_cloud::rtnl::{event, Entry};

use crate::crash::{Cause, CrashRecord};
use crate::supervisor::Task;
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

/// Entries a crash record becomes: its cause, its return addresses four to
/// an entry, and its file.
pub const CRASH_ENTRIES: usize = 4;

/// The entries that report `record` to teddyCloud, sent at the boot after
/// the crash (see [`Entry::CrashCause`]).
///
/// The cause is 1 for a panic, with its line; 2 for a stalled task, with the
/// task's place in [`Task::ALL`]; 3 for the watchdog. Entries for addresses
/// and a file the record does not have are left out.
pub fn crash_entries(record: &CrashRecord) -> Vec<Entry, CRASH_ENTRIES> {
    let (cause, detail) = match record.cause {
        Cause::Panic { line } => (1, line),
        Cause::Stall { task } => (
            2,
            Task::ALL.iter().position(|t| *t == task).unwrap_or(0) as u32,
        ),
        Cause::Watchdog => (3, 0),
    };
    let mut entries = Vec::new();
    let _ = entries.push(Entry::CrashCause { cause, detail });
    for (part, chunk) in record.backtrace().chunks(4).enumerate() {
        let mut addresses = [0u32; 4];
        addresses[..chunk.len()].copy_from_slice(chunk);
        let _ = entries.push(Entry::CrashTrace {
            part: part as u8,
            addresses,
        });
    }
    let file = record.file().as_bytes();
    if !file.is_empty() {
        let kept = &file[file.len().saturating_sub(16)..];
        let mut tail = [0u8; 16];
        tail[..kept.len()].copy_from_slice(kept);
        let _ = entries.push(Entry::CrashFile {
            tail,
            len: kept.len() as u8,
        });
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Position, TagUid, Volume};

    const TAG: TagUid = TagUid([0xE0, 0x04, 0x03, 0x50, 0x4F, 0x3E, 0x2D, 0x1C]);

    /// Given a panic with five return addresses, when it is reported, then
    /// its cause and line come first, then the addresses four to an entry,
    /// the last padded with zeros, then the file's last 16 bytes.
    #[test]
    fn a_panic_becomes_its_cause_its_addresses_and_its_file_s_tail() {
        // Given
        let record = CrashRecord::panic("firmware/src/net.rs", 412, &[1, 2, 3, 4, 5]);

        // When
        let entries = crash_entries(&record);

        // Then
        assert_eq!(
            entries.as_slice(),
            &[
                Entry::CrashCause {
                    cause: 1,
                    detail: 412
                },
                Entry::CrashTrace {
                    part: 0,
                    addresses: [1, 2, 3, 4]
                },
                Entry::CrashTrace {
                    part: 1,
                    addresses: [5, 0, 0, 0]
                },
                Entry::CrashFile {
                    tail: *b"mware/src/net.rs",
                    len: 16
                },
            ]
        );
    }

    /// Given a stalled task and a watchdog reset, which keep no addresses and
    /// no file, then each is its cause alone: the task by its place in
    /// `Task::ALL`, the watchdog as 3.
    #[test]
    fn a_stall_and_a_watchdog_reset_are_their_cause_alone() {
        // When
        let stall = crash_entries(&CrashRecord::stall(Task::Nfc));
        let watchdog = crash_entries(&CrashRecord::watchdog());

        // Then
        assert_eq!(
            stall.as_slice(),
            &[Entry::CrashCause {
                cause: 2,
                detail: 2
            }]
        );
        assert_eq!(
            watchdog.as_slice(),
            &[Entry::CrashCause {
                cause: 3,
                detail: 0
            }]
        );
    }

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
