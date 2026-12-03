//! Chooses what the single RGB LED shows.
//!
//! One LED has to show playback, network and battery state, so the order of
//! the checks below is a priority: show the state that most needs attention.

use crate::{BatteryLevel, LedState};
use teddiebox_board::Colour;
pub use teddiebox_config::LedBrightness;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackKind {
    Idle,
    Playing,
    Paused,
    Fetching,
    Failed,
}

/// `offline` is stock's offline mode: its colour replaces the steady ones,
/// as stock's light blue replaces its green.
pub fn led_for(
    playback: PlaybackKind,
    battery: BatteryLevel,
    charging: bool,
    offline: bool,
) -> LedState {
    // A failure comes first, even while charging: it is the only state that
    // will not fix itself.
    if playback == PlaybackKind::Failed {
        return LedState::Error;
    }
    // A nearly empty battery comes before playback, unless it is already
    // charging.
    if battery == BatteryLevel::Critical && !charging {
        return LedState::BatteryCritical;
    }
    // Before a low battery, because during a download the box is silent and
    // looks idle; the LED is the only sign that something is happening.
    if playback == PlaybackKind::Fetching {
        return LedState::Fetching;
    }
    if battery == BatteryLevel::Low && !charging {
        return LedState::BatteryLow;
    }
    match playback {
        // Handled above; listed here so the match is complete.
        PlaybackKind::Failed | PlaybackKind::Fetching => LedState::Error,
        PlaybackKind::Playing | PlaybackKind::Paused | PlaybackKind::Idle if offline => {
            LedState::Offline
        }
        PlaybackKind::Playing => LedState::Playing,
        // Charging is shown only when the box has nothing else to show.
        PlaybackKind::Paused | PlaybackKind::Idle if charging => LedState::Charging,
        PlaybackKind::Paused | PlaybackKind::Idle => LedState::Ready,
    }
}

/// The colour that stands for a state.
///
/// [`led_for`] decides *which* state to show; this decides what it looks
/// like. Both live here rather than in the firmware so they can be tested on
/// the host.
pub const fn colour_for(state: LedState) -> Colour {
    match state {
        // Standby, and while the box is switching off.
        LedState::Off => Colour::Off,
        // The box is working normally.
        LedState::Booting | LedState::Ready | LedState::Playing => Colour::Green,
        LedState::Fetching => Colour::Blue,
        LedState::Charging => Colour::Cyan,
        LedState::BatteryLow => Colour::Orange,
        // The same red as a fault: either way, the box cannot play.
        LedState::BatteryCritical | LedState::Error => Colour::Red,
        LedState::Setup => Colour::Magenta,
        LedState::Offline => Colour::White,
    }
}

/// The LED fully lit, out of 255.
pub const FULL_BRIGHTNESS: u8 = 255;

/// How long a steady state shows at full brightness, then how long it takes to
/// fade to the setting, as stock does.
const FULL_FOR_MS: u32 = 3_000;
const FADE_MS: u32 = 2_000;

