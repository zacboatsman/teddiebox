//! The accelerometer: finding it, arming its click detection, and turning
//! clicks into slaps for the reducer.

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, Ordering};

use embedded_hal_bus::i2c::RefCellDevice;
use lis3dh::{clamped_threshold, regs as lis, ClickAxes, ClickAxis, ClickConfig, Lis3dh};
use teddiebox_board as board;
use teddiebox_core::Event;

use crate::i2c_bus::{Bus, Device};
use crate::inputs;

/// The accelerometer, with its click detector and the window that keeps a
/// slap's rebound from counting as a second slap.
pub(crate) struct Motion<'a> {
    accel: Lis3dh<Device<'a>>,
    slap: SlapArm,
    /// Polls left in the window; see [`SLAP_REFRACTORY_POLLS`].
    refractory: u8,
}

impl<'a> Motion<'a> {
    /// Finds and starts the accelerometer.
    ///
    /// Both addresses are tried, because 0x18 is shared with the audio codec,
    /// which also answers there. `None` if no accelerometer answered or it
    /// would not start.
    pub(crate) fn start(bus: &'a RefCell<Bus>) -> Option<Self> {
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
        Some(Self {
            accel,
            slap,
            refractory: 0,
        })
    }

    /// One pass: takes a pending click, sends it on as a slap, and re-arms
    /// the detector if the console changed its settings.
    pub(crate) fn poll(&mut self) {
        handle_click(&mut self.accel, self.slap.confirmed, &mut self.refractory);
        self.refractory = self.refractory.saturating_sub(1);
        self.slap.rearm(&mut self.accel);
    }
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

/// `CLICK_THS`, settable from the console without a reflash.
///
/// One step is 62 mg at the +/-8 g range `init` selects, so 40 is about
/// 2.5 g. At 40, eight slaps (four on each side) were all caught with the
/// right direction, but about one knock from handling per session also counts
/// as a slap. At 48, handling was ignored, but one slap was missed and another
/// read as the wrong side. 40 was chosen so the gesture works reliably.
pub(crate) static SLAP_THRESHOLD: AtomicU8 = AtomicU8::new(40);
/// How many polls to ignore clicks for after a slap, at
/// [`crate::i2c_bus::ACCEL_POLL_MS`] each:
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
