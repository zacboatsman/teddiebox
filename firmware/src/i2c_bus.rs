//! The task that owns the shared I2C bus: it brings up the codec, detects
//! slaps on the accelerometer, and carries out the codec requests (volume,
//! speaker, output stages, register overrides) that other tasks post to
//! [`crate::codec`].

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, Ordering};

use embassy_futures::select::select;
use embassy_time::{Duration, Timer};
use embedded_hal_bus::i2c::RefCellDevice;
use esp_hal::gpio::Output;
use esp_hal::i2c::master::I2c;
use lis3dh::{clamped_threshold, regs as lis, ClickAxes, ClickAxis, ClickConfig, Lis3dh};
use teddiebox_board as board;
use teddiebox_core::i2c as bus;
use teddiebox_core::Event;

use crate::codec::{self, Codec, Served};
use crate::{inputs, park_task, PARKED};

/// The bus every codec and accelerometer call runs over.
pub(crate) type Bus = I2c<'static, esp_hal::Blocking>;

/// One device's share of [`Bus`]. The codec and the accelerometer each hold
/// one for as long as the task runs.
pub(crate) type Device<'a> = RefCellDevice<'a, Bus>;

/// Brings up the codec, then finds the accelerometer, runs its click
/// detection, and sends [`Event::Slap`] when a click is on the axis
/// `board::side_for_click` maps to a side. Also carries out codec requests
/// from other tasks, since this task owns the shared I2C bus. Without an
/// accelerometer there are no slaps, but the codec is still served.
#[embassy_executor::task]
pub(crate) async fn i2c_bus(i2c: I2c<'static, esp_hal::Blocking>, mut reset: Output<'static>) {
    let bus = RefCell::new(i2c);
    let mut codec = Codec::bring_up(&bus, &mut reset).await;
    let mut motion = start_accelerometer(&bus);
    let mut slap_refractory: u8 = 0;

    loop {
        // Nothing to do for the rest of this power-on: see `PARKED`.
        if PARKED.load(Ordering::Relaxed) {
            park_task().await;
        }

        match codec.serve() {
            Served::One => continue,
            // Only the reset follows a shutdown.
            Served::ShutDown => return,
            Served::Nothing => {}
        }

        if let Some((accel, slap)) = &mut motion {
            handle_click(accel, slap.confirmed, &mut slap_refractory);
            slap_refractory = slap_refractory.saturating_sub(1);
            slap.rearm(accel);
        }

        codec.pass();

        select(
            Timer::after(Duration::from_millis(ACCEL_POLL_MS)),
            codec::requested(),
        )
        .await;
    }
}

/// Finds and starts the accelerometer.
///
/// Both addresses are tried, because 0x18 is shared with the audio codec,
/// which also answers there. Returns `None` if no accelerometer answered or
/// it would not start.
fn start_accelerometer(bus: &RefCell<Bus>) -> Option<(Lis3dh<Device<'_>>, SlapArm)> {
    let Some(address) = [lis::ADDRESS_SA0_LOW, lis::ADDRESS_SA0_HIGH]
        .into_iter()
        .find(|&candidate| {
            matches!(
                Lis3dh::new(RefCellDevice::new(bus), candidate).is_present(),
                Ok(true)
            )
        })
    else {
        esp_println::println!("teddiebox: no LIS3DH at 0x18 or 0x19");
        return None;
    };

    esp_println::println!("teddiebox: LIS3DH at {address:#04x}");
    let mut accel = Lis3dh::new(RefCellDevice::new(bus), address);
    if accel.init().is_err() {
        esp_println::println!("teddiebox: LIS3DH would not start");
        return None;
    }

    let mut slap = SlapArm::new();
    slap.arm_initial(&mut accel);
    Some((accel, slap))
}

/// The accelerometer's click detector, re-armed whenever the console changes
/// `SLAP_THRESHOLD` or `SLAP_TIME_LIMIT`, or the last write failed.
///
/// `threshold`/`limit` are the last values a write was *attempted* with;
/// `armed` is only set by a successful write, so a failed write is retried.
/// `confirmed` is the last value a write actually succeeded with, kept only
/// for printing — it is what the chip is using, unlike `threshold`, which may
/// have failed to apply.
struct SlapArm {
    threshold: u8,
    limit: u8,
    armed: bool,
    failure_reported: bool,
    confirmed: Option<u8>,
}

impl SlapArm {
    fn new() -> Self {
        Self {
            threshold: SLAP_THRESHOLD.load(Ordering::Relaxed),
            limit: SLAP_TIME_LIMIT.load(Ordering::Relaxed),
            armed: false,
            failure_reported: false,
            confirmed: None,
        }
    }

    fn config(&self) -> ClickConfig {
        ClickConfig {
            // Y only; see `SLAP_AXES` and `board::side_for_click`.
            axes: SLAP_AXES,
            threshold: self.threshold,
            time_limit: self.limit,
        }
    }

    /// Arms the accelerometer for the first time. Its own failure message,
    /// distinct from a later re-arm's: the box has not yet said anything
    /// about slap detection.
    fn arm_initial(&mut self, accel: &mut Lis3dh<Device<'_>>) {
        match accel.enable_click(self.config()) {
            Ok(()) => {
                self.armed = true;
                self.confirmed = Some(self.threshold);
            }
            Err(_) => {
                esp_println::println!(
                    "teddiebox: LIS3DH would not take a click config — \
                     slaps will not be detected until the threshold is set from the console"
                );
                // Reported once; `rearm` retries quietly until the write
                // succeeds or a different threshold is set.
                self.failure_reported = true;
            }
        }
    }

