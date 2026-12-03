//! The battery, measured and judged as stock firmware does.
//!
//! Three NiMH cells with no protection circuit, so the box itself must stop
//! discharging them. Stock reads the pack slowly and pessimistically: a
//! calibrated ADC reading every two seconds, averaged over sixteen, and every
//! two minutes the highest average is judged. The highest, because a story's
//! current pulls the voltage down while it plays, and the box should be judged
//! by what the cells hold, not by the moment it was asked.
//!
//! **The method and the thresholds are one pair.** Stock's thresholds are in
//! the millivolts its own calibration gives; with another calibration they
//! would be wrong.

/// Calibrated readings averaged into one pack voltage: stock's
/// sixteen.
pub const AVERAGED: usize = 16;

/// Samples between two judgements: stock's 60, one every two seconds, so
/// two minutes.
pub const SAMPLES_PER_CHECK: u8 = 60;

/// The battery divider, in thousandths: stock's ×4.032.
const DIVIDER_PER_MILLE: u32 = 4_032;

/// The pack voltage one calibrated reading of the battery pin gives.
pub const fn pack_mv(adc_mv: u16) -> u32 {
    adc_mv as u32 * DIVIDER_PER_MILLE / 1_000
}

/// Turns the battery pin's readings into the pack voltage to judge, on
/// stock firmware's schedule.
#[derive(Debug, Clone)]
pub struct BatterySampler {
    readings: [u16; AVERAGED],
    next: usize,
    /// Set once [`AVERAGED`] readings are in; until then there is no
    /// average.
    filled: bool,
    samples: u8,
    /// The highest average since the last judgement, or zero for none.
    highest: u32,
    on_charger: bool,
}

impl Default for BatterySampler {
    fn default() -> Self {
        Self::new()
    }
}

impl BatterySampler {
    pub const fn new() -> Self {
        Self {
            readings: [0; AVERAGED],
            next: 0,
            filled: false,
            samples: 0,
            highest: 0,
            on_charger: false,
        }
    }

    /// Takes one sample, every two seconds: the calibrated millivolts at the
    /// battery pin, and whether the charger is plugged in.
    ///
    /// Every [`SAMPLES_PER_CHECK`]th sample returns the pack voltage to
    /// judge. Off the charger, that is the highest average since the last
    /// one, and `None` while sixteen readings are not yet in. On the charger,
    /// it is this reading alone, and plugging in starts the average afresh.
    /// The first sample after the charger comes out also returns this reading
    /// alone.
    pub fn sample(&mut self, adc_mv: u16, charging: bool) -> Option<u32> {
        self.samples += 1;
        let due = self.samples >= SAMPLES_PER_CHECK;
        if due {
            self.samples = 0;
        }

        if charging {
            if !self.on_charger {
                self.on_charger = true;
                self.forget();
            }
            return due.then(|| pack_mv(adc_mv));
        }
        let unplugged = self.on_charger;
        self.on_charger = false;

        if let Some(average) = self.average(adc_mv) {
            self.highest = self.highest.max(average);
        }
        // Stock judges a single reading as soon as the charger comes
        // out.
        if unplugged {
            return Some(pack_mv(adc_mv));
        }
        if !due {
            return None;
        }
        let judged = (self.highest != 0).then_some(self.highest);
        self.highest = 0;
        judged
    }

    /// Adds a reading and returns the pack voltage of the last
    /// [`AVERAGED`].
    fn average(&mut self, adc_mv: u16) -> Option<u32> {
        self.readings[self.next] = adc_mv;
        self.next = (self.next + 1) % AVERAGED;
        if self.next == 0 {
            self.filled = true;
        }
        if !self.filled {
            return None;
        }
        let sum: u32 = self.readings.iter().map(|&r| u32::from(r)).sum();
        Some(sum / AVERAGED as u32 * DIVIDER_PER_MILLE / 1_000)
    }

