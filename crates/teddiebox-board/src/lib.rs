#![no_std]

//! Board power policy: which pin, at which level, in which order.
//!
//! Pure logic with no HAL types, so it can be tested on the host. The
//! firmware owns the pins and applies what this decides.
//!
//! A separate crate from `teddiebox-core` because nothing here knows about
//! stories. It describes the box as a physical object (sides, colours), and
//! `teddiebox-core` depends on it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Power gate 2: the accelerometer, the codec and the LED. High enables.
///
/// Also the VDD_SPI strapping pin. If it is high at reset, the chip selects a
/// 1.8 V flash supply and will not boot. See [`Gates::release_for_reset`].
pub const GATE_PERIPHERALS: u8 = 45;

/// Power gate 1: the SD card and the NFC reader. **Low** enables.
pub const GATE_STORAGE: u8 = 47;

/// A power gate, named for what it feeds rather than for its polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rail {
    /// LIS3DH, TLV320DAC3100 and the RGB LED.
    Peripherals,
    /// SD card and TRF7962A.
    Storage,
}

/// One pin driven to one level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinLevel {
    pub gpio: u8,
    pub high: bool,
}

/// Which rails are on, and what driving them costs.
///
/// Not `Copy`: there must be only one record of the rails' state. With `Copy`,
/// two tasks could each hold a copy, and the copies could disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gates {
    peripherals_on: bool,
    storage_on: bool,
}

impl Gates {
    /// The state the board comes out of reset in: everything off.
    pub const fn at_reset() -> Self {
        Self {
            peripherals_on: false,
            storage_on: false,
        }
    }

    pub const fn is_on(&self, rail: Rail) -> bool {
        match rail {
            Rail::Peripherals => self.peripherals_on,
            Rail::Storage => self.storage_on,
        }
    }

    /// Switches a rail, returning the pin level that does it.
    ///
    /// The two rails have opposite polarity; this is the only place that
    /// knows it.
    pub fn power(&mut self, rail: Rail, on: bool) -> PinLevel {
        match rail {
            Rail::Peripherals => {
                self.peripherals_on = on;
                PinLevel {
                    gpio: GATE_PERIPHERALS,
                    high: on,
                }
            }
            Rail::Storage => {
                self.storage_on = on;
                PinLevel {
                    gpio: GATE_STORAGE,
                    high: !on,
                }
            }
        }
    }

    /// Everything off, for a deliberate restart.
    ///
    /// Only works for a restart this code starts; a watchdog or brownout reset
    /// happens without warning. Whether that is a problem depends on what the
    /// board pulls GPIO45 to, which has not been measured.
    pub fn release_for_reset(&mut self) -> [PinLevel; 2] {
        [
            self.power(Rail::Peripherals, false),
            self.power(Rail::Storage, false),
        ]
    }

    /// The three pin levels that show `colour`.
    ///
    /// Fails if the peripherals rail is off, instead of silently doing
    /// nothing. A dark LED has many possible causes; calling this too early
    /// should not be one of them.
    pub fn led(&self, colour: Colour) -> Result<[PinLevel; 3], NotPowered> {
        if !self.is_on(Rail::Peripherals) {
            return Err(NotPowered);
        }

        let (red, green, blue) = match colour {
            Colour::Off => (false, false, false),
            Colour::Red => (true, false, false),
            Colour::Green => (false, true, false),
            Colour::Blue => (false, false, true),
            Colour::Orange => (true, true, false),
            Colour::Cyan => (false, true, true),
            Colour::Magenta => (true, false, true),
            Colour::White => (true, true, true),
        };

        Ok([
            PinLevel {
                gpio: LED_RED,
                high: red == LED_ACTIVE_HIGH,
            },
            PinLevel {
                gpio: LED_GREEN,
                high: green == LED_ACTIVE_HIGH,
            },
            PinLevel {
                gpio: LED_BLUE,
                high: blue == LED_ACTIVE_HIGH,
            },
        ])
    }
}

