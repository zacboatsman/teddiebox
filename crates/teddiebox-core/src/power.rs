//! Battery and charger sensing: the pins, and the charger's reading.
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

#[cfg(test)]
mod tests {
    use super::*;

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