/// How bright the LED is, out of 255, `since_ms` after it began showing
/// `state`.
///
/// Only the steady states settle at `setting`, as stock's status patterns do;
/// warnings stay fully lit, so the setting never hides one.
pub fn brightness(state: LedState, setting: LedBrightness, since_ms: u32) -> u8 {
    let steady = matches!(
        state,
        LedState::Ready | LedState::Playing | LedState::Charging | LedState::Offline
    );
    if !steady || since_ms < FULL_FOR_MS {
        return FULL_BRIGHTNESS;
    }
    // Stock dims each channel to 13/128 of full.
    let settled = match setting {
        LedBrightness::On => FULL_BRIGHTNESS,
        LedBrightness::Dimmed => (u32::from(FULL_BRIGHTNESS) * 13 / 128) as u8,
        LedBrightness::Off => 0,
    };
    let faded = (since_ms - FULL_FOR_MS).min(FADE_MS);
    let drop = u32::from(FULL_BRIGHTNESS - settled) * faded / FADE_MS;
    FULL_BRIGHTNESS - drop as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use teddiebox_board::Colour;

    /// As stock does: a new steady state shows at full
    /// brightness for three seconds, whatever the setting.
    #[test]
    fn a_new_steady_state_shows_at_full_brightness_for_three_seconds() {
        // Given
        let (state, setting) = (LedState::Playing, LedBrightness::Off);

        // When
        let levels = [0, 2_999].map(|since| brightness(state, setting, since));

        // Then
        assert_eq!(levels, [255, 255]);
    }

    #[test]
    fn then_it_fades_over_two_seconds() {
        // Given
        let (state, setting) = (LedState::Ready, LedBrightness::Off);

        // When
        let halfway = brightness(state, setting, 4_000);

        // Then
        assert_eq!(halfway, 128);
    }

    /// Stock's settings: full, 13/128 of full, or dark.
    #[test]
    fn it_settles_at_the_setting() {
        // Given
        let settings = [LedBrightness::On, LedBrightness::Dimmed, LedBrightness::Off];

        // When
        let settled = settings.map(|setting| brightness(LedState::Charging, setting, 5_000));

        // Then
        assert_eq!(settled, [255, 25, 0]);
    }

    /// Like stock's warning patterns, warnings are never dimmed.
    #[test]
    fn a_warning_stays_at_full_brightness() {
        // Given
        let warnings = [
            LedState::Booting,
            LedState::Fetching,
            LedState::BatteryLow,
            LedState::BatteryCritical,
            LedState::Error,
            LedState::Setup,
        ];

        // When
        let levels = warnings.map(|state| brightness(state, LedBrightness::Off, 60_000));

        // Then
        assert_eq!(levels, [255; 6]);
    }

    #[test]
    fn each_state_shows_the_colour_it_was_given() {
        // Given
        let states = LedState::ALL;

        // When
        let shown = states.map(|state| (state, colour_for(state)));

        // Then
        assert_eq!(
            shown,
            [
                (LedState::Off, Colour::Off),
                (LedState::Booting, Colour::Green),
                (LedState::Ready, Colour::Green),
                (LedState::Playing, Colour::Green),
                (LedState::Fetching, Colour::Blue),
                (LedState::Charging, Colour::Cyan),
                (LedState::BatteryLow, Colour::Orange),
                (LedState::BatteryCritical, Colour::Red),
                (LedState::Error, Colour::Red),
                (LedState::Setup, Colour::Magenta),
                (LedState::Offline, Colour::White),
            ]
        );
    }

    /// The state reaches the LED task as one atomic byte, so every state must
    /// survive the round trip.
    #[test]
    fn every_state_survives_the_trip_through_an_atomic() {
        // Given
        let states = LedState::ALL;

        // When
        let round_tripped = states.map(|state| LedState::from_code(state.code()));

        // Then
        assert_eq!(round_tripped, states.map(Some));
    }

    /// A byte that is not a state must not be mistaken for one.
    #[test]
    fn a_byte_that_names_no_state_is_refused() {
        // Given
        let not_a_state = 200;

        // When
        let state = LedState::from_code(not_a_state);

        // Then
        assert_eq!(state, None);
    }

    /// The battery goes flat quickly at the end, so the warning must show even
    /// while a story plays.
    #[test]
    fn a_low_pack_warns_in_orange_while_a_story_plays() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Playing, BatteryLevel::Low, false);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::BatteryLow);
    }

    /// During a download the box is silent and looks idle, so the download is
    /// shown instead of a low battery.
    #[test]
    fn fetching_outranks_a_low_pack() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Fetching, BatteryLevel::Low, false);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Fetching);
    }

    /// Charging must not hide other states; a box that is always on its
    /// charger would otherwise never show anything else.
    #[test]
    fn charging_does_not_hide_a_download() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Fetching, BatteryLevel::Ok, true);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Fetching);
    }

    #[test]
    fn charging_does_not_hide_a_failure() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Failed, BatteryLevel::Ok, true);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Error);
    }

    /// Charging shows when the box is idle and plugged in.
    #[test]
    fn charging_shows_when_there_is_nothing_else_to_show() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Idle, BatteryLevel::Ok, true);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Charging);
    }

    #[test]
    fn playing_on_a_healthy_pack_shows_playing() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Playing, BatteryLevel::Ok, false);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Playing);
    }

    #[test]
    fn idle_on_a_healthy_pack_shows_ready() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Idle, BatteryLevel::Ok, false);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Ready);
    }

    #[test]
    fn fetching_outranks_ready() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Fetching, BatteryLevel::Ok, false);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Fetching);
    }

    #[test]
    fn a_failure_outranks_playback_state() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Failed, BatteryLevel::Ok, false);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Error);
    }

    /// A nearly empty battery is shown instead of playback, so somebody reaches
    /// for the charger.
    #[test]
    fn a_critical_pack_outranks_playback() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Playing, BatteryLevel::Critical, false);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::BatteryCritical);
    }

    /// Nearly empty but charging: show charging, since the problem is being
    /// fixed.
    #[test]
    fn charging_answers_an_empty_pack() {
        // Given
        let (playback, battery, charging) = (PlaybackKind::Idle, BatteryLevel::Critical, true);

        // When
        let state = led_for(playback, battery, charging, false);

        // Then
        assert_eq!(state, LedState::Charging);
    }

    /// Stock's offline status colour replaces its green (`led_task`,
    /// patterns 0x27 and 0x28).
    #[test]
    fn offline_mode_shows_in_place_of_the_steady_colours() {
        // Given
        let steady = [
            (PlaybackKind::Idle, false),
            (PlaybackKind::Paused, true),
            (PlaybackKind::Playing, false),
        ];

        // When
        let states =
            steady.map(|(playback, charging)| led_for(playback, BatteryLevel::Ok, charging, true));

        // Then
        assert_eq!(states, [LedState::Offline; 3]);
    }

    #[test]
    fn offline_mode_does_not_hide_a_warning() {
        // Given
        let warnings = [
            (PlaybackKind::Failed, BatteryLevel::Ok),
            (PlaybackKind::Playing, BatteryLevel::Low),
            (PlaybackKind::Idle, BatteryLevel::Critical),
        ];

        // When
        let states = warnings.map(|(playback, battery)| led_for(playback, battery, false, true));

        // Then
        assert_eq!(
            states,
            [
                LedState::Error,
                LedState::BatteryLow,
                LedState::BatteryCritical
            ]
        );
    }

    #[test]
    fn setup_has_a_colour_of_its_own() {
        // Given
        let setup = colour_for(LedState::Setup);

        // When
        let others = LedState::ALL.map(|state| (state, colour_for(state)));

        // Then
        for (other, colour) in others {
            if other != LedState::Setup {
                assert_ne!(setup, colour, "setup must not be mistakable for {other:?}");
            }
        }
    }
}