/// The level each of the five pins must have as soon as it is claimed: both
/// gates off and every LED channel dark.
///
/// `firmware/src/pins.rs` uses this as the initial `Level` of each `Output`,
/// so the polarities are only defined here (via [`Gates::power`] and
/// [`LED_ACTIVE_HIGH`]).
///
/// GPIO45 ([`GATE_PERIPHERALS`]) must start low: it is also the VDD_SPI
/// strapping pin, and high at reset stops the chip from booting.
pub fn at_reset_levels() -> [PinLevel; 5] {
    let mut gates = Gates::at_reset();
    let peripherals_off = gates.power(Rail::Peripherals, false);
    let storage_off = gates.power(Rail::Storage, false);

    [
        peripherals_off,
        storage_off,
        PinLevel {
            gpio: LED_RED,
            high: !LED_ACTIVE_HIGH,
        },
        PinLevel {
            gpio: LED_GREEN,
            high: !LED_ACTIVE_HIGH,
        },
        PinLevel {
            gpio: LED_BLUE,
            high: !LED_ACTIVE_HIGH,
        },
    ]
}

/// The RGB LED's pins.
pub const LED_RED: u8 = 19;
pub const LED_GREEN: u8 = 18;
pub const LED_BLUE: u8 = 17;

/// Whether a lit channel is driven high.
///
/// Not documented anywhere; found by trying it on the box.
pub const LED_ACTIVE_HIGH: bool = true;

/// The colours the LED can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colour {
    Off,
    Red,
    Green,
    Blue,
    /// Red and green together. Warns of a low battery, and is different from
    /// the red used for a fault.
    Orange,
    /// Green and blue together, for a box that is idle and on its charger.
    Cyan,
    /// Red and blue together. Used only for setup mode.
    Magenta,
    /// All three channels: the nearest this LED comes to stock's light blue
    /// for offline mode (`0x90ffff`).
    White,
}

/// The rail feeding the requested peripheral is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotPowered;

/// The codec's hardware reset line.
pub const DAC_RESET: u8 = 26;

/// Whether driving [`DAC_RESET`] high runs the codec.
///
/// The RevvoX pinout labels GPIO26 "RESET (active high)". The TLV320DAC3100's
/// own reset pin is active low, so the board inverts it: driving it high lets
/// the codec run. If the codec stops answering on I2C, check this first.
pub const DAC_RESET_RUNS_HIGH: bool = true;

/// The level that holds the codec in reset, and the one that releases it.
pub const fn dac_reset(held: bool) -> PinLevel {
    PinLevel {
        gpio: DAC_RESET,
        high: held != DAC_RESET_RUNS_HIGH,
    }
}

/// The samples a slap is decided from: the accelerometer's whole FIFO.
pub const SLAP_WINDOW: usize = 32;

/// Which side of the box a slap came from, given the accelerometer's samples
/// around it in milligees, by stock firmware's rule.
///
/// Each axis's swing is the distance from its lowest sample to its highest,
/// signed by the larger of the two peaks. A swing on X, the vertical axis when
/// the box stands upright, at least as large as the smaller of Y and Z is the
/// box being put down. Otherwise Y and Z both positive is a slap on the left:
/// it pushes the box to its right, which reads as +Y (measured: five slaps on
/// the left gave Y+ four times). Both negative is the right. `None` for
/// anything else, and for a window that is not full.
pub fn slap_side(samples: &[[i16; 3]]) -> Option<Side> {
    if samples.len() != SLAP_WINDOW {
        return None;
    }
    let swing = |axis: usize| -> i32 {
        let (low, high) = samples
            .iter()
            .fold((i32::MAX, i32::MIN), |(low, high), sample| {
                let value = i32::from(sample[axis]);
                (low.min(value), high.max(value))
            });
        let size = high - low;
        if high.abs() < low.abs() {
            -size
        } else {
            size
        }
    };
    let (x, y, z) = (swing(0), swing(1), swing(2));
    if x.abs() >= y.abs().min(z.abs()) {
        return None;
    }
    match (y.signum(), z.signum()) {
        (1, 1) => Some(Side::Left),
        (-1, -1) => Some(Side::Right),
        _ => None,
    }
}

