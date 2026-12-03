//! Whole-session walkthroughs. These read as a description of using the box.

use teddiebox_core::*;

const TAG: TagUid = TagUid([1, 2, 3, 4, 5, 6, 7, 8]);

struct Library {
    available: bool,
    resume: Position,
}

impl ContentIndex for Library {
    fn is_available(&self, _tag: TagUid) -> bool {
        self.available
    }
    fn saved_position(&self, _tag: TagUid) -> Position {
        self.resume
    }
}

fn has(actions: &Actions, wanted: Action) -> bool {
    actions.contains(&wanted)
}

#[test]
fn a_child_plays_a_story_adjusts_the_volume_and_lifts_the_figure() {
    // Given
    let mut core = Core::new(CoreConfig::default());
    let library = Library {
        available: true,
        resume: Position::Exact { page: 1 },
    };

    // When: the figure goes on, an ear is tapped, the box is slapped, and the
    // figure comes off
    let start = core.handle(Event::TagPresent(TAG), &library);
    core.handle(Event::EarDown(Ear::Larger, 1_000), &library);
    let louder = core.handle(Event::EarUp(Ear::Larger, 1_100), &library);
    let slap = core.handle(Event::Slap(Side::Left, 2_000), &library);
    let lift = core.handle(Event::TagAbsent, &library);

    // Then
    assert!(has(
        &start,
        Action::Play {
            tag: TAG,
            from: Position::Exact { page: 1 }
        }
    ));
    assert!(louder.iter().any(|a| matches!(a, Action::SetVolume { .. })));
    assert!(has(&slap, Action::NextTrack));
    assert!(lift
        .iter()
        .any(|a| matches!(a, Action::SavePosition { .. })));
    assert!(has(&lift, Action::Pause));
}

#[test]
fn an_unknown_figure_is_fetched_then_played() {
    // Given
    let mut core = Core::new(CoreConfig::default());
    let empty = Library {
        available: false,
        resume: Position::default(),
    };
    let downloaded = Library {
        available: true,
        resume: Position::Exact { page: 1 },
    };

    // When: the figure goes on an empty card, and its download finishes
    let placed = core.handle(Event::TagPresent(TAG), &empty);
    let ready = core.handle(Event::ContentReady(TAG), &downloaded);

    // Then
    assert!(has(&placed, Action::RequestContent(TAG)));
    assert!(has(&placed, Action::SetLed(LedState::Fetching)));
    assert!(has(
        &ready,
        Action::Play {
            tag: TAG,
            from: Position::Exact { page: 1 }
        }
    ));
}

#[test]
fn an_exhausted_pack_powers_the_box_off_mid_story() {
    // Given: a story playing
    let mut core = Core::new(CoreConfig::default());
    let library = Library {
        available: true,
        resume: Position::Exact { page: 1 },
    };
    core.handle(Event::TagPresent(TAG), &library);

    // When: a pack judged below stock's critical 3,601 mV
    let judged = core.handle(Event::Battery(3_590), &library);

    // Then
    assert!(has(&judged, Action::PowerOff(PowerOffReason::PackEmpty)));
}

/// A figure whose story is on the card: it plays at once, without asking the
/// server, as on stock. teddyCloud's freshness check marks a changed story
/// beforehand.
#[test]
fn a_cached_story_plays_as_soon_as_its_figure_goes_on() {
    // Given
    let mut core = Core::new(CoreConfig::default());
    let cached = Library {
        available: true,
        resume: Position::Exact { page: 412 },
    };

    // When
    let placed = core.handle(Event::TagPresent(TAG), &cached);

    // Then
    assert!(has(
        &placed,
        Action::Play {
            tag: TAG,
            from: Position::Exact { page: 412 }
        }
    ));
}
