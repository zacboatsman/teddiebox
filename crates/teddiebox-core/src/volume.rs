//! Volume steps with a parental limit, on stock's scale.
//!
//! The steps, their levels and the start step are stock firmware v5.237.0's:
//! one sixteen-entry table per output, and both outputs start on step 8.

use crate::{Output, Volume, MAX_VOLUME};

/// The step a box starts on, on both outputs.
pub const START: Volume = Volume(8);

/// The level, in whole dB, that one volume step asks of the codec's DAC.
///
/// The codec's analog stages add their own gain on top (see
/// `tlv320dac3100::INIT_ANALOG`), as on a stock box.
///
/// A step above [`MAX_VOLUME`] gets the loudest step. [`Volume`] has a public
/// field, so the type cannot prevent such a value, and the loudest step is
/// the only safe answer.
pub const fn db_for(output: Output, volume: Volume) -> i8 {
    const STEPS: usize = MAX_VOLUME as usize + 1;
    const SPEAKER: [i8; STEPS] = [
        -40, -37, -34, -31, -28, -25, -22, -18, -15, -12, -9, -6, -3, 0, 3, 5,
    ];
    const HEADPHONES: [i8; STEPS] = [
        -40, -36, -32, -28, -26, -24, -22, -20, -18, -16, -14, -12, -10, -8, -6, -4,
    ];
    // `Ord::min` is not const, and the firmware calls this in a `const` to get
    // the codec's start-up level.
    let step = if volume.0 > MAX_VOLUME {
        MAX_VOLUME
    } else {
        volume.0
    };
    match output {
        Output::Speaker => SPEAKER[step as usize],
        Output::Headphones => HEADPHONES[step as usize],
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VolumeModel {
    current: u8,
    limit: u8,
}

impl VolumeModel {
    /// `limit` is clamped to `0..=MAX_VOLUME`. Starts at [`START`], or at the
    /// limit if that is lower.
    pub fn new(limit: u8) -> Self {
        let limit = limit.min(MAX_VOLUME);
        Self {
            current: START.0.min(limit),
            limit,
        }
    }

    pub fn current(&self) -> Volume {
        Volume(self.current)
    }

    pub fn limit(&self) -> u8 {
        self.limit
    }

    /// Returns the new volume, or `None` if already at the ceiling.
    pub fn up(&mut self) -> Option<Volume> {
        if self.current >= self.limit {
            return None;
        }
        self.current += 1;
        Some(Volume(self.current))
    }

    /// Returns the new volume, or `None` if already at the quietest step.
    pub fn down(&mut self) -> Option<Volume> {
        if self.current == 0 {
            return None;
        }
        self.current -= 1;
        Some(Volume(self.current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stock's speaker table.
    #[test]
    fn the_speaker_steps_are_stocks() {
        // Given
        let steps: [Volume; 16] = core::array::from_fn(|i| Volume(i as u8));

        // When
        let levels = steps.map(|step| db_for(Output::Speaker, step));

        // Then
        assert_eq!(
            levels,
            [-40, -37, -34, -31, -28, -25, -22, -18, -15, -12, -9, -6, -3, 0, 3, 5]
        );
    }

    /// Stock's headphone table.
    #[test]
    fn the_headphone_steps_are_stocks() {
        // Given
        let steps: [Volume; 16] = core::array::from_fn(|i| Volume(i as u8));

        // When
        let levels = steps.map(|step| db_for(Output::Headphones, step));

        // Then
        assert_eq!(
            levels,
            [-40, -36, -32, -28, -26, -24, -22, -20, -18, -16, -14, -12, -10, -8, -6, -4]
        );
    }

    /// `Volume` has a public field, so a caller can pass a step that does not
    /// exist. The loudest step is the only safe answer.
    #[test]
    fn a_step_above_the_maximum_is_answered_with_the_ceiling() {
        // Given
        let too_loud = [Volume(MAX_VOLUME + 1), Volume(255)];

        // When
        let levels = too_loud.map(|step| {
            (
                db_for(Output::Speaker, step),
                db_for(Output::Headphones, step),
            )
        });

        // Then
        assert_eq!(levels, [(5, -4), (5, -4)]);
    }

    /// The firmware powers the codec up at this step's level, computed at
    /// compile time, so it must match the reducer's start-up step.
    #[test]
    fn a_box_with_no_parental_limit_starts_on_step_eight() {
        // Given
        let no_limit = MAX_VOLUME;

        // When
        let model = VolumeModel::new(no_limit);

        // Then
        assert_eq!(model.current(), Volume(8));
    }

    #[test]
    fn a_box_limited_below_the_start_step_starts_at_its_limit() {
        // Given
        let limit = 6;

        // When
        let model = VolumeModel::new(limit);

        // Then
        assert_eq!(model.current(), Volume(6));
    }

    #[test]
    fn stepping_up_increases_by_one() {
        // Given
        let mut v = VolumeModel::new(MAX_VOLUME);

        // When
        let stepped = v.up();

        // Then
        assert_eq!(stepped, Some(Volume(9)));
        assert_eq!(v.current(), Volume(9));
    }

    #[test]
    fn stepping_up_stops_at_the_parental_limit() {
        // Given
        let mut v = VolumeModel::new(9);
        v.up();
        assert_eq!(v.current(), Volume(9));

        // When
        let stepped = v.up();

        // Then
        assert_eq!(stepped, None, "at the ceiling, nothing changes");
        assert_eq!(v.current(), Volume(9));
    }

    #[test]
    fn stepping_down_decreases_by_one() {
        // Given
        let mut v = VolumeModel::new(MAX_VOLUME);

        // When
        let stepped = v.down();

        // Then
        assert_eq!(stepped, Some(Volume(7)));
        assert_eq!(v.current(), Volume(7));
    }

    #[test]
    fn stepping_down_stops_at_the_quietest_step() {
        // Given
        let mut v = VolumeModel::new(0);
        assert_eq!(v.current(), Volume(0));

        // When
        let stepped = v.down();

        // Then
        assert_eq!(stepped, None);
    }

    #[test]
    fn a_limit_above_the_maximum_is_clamped() {
        // Given
        let too_high = 250;

        // When
        let model = VolumeModel::new(too_high);

        // Then
        assert_eq!(model.limit(), MAX_VOLUME);
    }
}