/// Which way the box is tilted, given the accelerometer's samples in
/// milligees, by stock firmware's rule.
///
/// The samples are averaged. The box is tilted when X, vertical when it stands
/// upright, is between −899 and −201. Y above 300 and Z above 400 is then a
/// tilt to the left: the right side is up, and gravity reads +Y/+Z. Y at or
/// below −301 and Z at or below −351 is to the right. `None` for anything
/// else, and for no samples.
pub fn tilt(samples: &[[i16; 3]]) -> Option<Side> {
    let [x, y, z] = mean(samples)?;
    if !(-899..=-201).contains(&x) {
        return None;
    }
    if y > 300 && z > 400 {
        Some(Side::Left)
    } else if y <= -301 && z <= -351 {
        Some(Side::Right)
    } else {
        None
    }
}

/// Whether the box is upside down, given whether it was and the accelerometer's
/// samples in milligees, by stock firmware's rule: it turns over once X
/// averages +601 or more, and back once X averages −601 or less. Between the
/// two it stays as it was, so a box on its side does not flicker. Unchanged for
/// no samples.
pub fn upside_down(was: bool, samples: &[[i16; 3]]) -> bool {
    match mean(samples) {
        Some([x, _, _]) if was => x > -601,
        Some([x, _, _]) => x >= 601,
        None => was,
    }
}