    fn forget(&mut self) {
        self.readings = [0; AVERAGED];
        self.next = 0;
        self.filled = false;
        self.highest = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BatteryLevel {
    Critical,
    Low,
    Ok,
}

/// Where the levels change, in the pack millivolts [`BatterySampler`] gives.
#[derive(Debug, Clone, Copy)]
pub struct BatteryConfig {
    /// Below this, off the charger, the battery is critical and the box
    /// powers off.
    pub critical_below_mv: u32,
    /// Below this, off the charger, the battery is low.
    pub low_below_mv: u32,
    /// At or above this, a low battery is no longer low.
    pub recovered_from_mv: u32,
}

impl Default for BatteryConfig {
    /// Stock firmware's constants:
    /// 0xe11, 0xe56 and 0xe75.
    fn default() -> Self {
        Self {
            critical_below_mv: 3_601,
            low_below_mv: 3_670,
            recovered_from_mv: 3_701,
        }
    }
}

/// Judges each pack voltage [`BatterySampler`] gives, as stock firmware does
///.
#[derive(Debug, Clone, Copy)]
pub struct BatteryModel {
    config: BatteryConfig,
    /// Set when the battery falls low; cleared only once it recovers, so a
    /// battery near the threshold warns once.
    low: bool,
    /// Set when the battery falls critical. Never cleared: a battery whose
    /// voltage recovers once the load is removed is still empty.
    critical: bool,
}

impl BatteryModel {
    pub fn new(config: BatteryConfig) -> Self {
        Self {
            config,
            low: false,
            critical: false,
        }
    }

    pub fn level(&self) -> BatteryLevel {
        if self.critical {
            BatteryLevel::Critical
        } else if self.low {
            BatteryLevel::Low
        } else {
            BatteryLevel::Ok
        }
    }

    /// True once the battery has fallen critical. Never clears.
    pub fn must_shut_down(&self) -> bool {
        self.critical
    }

    /// The charger was plugged in: a low battery is no longer low, as stock
    /// firmware has it, so the next fall warns again. A critical battery
    /// stays critical.
    pub fn note_plugged_in(&mut self) {
        self.low = false;
    }

    /// Judges a pack voltage. Returns the new level only when it changed.
    ///
    /// A battery on the charger is never judged low or critical: charging
    /// raises the voltage, and the box is not running on the cells alone.
    pub fn judge(&mut self, pack_mv: u32, charging: bool) -> Option<BatteryLevel> {
        if self.critical {
            return None;
        }
        if pack_mv < self.config.critical_below_mv && !charging {
            self.critical = true;
            return Some(BatteryLevel::Critical);
        }
        if !self.low {
            if pack_mv < self.config.low_below_mv && !charging {
                self.low = true;
                return Some(BatteryLevel::Low);
            }
            return None;
        }
        if pack_mv >= self.config.recovered_from_mv {
            self.low = false;
            return Some(BatteryLevel::Ok);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `n` samples of the same reading and returns what the last one
    /// returned.
    fn samples(sampler: &mut BatterySampler, adc_mv: u16, charging: bool, n: u8) -> Option<u32> {
        let mut last = None;
        for _ in 0..n {
            last = sampler.sample(adc_mv, charging);
        }
        last
    }

    /// Stock's divider: ×4.032.
    #[test]
    fn a_reading_is_scaled_by_stocks_divider() {
        // Given
        let adc_mv = 1_000;

        // When
        let pack = pack_mv(adc_mv);

        // Then
        assert_eq!(pack, 4_032);
    }

    #[test]
    fn a_pack_voltage_is_judged_every_sixtieth_sample() {
        // Given
        let mut sampler = BatterySampler::new();

        // When
        let before = samples(&mut sampler, 900, false, 59);
        let at = sampler.sample(900, false);

        // Then
        assert_eq!((before, at), (None, Some(3_628)));
    }

    /// The highest, so a story playing at the moment of the check does not
    /// make the battery look emptier than it is.
    #[test]
    fn the_highest_average_since_the_last_judgement_is_judged() {
        // Given: sixteen readings at 900 mV, then the rest lower
        let mut sampler = BatterySampler::new();
        samples(&mut sampler, 900, false, 16);

        // When
        let judged = samples(&mut sampler, 880, false, 44);

        // Then
        assert_eq!(judged, Some(3_628));
    }

    /// One wild reading moves the average by a sixteenth of its error.
    #[test]
    fn the_average_is_over_the_last_sixteen_readings() {
        // Given: fifteen readings at 900 mV and one at 1,060 mV
        let mut sampler = BatterySampler::new();
        samples(&mut sampler, 900, false, 15);
        sampler.sample(1_060, false);

        // When
        let judged = samples(&mut sampler, 900, false, 44);

        // Then: the highest average, 910 mV at the pin
        assert_eq!(judged, Some(3_669));
    }

    /// The charger starts the average afresh; the reading judged as it comes
    /// out is not an average.
    #[test]
    fn nothing_is_judged_before_sixteen_readings_are_in() {
        // Given: the charger pulled, with two samples left before a check
        let mut sampler = BatterySampler::new();
        samples(&mut sampler, 1_000, true, 57);
        sampler.sample(900, false);

        // When
        let judged = samples(&mut sampler, 900, false, 2);

        // Then
        assert_eq!(judged, None);
    }

    /// Stock reads the pin once on the charger, without averaging.
    #[test]
    fn on_the_charger_the_reading_itself_is_judged() {
        // Given
        let mut sampler = BatterySampler::new();
        samples(&mut sampler, 900, true, 59);

        // When
        let judged = sampler.sample(1_000, true);

        // Then
        assert_eq!(judged, Some(4_032));
    }

    /// A pack charged since the last average would otherwise be judged by
    /// readings from before it was plugged in.
    #[test]
    fn plugging_in_starts_the_average_afresh() {
        // Given: an average at 1,000 mV, then the charger for one sample
        let mut sampler = BatterySampler::new();
        samples(&mut sampler, 1_000, false, 16);
        sampler.sample(1_000, true);

        // When: off the charger again, at 900 mV
        let judged = samples(&mut sampler, 900, false, 43);

        // Then
        assert_eq!(judged, Some(3_628));
    }

    /// Stock judges a single reading as soon as the charger comes
    /// out.
    #[test]
    fn unplugging_judges_a_single_reading_at_once() {
        // Given
        let mut sampler = BatterySampler::new();
        samples(&mut sampler, 1_000, true, 5);

        // When
        let judged = sampler.sample(900, false);

        // Then
        assert_eq!(judged, Some(3_628));
    }

    fn model() -> BatteryModel {
        BatteryModel::new(BatteryConfig::default())
    }

    /// Stock's thresholds.
    #[test]
    fn below_3601_mv_the_battery_is_critical() {
        // Given
        let (mut at, mut below) = (model(), model());

        // When
        let judged = (at.judge(3_601, false), below.judge(3_600, false));

        // Then
        assert_eq!(
            judged,
            (Some(BatteryLevel::Low), Some(BatteryLevel::Critical))
        );
        assert!(below.must_shut_down());
    }

    #[test]
    fn below_3670_mv_the_battery_is_low() {
        // Given
        let (mut at, mut below) = (model(), model());

        // When
        let judged = (at.judge(3_670, false), below.judge(3_669, false));

        // Then
        assert_eq!(judged, (None, Some(BatteryLevel::Low)));
    }

    #[test]
    fn a_low_battery_is_reported_once() {
        // Given
        let mut m = model();
        m.judge(3_650, false);

        // When
        let again = m.judge(3_640, false);

        // Then
        assert_eq!(again, None);
        assert_eq!(m.level(), BatteryLevel::Low);
    }

    #[test]
    fn a_low_battery_recovers_at_3701_mv() {
        // Given
        let mut m = model();
        m.judge(3_650, false);

        // When
        let judged = [m.judge(3_700, false), m.judge(3_701, false)];

        // Then
        assert_eq!(judged, [None, Some(BatteryLevel::Ok)]);
    }

    #[test]
    fn a_low_battery_can_still_fall_critical() {
        // Given
        let mut m = model();
        m.judge(3_650, false);

        // When
        let judged = m.judge(3_590, false);

        // Then
        assert_eq!(judged, Some(BatteryLevel::Critical));
    }

    #[test]
    fn a_battery_on_the_charger_is_never_low_or_critical() {
        // Given
        let mut m = model();

        // When
        let judged = [m.judge(3_590, true), m.judge(3_650, true)];

        // Then
        assert_eq!(judged, [None, None]);
        assert_eq!(m.level(), BatteryLevel::Ok);
    }

    /// Stock clears it, so the next fall warns again.
    #[test]
    fn plugging_in_clears_a_low_battery() {
        // Given
        let mut m = model();
        m.judge(3_650, false);

        // When
        m.note_plugged_in();

        // Then
        assert_eq!(m.level(), BatteryLevel::Ok);
        assert_eq!(m.judge(3_650, false), Some(BatteryLevel::Low));
    }

    #[test]
    fn plugging_in_does_not_clear_a_critical_battery() {
        // Given
        let mut m = model();
        m.judge(3_590, false);

        // When
        m.note_plugged_in();

        // Then
        assert!(m.must_shut_down());
    }

    /// A battery whose voltage recovers once the load is removed is still
    /// empty.
    #[test]
    fn a_critical_battery_stays_critical() {
        // Given
        let mut m = model();
        m.judge(3_590, false);

        // When
        let judged = m.judge(3_800, false);

        // Then
        assert_eq!(judged, None);
        assert!(m.must_shut_down());
    }
}
