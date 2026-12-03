//! The accelerometer, whichever of the two the box carries: finding it,
//! arming its slap detection, turning slaps into events for the reducer, and
//! telling it when the box leans.

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, Ordering};

use embassy_time::{Duration, Instant, Timer};
use embedded_hal_bus::i2c::RefCellDevice;
use esp_hal::gpio::Input;
use lis3dh::{clamped_threshold, regs as lis, ClickAxes, ClickConfig, Lis3dh};
use mma8451::Mma8451;
use teddiebox_board as board;
use teddiebox_core::status::Accelerometer;
use teddiebox_core::Event;

use crate::i2c_bus::{Bus, Device};
use crate::{inputs, status};

/// Samples either part's FIFO holds when full.
const FIFO_DEPTH: usize = lis3dh::FIFO_DEPTH;
const _: () = assert!(mma8451::FIFO_DEPTH == FIFO_DEPTH);

/// The accelerometer, the line it raises on a slap, and the window that keeps
/// a slap's rebound from counting as a second slap.
pub(crate) struct Motion<'a> {
    accel: Accel<'a>,
    /// INT1, high from a slap until it is read.
    irq: Input<'static>,
    /// When the last slap was sent; see [`SLAP_REFRACTORY`].
    last_slap: Option<Instant>,
    /// Passes since the tilt was last read; see [`TILT_EVERY`].
    since_tilt: u32,
    /// Set once a failed tilt read is reported, so a failing chip does not
    /// print every second.
    tilt_failed: bool,
    /// Whether the box was upside down at the last read.
    upside_down: bool,
}

