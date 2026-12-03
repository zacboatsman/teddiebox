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

/// A parental volume limit, in the levels the cloud and stock's settings use:
/// 0 to 3, allowing steps up to 6, 9, 12 or 15.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeLimit(u8);

impl VolumeLimit {
    /// Every step allowed.
    pub const NONE: Self = Self(3);

    /// `None` for a level that does not exist.
    pub const fn from_level(level: u8) -> Option<Self> {
        if level <= Self::NONE.0 {
            Some(Self(level))
        } else {
            None
        }
    }

    /// The loudest step it allows.
    pub const fn loudest(self) -> Volume {
        const LOUDEST: [u8; 4] = [6, 9, 12, MAX_VOLUME];
        Volume(LOUDEST[self.0 as usize])
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VolumeModel {
    current: u8,
    limit: u8,
}

impl VolumeModel {
    /// Starts at [`START`], or at the limit if that is lower.
    pub fn new(limit: VolumeLimit) -> Self {
        let limit = limit.loudest().0;
        Self {
            current: START.0.min(limit),
            limit,
        }
    }

    pub fn current(&self) -> Volume {
        Volume(self.current)
    }

    /// Changes the limit, and turns the volume down to it if it is above.
    ///
    /// Returns the new volume if it changed. A higher limit never raises the
    /// volume.
    pub fn set_limit(&mut self, limit: VolumeLimit) -> Option<Volume> {
        self.limit = limit.loudest().0;
        if self.current <= self.limit {
            return None;
        }
        self.current = self.limit;
        Some(Volume(self.current))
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
        let no_limit = VolumeLimit::NONE;

        // When
        let model = VolumeModel::new(no_limit);

        // Then
        assert_eq!(model.current(), Volume(8));
    }

    #[test]
    fn a_box_limited_below_the_start_step_starts_at_its_limit() {
        // Given
        let limit = VolumeLimit::from_level(0).unwrap();

        // When
        let model = VolumeModel::new(limit);

        // Then
        assert_eq!(model.current(), Volume(6));
    }

    #[test]
    fn stepping_up_increases_by_one() {
        // Given
        let mut v = VolumeModel::new(VolumeLimit::NONE);

        // When
        let stepped = v.up();

        // Then
        assert_eq!(stepped, Some(Volume(9)));
        assert_eq!(v.current(), Volume(9));
    }

    #[test]
    fn stepping_up_stops_at_the_parental_limit() {
        // Given
        let mut v = VolumeModel::new(VolumeLimit::from_level(1).unwrap());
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
        let mut v = VolumeModel::new(VolumeLimit::NONE);

        // When
        let stepped = v.down();

        // Then
        assert_eq!(stepped, Some(Volume(7)));
        assert_eq!(v.current(), Volume(7));
    }

    #[test]
    fn stepping_down_stops_at_the_quietest_step() {
        // Given
        let mut v = VolumeModel::new(VolumeLimit::from_level(0).unwrap());
        while v.down().is_some() {}
        assert_eq!(v.current(), Volume(0));

        // When
        let stepped = v.down();

        // Then
        assert_eq!(stepped, None);
    }

    /// Stock's levels.
    #[test]
    fn the_four_limit_levels_allow_steps_up_to_6_9_12_and_15() {
        // Given
        let levels = [0, 1, 2, 3];

        // When
        let loudest = levels.map(|level| VolumeLimit::from_level(level).map(VolumeLimit::loudest));

        // Then
        assert_eq!(
            loudest,
            [
                Some(Volume(6)),
                Some(Volume(9)),
                Some(Volume(12)),
                Some(Volume(15))
            ]
        );
    }

    #[test]
    fn there_is_no_fifth_limit_level() {
        // Given
        let level = 4;

        // When
        let limit = VolumeLimit::from_level(level);

        // Then
        assert_eq!(limit, None);
    }

    #[test]
    fn a_lower_limit_turns_the_volume_down_to_it_at_once() {
        // Given
        let mut v = VolumeModel::new(VolumeLimit::NONE);
        assert_eq!(v.current(), Volume(8));

        // When
        let changed = v.set_limit(VolumeLimit::from_level(0).unwrap());

        // Then
        assert_eq!(changed, Some(Volume(6)));
        assert_eq!(v.current(), Volume(6));
    }

    #[test]
    fn a_higher_limit_leaves_the_volume_where_it_is() {
        // Given
        let mut v = VolumeModel::new(VolumeLimit::from_level(0).unwrap());

        // When
        let changed = v.set_limit(VolumeLimit::NONE);

        // Then
        assert_eq!(changed, None);
        assert_eq!(v.current(), Volume(6));
    }
}