    /// Re-arms the accelerometer if the console changed the threshold or
    /// time limit, or the last write failed.
    fn rearm(&mut self, accel: &mut Lis3dh<Device<'_>>) {
        let wanted = SLAP_THRESHOLD.load(Ordering::Relaxed);
        let wanted_limit = SLAP_TIME_LIMIT.load(Ordering::Relaxed);
        if self.armed && wanted == self.threshold && wanted_limit == self.limit {
            return;
        }
        // A new value gets its own failure line even if the last one was
        // already reported, so it does not look ignored.
        let threshold_changed = wanted != self.threshold || wanted_limit != self.limit;
        self.threshold = wanted;
        self.limit = wanted_limit;
        // `armed` is only set when the write succeeds, so the success line
        // is true and a failed write is retried on the next pass.
        match accel.enable_click(self.config()) {
            Ok(()) => {
                self.armed = true;
                self.failure_reported = false;
                self.confirmed = Some(wanted);
                esp_println::println!(
                    "teddiebox: slap threshold {} limit {}",
                    clamped_threshold(wanted),
                    wanted_limit
                );
            }
            Err(_) => {
                self.armed = false;
                // Logged once, not on every 200 ms retry, so it does not
                // bury the click prints.
                if !self.failure_reported || threshold_changed {
                    esp_println::println!(
                        "teddiebox: slap threshold {wanted} NOT applied, LIS3DH write failed"
                    );
                    self.failure_reported = true;
                }
            }
        }
    }
}

/// Reads one pending click from the accelerometer, if any, and turns a click
/// on the mapped side into a slap event.
///
/// Always printed: clicks are rare, and this is used to calibrate.
fn handle_click(
    accel: &mut Lis3dh<Device<'_>>,
    confirmed_threshold: Option<u8>,
    slap_refractory: &mut u8,
) {
    match accel.take_click() {
        Ok(Some(click)) => {
            // `raw` is included because the datasheet is unclear about
            // CLICK_SRC's bits. With more than one axis bit set,
            // `take_click` picks X, then Y, then Z, so MULTI-AXIS is
            // printed to show that others were dropped.
            let axes_set = (click.raw & 0b111).count_ones();
            // Prints `confirmed_threshold`, the value the chip is using,
            // not the console's last-asked value, which may have failed
            // to apply.
            match confirmed_threshold {
                Some(threshold) => esp_println::println!(
                    "teddiebox: click {:?} {} raw {:#04x} threshold {}{}",
                    click.axis,
                    if click.negative { "-" } else { "+" },
                    click.raw,
                    clamped_threshold(threshold),
                    if axes_set > 1 { " MULTI-AXIS" } else { "" }
                ),
                None => esp_println::println!(
                    "teddiebox: click {:?} {} raw {:#04x} threshold unconfirmed{}",
                    click.axis,
                    if click.negative { "-" } else { "+" },
                    click.raw,
                    if axes_set > 1 { " MULTI-AXIS" } else { "" }
                ),
            }
            let axis = match click.axis {
                ClickAxis::X => board::Axis::X,
                ClickAxis::Y => board::Axis::Y,
                ClickAxis::Z => board::Axis::Z,
            };
            if let Some(side) = board::side_for_click(axis, click.negative) {
                if *slap_refractory > 0 {
                    // Printed, because during calibration the rebounds
                    // show whether the window and threshold are right.
                    esp_println::println!("teddiebox: slap ignored, within refractory");
                } else {
                    *slap_refractory = SLAP_REFRACTORY_POLLS;
                    if inputs::INPUT_EVENTS.try_send(Event::Slap(side)).is_err() {
                        esp_println::println!("teddiebox: input queue full, slap dropped");
                    }
                }
            }
        }
        Ok(None) => {}
        Err(_) => esp_println::println!("teddiebox: LIS3DH click read failed"),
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

/// How often the accelerometer is read.
///
/// Short, because this loop also handles shutdown and codec requests, and
/// those should not wait long.
pub(crate) const ACCEL_POLL_MS: u64 = 200;

/// `CLICK_THS`, settable from the console without a reflash.
///
/// One step is 62 mg at the +/-8 g range `init` selects, so 40 is about
/// 2.5 g. At 40, eight slaps (four on each side) were all caught with the
/// right direction, but about one knock from handling per session also counts
/// as a slap. At 48, handling was ignored, but one slap was missed and another
/// read as the wrong side. 40 was chosen so the gesture works reliably.
pub(crate) static SLAP_THRESHOLD: AtomicU8 = AtomicU8::new(40);
/// How many polls to ignore clicks for after a slap, at `ACCEL_POLL_MS` each:
/// two is 400 ms.
///
/// One slap is not one click. The box rocks back after the hit, and the
/// rebound also crosses the threshold with the OPPOSITE sign, so it reads as
/// a slap on the other side. Without this window, five slaps on one side gave
/// two correct skips and one backwards one.
///
/// The click is still read and cleared during the window; only the action is
/// skipped. Leaving it unread would keep a stale click for the next slap.
const SLAP_REFRACTORY_POLLS: u8 = 2;

/// Which axes the click detection watches: Y only. Upright, gravity is on X,
/// so X is vertical and a side slap does not show on it; leaving X off also
/// stops setting the box down from counting as a slap.
const SLAP_AXES: ClickAxes = ClickAxes {
    x: false,
    y: true,
    z: false,
};
/// `TIME_LIMIT`, in sample periods: 4 is 10 ms at the 400 Hz `init` sets.
pub(crate) static SLAP_TIME_LIMIT: AtomicU8 = AtomicU8::new(4);