/// The two parts stock firmware supports.
enum Accel<'a> {
    /// Keeps stock's thresholds.
    Mma8451(Mma8451<Device<'a>>),
    /// With its click detector, which the console can retune.
    Lis3dh(Lis3dh<Device<'a>>, SlapArm),
}

impl<'a> Motion<'a> {
    /// Finds and starts the accelerometer: the MMA8451 first, as stock
    /// firmware probes it, then the LIS3DH.
    ///
    /// Both LIS3DH addresses are tried, because 0x18 is shared with the audio
    /// codec, which also answers there. `None` if no accelerometer answered
    /// or it would not start.
    pub(crate) fn start(bus: &'a RefCell<Bus>, irq: Input<'static>) -> Option<Self> {
        let accel = Self::start_mma8451(bus).or_else(|| Self::start_lis3dh(bus));
        status::note_accelerometer(match accel {
            Some(Accel::Mma8451(_)) => Accelerometer::Mma8451,
            Some(Accel::Lis3dh(..)) => Accelerometer::Lis3dh,
            None => Accelerometer::Neither,
        });
        let accel = accel?;
        Some(Self {
            accel,
            irq,
            last_slap: None,
            since_tilt: 0,
            tilt_failed: false,
            upside_down: false,
        })
    }

    fn start_mma8451(bus: &'a RefCell<Bus>) -> Option<Accel<'a>> {
        let mut accel = Mma8451::new(RefCellDevice::new(bus));
        if !matches!(accel.is_present(), Ok(true)) {
            return None;
        }
        esp_println::println!("teddiebox: MMA8451 at {:#04x}", mma8451::regs::ADDRESS);
        if accel.init().is_err() {
            esp_println::println!("teddiebox: MMA8451 would not start");
            return None;
        }
        Some(Accel::Mma8451(accel))
    }

    fn start_lis3dh(bus: &'a RefCell<Bus>) -> Option<Accel<'a>> {
        let Some(address) = [lis::ADDRESS_SA0_LOW, lis::ADDRESS_SA0_HIGH]
            .into_iter()
            .find(|&candidate| {
                matches!(
                    Lis3dh::new(RefCellDevice::new(bus), candidate).is_present(),
                    Ok(true)
                )
            })
        else {
            esp_println::println!("teddiebox: no MMA8451 at 0x1d, no LIS3DH at 0x18 or 0x19");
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
        Some(Accel::Lis3dh(accel, slap))
    }

    /// One pass of the bus task's loop: re-arms the LIS3DH's detector if the
    /// console changed its settings, and reads the tilt every
    /// [`TILT_EVERY`] passes.
    pub(crate) fn pass(&mut self) {
        if let Accel::Lis3dh(accel, slap) = &mut self.accel {
            slap.rearm(accel);
        }
        self.since_tilt += 1;
        if self.since_tilt < TILT_EVERY {
            return;
        }
        self.since_tilt = 0;
        self.poll_tilt();
    }

    /// The samples waiting in the FIFO, in milligees, and how many.
    fn fifo_mg(&mut self, samples: &mut [[i16; 3]; FIFO_DEPTH]) -> Option<usize> {
        match &mut self.accel {
            Accel::Mma8451(accel) => accel.fifo_mg(samples).ok().map(|fifo| fifo.samples),
            Accel::Lis3dh(accel, _) => accel.fifo_mg(samples).ok(),
        }
    }

    /// Tells the reducer which way the box leans, if it does, and when it turns
    /// upside down or back, from the samples in the FIFO, as stock firmware
    /// does. A change the queue had no room for is sent again at the next read.
    ///
    /// Not while a slap waits: its side is read from the FIFO after it, and
    /// emptying the FIFO now would leave too few samples.
    fn poll_tilt(&mut self) {
        if self.irq.is_high() {
            return;
        }
        let mut samples = [[0i16; 3]; FIFO_DEPTH];
        let Some(n) = self.fifo_mg(&mut samples) else {
            if !self.tilt_failed {
                esp_println::println!("teddiebox: accelerometer tilt read failed");
                self.tilt_failed = true;
            }
            return;
        };
        self.tilt_failed = false;
        let upside_down = board::upside_down(self.upside_down, &samples[..n]);
        if upside_down != self.upside_down
            && inputs::INPUT_EVENTS
                .try_send(Event::UpsideDown(upside_down))
                .is_ok()
        {
            self.upside_down = upside_down;
        }
        let Some(side) = board::tilt(&samples[..n]) else {
            return;
        };
        if inputs::INPUT_EVENTS
            .try_send(Event::Tilt(side, Instant::now().as_millis()))
            .is_err()
        {
            esp_println::println!("teddiebox: input queue full, tilt dropped");
        }
    }

    /// Waits for a slap.
    ///
    /// On the line's level, not an edge: the slap stays latched until read,
    /// so one that came while the task was busy is not lost.
    pub(crate) async fn clicked(&mut self) {
        self.irq.wait_for_high().await;
    }

    /// Decides which side the slap came from and sends it on.
    ///
    /// A LIS3DH's FIFO is read 40 ms after the click, as stock firmware does,
    /// so it holds the impact and what followed. Stock counts the 40 ms from
    /// the interrupt; this counts from when the task saw it, so a click seen
    /// late may have left the FIFO, and then no side is found. The wait comes
    /// before the samples' buffer, so the buffer is not kept across it.
    pub(crate) async fn slap(&mut self) {
        if matches!(self.accel, Accel::Lis3dh(..)) {
            Timer::after(SLAP_SETTLE).await;
        }
        let mut samples = [[0i16; 3]; FIFO_DEPTH];
        let n = match &mut self.accel {
            Accel::Mma8451(accel) => mma8451_slap(accel, &mut samples),
            Accel::Lis3dh(accel, slap) => lis3dh_slap(accel, slap, &mut samples),
        };
        let Some(n) = n else {
            return;
        };
        let side = board::slap_side(&samples[..n]);
        // Always printed: slaps are rare, and this is what calibrating reads.
        esp_println::println!("teddiebox: slap, {n} samples, side {side:?}");
        let Some(side) = side else {
            return;
        };
        if self
            .last_slap
            .is_some_and(|at| at.elapsed() < SLAP_REFRACTORY)
        {
            esp_println::println!("teddiebox: slap ignored, within refractory");
            return;
        }
        let now = Instant::now();
        self.last_slap = Some(now);
        if inputs::INPUT_EVENTS
            .try_send(Event::Slap(side, now.as_millis()))
            .is_err()
        {
            esp_println::println!("teddiebox: input queue full, slap dropped");
        }
    }
}

/// Reads an MMA8451's slap, as stock firmware does: at once, because the part
/// has already filled its FIFO around the pulse, then the pulse is cleared. A
/// slap counts only once the FIFO is full. The number of samples, or `None` for
/// no slap.
fn mma8451_slap(
    accel: &mut Mma8451<Device<'_>>,
    samples: &mut [[i16; 3]; FIFO_DEPTH],
) -> Option<usize> {
    match (accel.fifo_mg(samples), accel.take_pulse()) {
        (Ok(fifo), Ok(true)) if fifo.full => Some(fifo.samples),
        (Ok(_), Ok(_)) => None,
        _ => {
            esp_println::println!("teddiebox: MMA8451 slap read failed");
            None
        }
    }
}

/// Reads a LIS3DH's click, as stock firmware does: the FIFO, then the click is
/// cleared. The number of samples, or `None` for no click.
fn lis3dh_slap(
    accel: &mut Lis3dh<Device<'_>>,
    slap: &SlapArm,
    samples: &mut [[i16; 3]; FIFO_DEPTH],
) -> Option<usize> {
    match (accel.fifo_mg(samples), accel.take_click()) {
        (Ok(n), Ok(Some(click))) => {
            esp_println::println!(
                "teddiebox: LIS3DH click raw {:#04x}, threshold {}",
                click.raw,
                slap.confirmed
                    .map_or(-1, |t| i16::from(clamped_threshold(t)))
            );
            Some(n)
        }
        (Ok(_), Ok(None)) => None,
        _ => {
            esp_println::println!("teddiebox: LIS3DH click read failed");
            None
        }
    }
}

/// Waits for a click, or for ever without an accelerometer.
pub(crate) async fn clicked(motion: &mut Option<Motion<'_>>) {
    match motion {
        Some(motion) => motion.clicked().await,
        None => core::future::pending().await,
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
            axes: SLAP_AXES,
            threshold: self.threshold,
            time_limit: self.limit,
            latency: SLAP_LATENCY,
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

/// The LIS3DH's `CLICK_THS`, settable from the console without a reflash.
///
/// Stock firmware's threshold: 100 steps of 62 mg at the +/-8 g range
/// `init` selects, 6.25 g. Handling the box stays below it.
pub(crate) static SLAP_THRESHOLD: AtomicU8 = AtomicU8::new(100);
/// How long after a slap another click is not a slap.
///
/// One slap is not one click. The box rocks back after the hit, and the
/// rebound also crosses the threshold with the OPPOSITE sign, so it reads as
/// a slap on the other side. Without this window, five slaps on one side gave
/// two correct skips and one backwards one.
///
/// The click is still read and cleared during the window; only the action is
/// skipped. Leaving it unread would keep a stale click for the next slap.
const SLAP_REFRACTORY: Duration = Duration::from_millis(400);

/// Passes of the bus task's loop between tilt reads: five of about
/// [`PASS_MS`](crate::i2c_bus::PASS_MS), so about once a second, as on stock
///.
const TILT_EVERY: u32 = 5;

/// How long after a click the FIFO is read: stock's 40 ms.
const SLAP_SETTLE: Duration = Duration::from_millis(40);

/// Which axes the click detection watches: Y and Z, as on stock. Upright,
/// gravity is on X, so X is vertical and a side slap does not show on it;
/// leaving X off also stops setting the box down from counting as a slap.
const SLAP_AXES: ClickAxes = ClickAxes {
    x: false,
    y: true,
    z: true,
};
/// The LIS3DH's `TIME_LIMIT`, in sample periods, settable from the console:
/// stock's 80, 200 ms at the 400 Hz `init` sets.
pub(crate) static SLAP_TIME_LIMIT: AtomicU8 = AtomicU8::new(80);
/// `TIME_LATENCY`, in sample periods: stock's 255, about 640 ms.
const SLAP_LATENCY: u8 = 255;
