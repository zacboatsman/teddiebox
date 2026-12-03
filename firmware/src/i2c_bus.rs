//! The task that owns the shared I2C bus: it brings up the codec, detects
//! slaps and tilts on the accelerometer, and carries out the codec requests (volume,
//! speaker, output stages, register overrides) that other tasks post to
//! [`crate::codec`].

use core::cell::RefCell;
use core::sync::atomic::Ordering;

use embassy_futures::select::{select3, Either3};
use embassy_time::{Duration, Timer};
use embedded_hal_bus::i2c::RefCellDevice;
use esp_hal::gpio::{Input, Output};
use esp_hal::i2c::master::I2c;
use teddiebox_core::i2c as bus;

use crate::codec::{self, Codec, Served};
use crate::motion::{self, Motion};
use teddiebox_core::supervisor::Task;

use crate::{park_task, watchdog, PARKED};

/// The bus every codec and accelerometer call runs over.
pub(crate) type Bus = I2c<'static, esp_hal::Blocking>;

/// One device's share of [`Bus`]. The codec and the accelerometer each hold
/// one for as long as the task runs.
pub(crate) type Device<'a> = RefCellDevice<'a, Bus>;

/// Brings up the codec and the accelerometer, then serves both: the codec's
/// requests from other tasks, and the accelerometer's slaps.
#[embassy_executor::task]
pub(crate) async fn i2c_bus(
    i2c: I2c<'static, esp_hal::Blocking>,
    mut reset: Output<'static>,
    accel_irq: Input<'static>,
) {
    let bus = RefCell::new(i2c);
    let mut codec = Codec::bring_up(&bus, &mut reset).await;
    // Without an accelerometer there are no slaps, but the codec is still
    // served.
    let mut motion = Motion::start(&bus, accel_irq);

    loop {
        // Nothing to do for the rest of this power-on: see `PARKED`.
        if PARKED.load(Ordering::Relaxed) {
            park_task().await;
        }
        watchdog::beat(Task::Bus);

        match codec.serve() {
            Served::One => continue,
            // Only the reset follows a shutdown.
            Served::ShutDown => return,
            Served::Nothing => {}
        }

        if let Some(motion) = &mut motion {
            motion.pass();
        }
        codec.pass();

        let clicked = select3(
            Timer::after(Duration::from_millis(PASS_MS)),
            codec::requested(),
            motion::clicked(&mut motion),
        )
        .await;
        if let (Either3::Third(()), Some(motion)) = (clicked, &mut motion) {
            // The headset first, as stock firmware does, so a plug that jolted
            // the box reaches the reducer before its slap.
            codec.poll_headset();
            motion.slap().await;
        }
    }
}

/// Scans the I2C bus once and names what answers.
///
/// Every device here is behind power gate 2, so run this after that rail is
/// on.
pub(crate) fn scan_i2c(i2c: &mut I2c<'_, esp_hal::Blocking>) {
    esp_println::println!("teddiebox: scanning I2C");
    let mut found = 0;

    for address in bus::FIRST_ADDRESS..=bus::LAST_ADDRESS {
        // A zero-length write only addresses the device. An acknowledgement
        // means it is present; this cannot tell "absent" from a bus fault.
        if i2c.write(address, &[]).is_ok() {
            found += 1;
            match bus::describe(address) {
                Some(name) => esp_println::println!("teddiebox:   {address:#04x} {name}"),
                None => esp_println::println!("teddiebox:   {address:#04x} unexpected"),
            }
        }
    }

    if found == 0 {
        esp_println::println!("teddiebox:   nothing answered — is the rail up?");
    }
}

/// How long a pass of the loop waits for a click or a codec request before
/// it runs again anyway.
///
/// Short, because the pass also re-arms the click detector after a console
/// change, polls the headset and reads the tilt.
pub(crate) const PASS_MS: u64 = 200;
