//! Battery and charger sensing: the pins, the charger's reading, and whether
//! the box may start on the battery it has.
//!
//! The battery is read through the ADC's own calibration and judged in
//! [`crate::battery`]. The charger is only told present or absent here.

/// Battery sense, ADC1 channel 8, as stock firmware reads it.
pub const BATTERY_PIN: u8 = 9;
/// Charger sense, divided by two.
pub const CHARGER_PIN: u8 = 8;

const CHARGER_DIVIDER: u32 = 2;

/// Full scale of a 12-bit conversion.
pub const ADC_MAX: u16 = 4095;

/// Millivolts at full scale on the charger channel, for printing only.
///
/// **Measured, not from the datasheet**, on the battery channel at the
/// attenuation the charger channel still uses: a multimeter read 3.82 V
/// across the battery while the ADC reported 3111, which with its ÷4 divider
/// gives 1257 mV at full scale.
const FULL_SCALE_MV: u32 = 1257;

/// Charger input voltage in millivolts, approximately.
pub const fn charger_mv(raw: u16) -> u32 {
    let raw = if raw > ADC_MAX { ADC_MAX } else { raw };
    (raw as u32 * FULL_SCALE_MV * CHARGER_DIVIDER) / ADC_MAX as u32
}

/// Whether the charger is plugged in.
///
/// The channel is not calibrated, so this is a raw threshold between two
/// observed readings: about 1,950 with nothing connected, and full scale with
/// a charger connected.
pub const fn charger_present(raw: u16) -> bool {
    raw > 3_000
}

/// The word that, in memory kept through deep sleep, says the box last
/// powered off because its battery fell critical. An exact word, because
/// that memory holds whatever it held after a power-on, and a stray value
/// must not keep the box from starting.
pub const PACK_EMPTY_LATCHED: u32 = 0x5041_434B;

/// Whether the box may start, as stock firmware decides at boot.
///
/// `woken` is a wake from deep sleep, and `latched` that the box last powered
/// off because the battery fell critical. `pack_empty` is that the pack reads
/// below the critical threshold now.
///
/// The first wake after a critical shutdown is refused unless the charger is
/// plugged in, whatever the pack reads: a rested pack reads higher than it
/// holds. Any boot on a pack below the threshold is refused. The caller
/// clears the latch on every boot, as stock does, so only that one wake is
/// refused for it.
pub const fn may_start(woken: bool, latched: bool, charging: bool, pack_empty: bool) -> bool {
    let refused_once = woken && latched && !charging;
    !(refused_once || pack_empty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_wake_after_a_critical_shutdown_is_refused_off_the_charger() {
        // Given: a pack that reads fine after resting
        let (woken, latched, charging, pack_empty) = (true, true, false, false);

        // When
        let starts = may_start(woken, latched, charging, pack_empty);

        // Then
        assert!(!starts);
    }

    #[test]
    fn the_first_wake_after_a_critical_shutdown_starts_on_the_charger() {
        // Given
        let (woken, latched, charging, pack_empty) = (true, true, true, false);

        // When
        let starts = may_start(woken, latched, charging, pack_empty);

        // Then
        assert!(starts);
    }

    /// Stock resets its settings on a cold boot, the latch with them.
    #[test]
    fn a_cold_boot_ignores_the_latch() {
        // Given
        let (woken, latched, charging, pack_empty) = (false, true, false, false);

        // When
        let starts = may_start(woken, latched, charging, pack_empty);

        // Then
        assert!(starts);
    }

    /// Stock refuses this on every boot, on the charger too.
    #[test]
    fn a_pack_reading_empty_is_refused_whatever_else_holds() {
        // Given
        let cases = [
            (false, false, false),
            (true, false, true),
            (false, false, true),
        ];

        // When
        let starts =
            cases.map(|(woken, latched, charging)| may_start(woken, latched, charging, true));

        // Then
        assert_eq!(starts, [false; 3]);
    }

    #[test]
    fn a_healthy_pack_starts() {
        // Given
        let (woken, latched, charging, pack_empty) = (true, false, false, false);

        // When
        let starts = may_start(woken, latched, charging, pack_empty);

        // Then
        assert!(starts);
    }

    /// Real readings from the box, not derived from `charger_mv`.
    #[test]
    fn the_charger_is_seen_when_the_reading_rails_and_not_when_it_floats() {
        // Given: on the charger, railed at full scale; then nothing connected,
        // read twice
        let readings = [4095, 1957, 1933];

        // When
        let present = readings.map(charger_present);

        // Then
        assert_eq!(present, [true, false, false]);
    }

    /// Literal expected values, so the test can disagree with the code.
    #[test]
    fn a_charger_reading_converts_with_its_divider() {
        // Given
        let readings = [0, 1024, ADC_MAX];

        // When
        let mv = readings.map(charger_mv);

        // Then
        assert_eq!(mv, [0, 628, 2_514]);
    }

    /// A reading above full scale is a broken driver, not a 10 V charger.
    #[test]
    fn a_reading_beyond_full_scale_is_clamped() {
        // Given
        let beyond = 9_999;

        // When
        let mv = charger_mv(beyond);

        // Then
        assert_eq!(mv, 2_514);
    }
}
