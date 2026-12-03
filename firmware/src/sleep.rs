//! Deep sleep, and how to wake up from it.
//!
//! Only the hardware steps are here. When to sleep is decided in
//! `teddiebox_core`, where it is tested. This file cannot be tested on the
//! host, so it is kept small.

use esp_hal::gpio::{Event as GpioEvent, Input, WakeupConfig};
use esp_hal::peripherals::LPWR;
use esp_hal::rtc_cntl::sleep::{LowPower, RtcSleepConfig};

/// Arms the ear/wake line and, if it is given, the charger as wake sources,
/// as stock firmware sleeps.
///
/// The wake line wakes on low. The charger wakes on whichever level it is not
/// at now, so plugging it in wakes a box on its battery and pulling it out
/// wakes a box on the charger. Deep sleep powers down the normal GPIO block,
/// so both need the *low-power* path. esp-hal puts the pins that wake on low
/// on `ext1`; a charger waking on high takes `ext0`, which keeps the RTC
/// peripheral domain powered, the cost stock pays too.
///
/// **Both calls are needed for each pin.** `listen` sets the wake
/// *condition*, and the wakeup config sets the *path* that works during
/// sleep.
///
/// The wake line must be released first: if the pin is already at its wake
/// level, the chip wakes immediately. A held ear keeps the line low, so this
/// returns an error rather than waiting; the caller does the waiting.
pub fn arm(
    wake: &mut Input<'static>,
    charger: Option<&mut Input<'static>>,
) -> Result<(), &'static str> {
    if wake.is_low() {
        return Err("the wake line is still held down");
    }
    let low_power = WakeupConfig::default().with_low_power_path(true);
    wake.listen(GpioEvent::LowLevel);
    wake.apply_wakeup_config(&low_power)
        .map_err(|_| "the wake pad has no low-power path")?;
    if let Some(charger) = charger {
        charger.listen(if charger.is_high() {
            GpioEvent::LowLevel
        } else {
            GpioEvent::HighLevel
        });
        charger
            .apply_wakeup_config(&low_power)
            .map_err(|_| "the charger pad has no low-power path")?;
    }
    Ok(())
}

/// Enters deep sleep and does not return.
///
/// The caller must have silenced the codec, released the rails, and armed a
/// wake source with [`arm`]: `sleep_deep` *panics* without one, leaving a box
/// that never wakes. The wake line's pull-up keeps the pin away from its wake
/// level during sleep; without it the pin would float and wake the chip at
/// once.
pub fn enter(lpwr: LPWR<'static>) -> ! {
    LowPower::new(lpwr).sleep_deep(RtcSleepConfig::deep())
}