/// Each axis averaged over the samples, as stock firmware averages them;
/// `None` for no samples.
fn mean(samples: &[[i16; 3]]) -> Option<[i32; 3]> {
    let n = i32::try_from(samples.len()).ok().filter(|&n| n > 0)?;
    Some(core::array::from_fn(|axis| {
        samples.iter().map(|s| i32::from(s[axis])).sum::<i32>() / n
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stock's thresholds: over at +601, back at −601.
    #[test]
    fn the_box_turns_over_at_plus_601_and_back_at_minus_601() {
        // Given
        let x = [600, 601, -600, -601];

        // When
        let upright = x.map(|x| upside_down(false, &held([x, 0, 0])));
        let over = x.map(|x| upside_down(true, &held([x, 0, 0])));

        // Then
        assert_eq!(upright, [false, true, false, false]);
        assert_eq!(over, [true, true, true, false]);
    }

    #[test]
    fn no_samples_leave_the_box_as_it_was() {
        // Given
        let samples: [[i16; 3]; 0] = [];

        // When
        let states = [upside_down(false, &samples), upside_down(true, &samples)];

        // Then
        assert_eq!(states, [false, true]);
    }

    /// Gravity's share of each axis, as a box held still reads it.
    fn held(at: [i16; 3]) -> [[i16; 3]; 8] {
        [at; 8]
    }

    /// Stock firmware's class 1, which rewinds.
    #[test]
    fn leaning_with_y_and_z_up_is_a_tilt_to_the_left() {
        // Given
        let samples = held([-600, 500, 500]);

        // When
        let tilted = tilt(&samples);

        // Then
        assert_eq!(tilted, Some(Side::Left));
    }

    #[test]
    fn leaning_with_y_and_z_down_is_a_tilt_to_the_right() {
        // Given
        let samples = held([-600, -500, -500]);

        // When
        let tilted = tilt(&samples);

        // Then
        assert_eq!(tilted, Some(Side::Right));
    }

    #[test]
    fn standing_upright_is_no_tilt() {
        // Given
        let samples = held([-1000, 0, 0]);

        // When
        let tilted = tilt(&samples);

        // Then
        assert_eq!(tilted, None);
    }

    /// The edges of stock's range on X: −899 and −201 lean, −900 and −200 do
    /// not.
    #[test]
    fn only_a_lean_of_minus_899_to_minus_201_on_x_counts() {
        // Given
        let x = [-900, -899, -201, -200];

        // When
        let tilted = x.map(|x| tilt(&held([x, 500, 500])));

        // Then
        assert_eq!(tilted, [None, Some(Side::Left), Some(Side::Left), None]);
    }

    /// Stock's thresholds: Y above 300 and Z above 400 to the left, Y at or
    /// below −301 and Z at or below −351 to the right.
    #[test]
    fn y_and_z_must_both_pass_their_thresholds() {
        // Given
        let yz = [
            (300, 401),
            (301, 400),
            (301, 401),
            (-300, -351),
            (-301, -350),
            (-301, -351),
        ];

        // When
        let tilted = yz.map(|(y, z)| tilt(&held([-600, y, z])));

        // Then
        assert_eq!(
            tilted,
            [None, None, Some(Side::Left), None, None, Some(Side::Right)]
        );
    }

    /// One jolt among still samples does not tilt the box: the samples are
    /// averaged.
    #[test]
    fn the_samples_are_averaged() {
        // Given
        let mut samples = held([-1000, 0, 0]);
        samples[3] = [-600, 4000, 4000];

        // When
        let tilted = tilt(&samples);

        // Then
        assert_eq!(tilted, None);
    }

    #[test]
    fn no_samples_is_no_tilt() {
        // Given
        let samples: [[i16; 3]; 0] = [];

        // When
        let tilted = tilt(&samples);

        // Then
        assert_eq!(tilted, None);
    }

    /// A window of 32 samples at rest, with one sample set to `peak` and the
    /// next to `rebound`, as a slap leaves them.
    fn window(peak: [i16; 3], rebound: [i16; 3]) -> [[i16; 3]; SLAP_WINDOW] {
        let mut samples = [[-1000, 0, 0]; SLAP_WINDOW];
        samples[10] = peak;
        samples[11] = rebound;
        samples
    }

    /// Positive Y and Z peaks: the box was pushed to its right, by a slap on
    /// its left. Stock firmware's side 1.
    #[test]
    fn positive_y_and_z_peaks_are_a_slap_on_the_left() {
        // Given
        let samples = window([-1000, 3000, 2500], [-1000, -1200, -900]);

        // When
        let side = slap_side(&samples);

        // Then
        assert_eq!(side, Some(Side::Left));
    }

    #[test]
    fn negative_y_and_z_peaks_are_a_slap_on_the_right() {
        // Given
        let samples = window([-1000, -3000, -2500], [-1000, 1200, 900]);

        // When
        let side = slap_side(&samples);

        // Then
        assert_eq!(side, Some(Side::Right));
    }

    /// A swing on X at least as large as the smaller of Y and Z is the box
    /// being put down, not slapped.
    #[test]
    fn a_large_swing_on_x_is_not_a_slap() {
        // Given
        let samples = window([2000, 3000, 2000], [-1000, 0, 0]);

        // When
        let side = slap_side(&samples);

        // Then
        assert_eq!(side, None);
    }

    #[test]
    fn y_and_z_peaks_of_opposite_signs_are_not_a_slap() {
        // Given
        let samples = window([-1000, 3000, -2500], [-1000, 0, 0]);

        // When
        let side = slap_side(&samples);

        // Then
        assert_eq!(side, None);
    }

    /// Stock decides only from a full window.
    #[test]
    fn a_short_window_is_not_a_slap() {
        // Given
        let samples = window([-1000, 3000, 2500], [-1000, -1200, -900]);

        // When
        let side = slap_side(&samples[..SLAP_WINDOW - 1]);

        // Then
        assert_eq!(side, None);
    }

    /// Gates with the peripherals rail on, so the LED can be lit.
    fn powered() -> Gates {
        let mut gates = Gates::at_reset();
        gates.power(Rail::Peripherals, true);
        gates
    }

    /// Each colour as the red (GPIO19), green (GPIO18) and blue (GPIO17) pin
    /// levels it drives. Literal pins, so swapped channels fail.
    #[test]
    fn each_colour_lights_its_own_channels() {
        // Given
        let gates = powered();
        let colours = [
            Colour::Off,
            Colour::Red,
            Colour::Green,
            Colour::Blue,
            Colour::Orange,
            Colour::Cyan,
            Colour::Magenta,
            Colour::White,
        ];

        // When
        let lit = colours.map(|colour| {
            let levels = gates.led(colour).expect("the rail is up");
            (colour, levels.map(|level| (level.gpio, level.high)))
        });

        // Then
        assert_eq!(
            lit,
            [
                (Colour::Off, [(19, false), (18, false), (17, false)]),
                (Colour::Red, [(19, true), (18, false), (17, false)]),
                (Colour::Green, [(19, false), (18, true), (17, false)]),
                (Colour::Blue, [(19, false), (18, false), (17, true)]),
                // No orange channel: red and green together. Blue would wash
                // it out to white; red alone would look like a fault.
                (Colour::Orange, [(19, true), (18, true), (17, false)]),
                (Colour::Cyan, [(19, false), (18, true), (17, true)]),
                (Colour::Magenta, [(19, true), (18, false), (17, true)]),
                (Colour::White, [(19, true), (18, true), (17, true)]),
            ]
        );
    }

    /// The two rails have opposite polarity. Getting one backwards leaves the
    /// peripherals dead, which looks like a wiring fault.
    #[test]
    fn the_peripherals_rail_is_enabled_by_driving_gpio45_high() {
        // Given
        let mut gates = Gates::at_reset();

        // When
        let level = gates.power(Rail::Peripherals, true);

        // Then
        assert_eq!(
            level,
            PinLevel {
                gpio: 45,
                high: true
            }
        );
    }

    #[test]
    fn the_storage_rail_is_enabled_by_driving_gpio47_low() {
        // Given
        let mut gates = Gates::at_reset();

        // When
        let level = gates.power(Rail::Storage, true);

        // Then
        assert_eq!(
            level,
            PinLevel {
                gpio: 47,
                high: false
            }
        );
    }

    #[test]
    fn nothing_is_powered_at_reset() {
        // Given: the board just out of reset

        // When
        let gates = Gates::at_reset();

        // Then
        assert!(!gates.is_on(Rail::Peripherals));
        assert!(!gates.is_on(Rail::Storage));
    }

    /// GPIO45 is also the VDD_SPI strapping pin: high at reset stops the chip
    /// from booting. The whole array is checked, so a version that forgot the
    /// storage rail would also fail.
    #[test]
    fn releasing_for_reset_drives_gpio45_low_and_gpio47_high() {
        // Given
        let mut gates = Gates::at_reset();
        gates.power(Rail::Peripherals, true);
        gates.power(Rail::Storage, true);

        // When
        let released = gates.release_for_reset();

        // Then
        assert_eq!(
            released,
            [
                PinLevel {
                    gpio: 45,
                    high: false
                },
                PinLevel {
                    gpio: 47,
                    high: true
                },
            ]
        );
        assert!(!gates.is_on(Rail::Peripherals));
        assert!(!gates.is_on(Rail::Storage));
    }

    /// `power` returns the right pin level *and* records the change. `led()`
    /// relies on the recorded state.
    #[test]
    fn powering_a_rail_records_that_it_is_on() {
        // Given
        let mut gates = Gates::at_reset();
        let rails = |gates: &Gates| (gates.is_on(Rail::Peripherals), gates.is_on(Rail::Storage));

        // When
        gates.power(Rail::Peripherals, true);
        let peripherals_on = rails(&gates);
        gates.power(Rail::Storage, true);
        let both_on = rails(&gates);
        gates.power(Rail::Peripherals, false);
        let peripherals_off = rails(&gates);

        // Then: switching one never switches the other
        assert_eq!(peripherals_on, (true, false));
        assert_eq!(both_on, (true, true));
        assert_eq!(peripherals_off, (false, true));
    }

    /// The LED is powered by the peripherals rail, so setting a colour before
    /// that rail is on is an error, not a silent no-op.
    #[test]
    fn a_colour_cannot_be_set_before_the_rail_that_feeds_it() {
        // Given
        let gates = Gates::at_reset();

        // When
        let levels = gates.led(Colour::Red);

        // Then
        assert_eq!(levels, Err(NotPowered));
    }

    /// Literal values, so the test can disagree with the code.
    #[test]
    fn at_reset_every_rail_is_off_and_every_led_is_dark() {
        // Given: the board just out of reset

        // When
        let levels = at_reset_levels();

        // Then
        assert_eq!(
            levels,
            [
                PinLevel {
                    gpio: 45,
                    high: false
                },
                PinLevel {
                    gpio: 47,
                    high: true
                },
                PinLevel {
                    gpio: 19,
                    high: false
                },
                PinLevel {
                    gpio: 18,
                    high: false
                },
                PinLevel {
                    gpio: 17,
                    high: false
                },
            ]
        );
    }

    #[test]
    fn releasing_the_codec_drives_its_reset_line_to_the_running_level() {
        // Given
        let (released, held) = (false, true);

        // When
        let levels = [released, held].map(dac_reset);

        // Then
        assert_eq!(
            levels,
            [
                PinLevel {
                    gpio: 26,
                    high: true
                },
                PinLevel {
                    gpio: 26,
                    high: false
                },
            ]
        );
    }
}
