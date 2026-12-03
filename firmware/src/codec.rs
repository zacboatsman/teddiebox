//! The audio codec: its start-up, the requests other tasks post for it, and
//! the headset-detect poll.
//!
//! The codec is on the I2C bus that [`crate::i2c_bus`] owns, so other tasks
//! post requests here and that task carries them out with [`Codec::serve`].

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicI8, AtomicU8, Ordering};

use critical_section::Mutex as CsMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use embedded_hal_bus::i2c::RefCellDevice;
use esp_hal::delay::Delay;
use esp_hal::gpio::{Level, Output};
use teddiebox_board as board;
use teddiebox_core::{db_for, Event, Output as AudioOutput, START_VOLUME};
use tlv320dac3100::Tlv320Dac3100;

use crate::i2c_bus::{Bus, Device};
use crate::inputs;

/// The codec, and what its requests and the headset poll keep between passes.
pub(crate) struct Codec<'a> {
    dac: Tlv320Dac3100<Device<'a>>,
    delay: Delay,
    /// Passes since the headset register was last read. Starts at the limit,
    /// so the first pass reads it at once: a box that boots with headphones in
    /// should know within the first pass, not after ~600 ms.
    since_detect: u32,
    /// Starts matching `HEADPHONES_IN`, so booting with nothing plugged in
    /// sends no event. Kept here rather than read from the static, because
    /// `hp 1` sets the static, and a forced routing must not be undone by
    /// polls that read an unchanged register.
    last_detect: bool,
    /// Only logged when it changes, not on every poll, so a failed codec does
    /// not flood the console.
    detect_failed: bool,
    /// Also only logged once: with no card mounted nothing reads
    /// `INPUT_EVENTS`, so the send would fail on every poll.
    detect_dropped: bool,
}

/// What [`Codec::serve`] did.
pub(crate) enum Served {
    /// No request was waiting.
    Nothing,
    /// It carried out one request.
    One,
    /// It powered the codec down for a reset; nothing more will be served.
    ShutDown,
}

impl<'a> Codec<'a> {
    /// Takes the codec out of reset and configures it.
    ///
    /// Reset first: it may still be running, half-configured, from before the
    /// last reboot.
    pub(crate) async fn bring_up(bus: &'a RefCell<Bus>, reset: &mut Output<'static>) -> Self {
        let hold = board::dac_reset(true);
        let run = board::dac_reset(false);
        reset.set_level(if hold.high { Level::High } else { Level::Low });
        Timer::after(Duration::from_millis(10)).await;
        reset.set_level(if run.high { Level::High } else { Level::Low });
        Timer::after(Duration::from_millis(10)).await;

        let mut dac = Tlv320Dac3100::new(RefCellDevice::new(bus), tlv320dac3100::DEFAULT_ADDRESS);
        let mut delay = Delay::new();
        match dac
            .reset()
            .and_then(|()| codec_bring_up(&mut dac, &mut delay))
        {
            Ok(()) => {
                esp_println::println!("teddiebox: codec configured");
                CODEC_READY.store(true, Ordering::Relaxed);
                crate::status::note_codec(true);

                // The start-up volume, matching the reducer's starting step
                // (see `BOOT_VOLUME_DB`).
                if dac.set_volume_db(BOOT_VOLUME_DB).is_err() {
                    esp_println::println!("teddiebox: codec volume not set");
                }

                // What actually powered up, not what was requested. Read after
                // `init` has waited for the drivers' ramp; before that, HPL
                // reads as off for 304 ms.
                match dac.power_flags() {
                    Ok(f) => esp_println::println!(
                        "teddiebox: codec powered dac_l={} dac_r={} class_d_l={} class_d_r={} hpl={}",
                        f.left_dac,
                        f.right_dac,
                        f.left_class_d,
                        f.right_class_d,
                        f.hpl_driver
                    ),
                    Err(_) => esp_println::println!("teddiebox: codec flags unreadable"),
                }
            }
            Err(_) => {
                esp_println::println!(
                    "teddiebox: codec did not answer — check board::DAC_RESET_RUNS_HIGH"
                );
                crate::status::note_codec(false);
            }
        }
        Self {
            dac,
            delay,
            since_detect: HEADSET_DETECT_EVERY,
            last_detect: false,
            detect_failed: false,
            detect_dropped: false,
        }
    }

    /// The codec and its delay, ready for one request.
    ///
    /// The page the codec has selected is forgotten first, so every request
    /// selects it again: the codec's rail can drop under the driver.
    fn fresh(&mut self) -> (&mut Tlv320Dac3100<Device<'a>>, &mut Delay) {
        self.dac.invalidate_page();
        (&mut self.dac, &mut self.delay)
    }

    /// Carries out the first request that is waiting, if any.
    pub(crate) fn serve(&mut self) -> Served {
        let speaker = SPEAKER_REQUEST.swap(0, Ordering::Relaxed);
        if let request @ (SPEAKER_MUTE | SPEAKER_UNMUTE | SPEAKER_RESUME) = speaker {
            let (dac, delay) = self.fresh();
            handle_speaker(dac, delay, request);
            return Served::One;
        }
        if HEADPHONE_REPORT.swap(false, Ordering::Relaxed) {
            handle_headphone_report(self.fresh().0);
            return Served::One;
        }
        let volume = VOLUME_REQUEST.swap(NO_VOLUME, Ordering::Relaxed);
        if volume != NO_VOLUME {
            handle_volume(self.fresh().0, volume);
            return Served::One;
        }
        let output = OUTPUT_REQUEST.swap(0, Ordering::Relaxed);
        if output == OUTPUT_UP && OUTPUT_IS_UP.load(Ordering::Relaxed) {
            return Served::One;
        }
        if let request @ (OUTPUT_DOWN | OUTPUT_UP) = output {
            let (dac, delay) = self.fresh();
            handle_output(dac, delay, request);
            return Served::One;
        }
        if CODEC_POWER_DOWN.swap(false, Ordering::Relaxed) {
            let (dac, delay) = self.fresh();
            handle_power_down(dac, delay);
            return Served::One;
        }
        if CODEC_REINIT.swap(false, Ordering::Relaxed) {
            let (dac, delay) = self.fresh();
            handle_reinit(dac, delay);
            return Served::One;
        }
        if CODEC_SHUTDOWN.load(Ordering::Relaxed) {
            let (dac, delay) = self.fresh();
            match dac.power_down(delay) {
                Ok(()) => esp_println::println!("teddiebox: codec quiet"),
                Err(tlv320dac3100::Error::StillPowered) => {
                    esp_println::println!("teddiebox: codec output stages still powered")
                }
                Err(_) => esp_println::println!("teddiebox: codec would not power down"),
            }
            CODEC_QUIET.store(true, Ordering::Relaxed);
            return Served::ShutDown;
        }
        Served::Nothing
    }

    /// One pass of the bus task's loop: reads the headset-detect register
    /// every [`HEADSET_DETECT_EVERY`] passes.
    pub(crate) fn pass(&mut self) {
        self.since_detect += 1;
        if self.since_detect < HEADSET_DETECT_EVERY {
            return;
        }
        self.since_detect = 0;
        self.poll_headset();
    }

    /// Polls the headset-detect register and tells the reducer when it changes.
    ///
    /// Only logged when it changes or fails, not on every poll, so a failed
    /// codec or a full input queue does not flood the console.
    pub(crate) fn poll_headset(&mut self) {
        match self.fresh().0.headphones_connected() {
            Ok(now) if now != self.last_detect => {
                self.detect_failed = false;
                // `HEADPHONES_IN`, which the codec bring-up reads, is stored
                // at once. `last_detect` only changes once the event is sent,
                // so a failed send is retried on the next poll instead of
                // leaving the reducer out of step.
                HEADPHONES_IN.store(now, Ordering::Relaxed);
                if inputs::INPUT_EVENTS
                    .try_send(Event::Headphones(now, Instant::now().as_millis()))
                    .is_err()
                {
                    if !self.detect_dropped {
                        esp_println::println!("teddiebox: input queue full, jack change dropped");
                        self.detect_dropped = true;
                    }
                } else {
                    self.last_detect = now;
                    self.detect_dropped = false;
                    esp_println::println!(
                        "teddiebox: headphones {}",
                        if now { "in" } else { "out" }
                    );
                }
            }
            Ok(_) => self.detect_failed = false,
            Err(_) => {
                if !self.detect_failed {
                    esp_println::println!("teddiebox: headset detect unreadable");
                    self.detect_failed = true;
                }
            }
        }
    }
}

/// Waits until a request that should not wait for the next pass is posted.
pub(crate) async fn requested() {
    CODEC_WAKE.wait().await
}

fn handle_speaker(
    dac: &mut Tlv320Dac3100<Device<'_>>,
    delay: &mut esp_hal::delay::Delay,
    request: u8,
) {
    let outcome = match request {
        SPEAKER_RESUME => dac.resume_speaker(delay),
        SPEAKER_UNMUTE => dac.unmute_speaker(delay),
        _ => dac.mute_speaker(),
    };
    match outcome {
        Ok(()) => esp_println::println!(
            "teddiebox: speaker {}",
            match request {
                SPEAKER_RESUME => "powered and unmuted",
                SPEAKER_UNMUTE => "unmuted",
                _ => "muted",
            }
        ),
        Err(_) => esp_println::println!("teddiebox: speaker would not change"),
    }
}

fn handle_headphone_report(dac: &mut Tlv320Dac3100<Device<'_>>) {
    let reading = dac
        .headset_detect_raw()
        .and_then(|detect| Ok((detect, dac.headset_status_raw()?)));
    match reading {
        // `detect` is register 67: D7 means detection is on, and D6-D5
        // show the last headset type, even after it is removed. `status`
        // is register 46, whose D4 shows whether a plug is in now; this
        // is what the box uses. The routing is the box's own state, which
        // `hp 1` can force.
        Ok((detect, status)) => esp_println::println!(
            "teddiebox: headset detect {:#04x} status {:#04x}, says {}, routing to {}",
            detect,
            status,
            if status & tlv320dac3100::HEADSET_INSERTED != 0 {
                "in"
            } else {
                "out"
            },
            if HEADPHONES_IN.load(Ordering::Relaxed) {
                "headphones"
            } else {
                "speaker"
            }
        ),
        Err(_) => esp_println::println!("teddiebox: headset detect unreadable"),
    }
}

fn handle_volume(dac: &mut Tlv320Dac3100<Device<'_>>, volume: i8) {
    match dac.set_volume_db(volume) {
        Ok(()) => esp_println::println!("teddiebox: codec volume {volume} dB"),
        Err(_) => esp_println::println!("teddiebox: codec volume would not change"),
    }
}

fn handle_output(
    dac: &mut Tlv320Dac3100<Device<'_>>,
    delay: &mut esp_hal::delay::Delay,
    request: u8,
) {
    let up = request == OUTPUT_UP;
    let speaker = !HEADPHONES_IN.load(Ordering::Relaxed);
    let outcome = if up {
        dac.start_output(delay, speaker)
    } else {
        dac.stop_output()
    };
    match outcome {
        Ok(()) => {
            OUTPUT_IS_UP.store(up, Ordering::Relaxed);
            esp_println::println!(
                "teddiebox: codec output {}{}",
                if up { "up" } else { "down" },
                if up && !speaker { " (headphones)" } else { "" }
            )
        }
        Err(_) => {
            // Counted as down whichever way it failed, so the next
            // request reruns the whole power-up: a stray click is
            // better than a speaker left muted until a restart.
            OUTPUT_IS_UP.store(false, Ordering::Relaxed);
            esp_println::println!("teddiebox: codec output would not change")
        }
    }
}

fn handle_power_down(dac: &mut Tlv320Dac3100<Device<'_>>, delay: &mut esp_hal::delay::Delay) {
    match dac.power_down(delay) {
        Ok(()) => {
            OUTPUT_IS_UP.store(false, Ordering::Relaxed);
            esp_println::println!("teddiebox: codec powered down")
        }
        Err(_) => esp_println::println!("teddiebox: codec would not power down"),
    }
}

fn handle_reinit(dac: &mut Tlv320Dac3100<Device<'_>>, delay: &mut esp_hal::delay::Delay) {
    // Power down first, so every run is a real start-up.
    let _ = dac.power_down(delay);
    OUTPUT_IS_UP.store(false, Ordering::Relaxed);
    match dac.reset().and_then(|()| codec_bring_up(dac, delay)) {
        Ok(()) => {
            let _ = dac.set_volume_db(BOOT_VOLUME_DB);
            match dac.power_flags() {
                Ok(f) => esp_println::println!(
                    "teddiebox: codec re-inited dac_l={} class_d_l={} hpl={}",
                    f.left_dac,
                    f.left_class_d,
                    f.hpl_driver
                ),
                Err(_) => esp_println::println!("teddiebox: codec flags unreadable"),
            }
        }
        Err(_) => esp_println::println!("teddiebox: codec would not re-init"),
    }
}

/// Applies the start-up sequence with any console overrides in place.
///
/// Used both at boot and by the console `cinit` command, so re-running it
/// from the console does exactly what the next start will do.
fn codec_bring_up<I2C, E, D>(
    dac: &mut Tlv320Dac3100<I2C>,
    delay: &mut D,
) -> Result<(), tlv320dac3100::Error<E>>
where
    I2C: embedded_hal::i2c::I2c<Error = E>,
    D: embedded_hal::delay::DelayNs,
{
    let mut analog = [(0u8, 0u8, 0u8); 32];
    let mut dac_table = [(0u8, 0u8, 0u8); 8];
    let analog = codec_apply_overrides(tlv320dac3100::INIT_ANALOG, &mut analog);
    let dac_regs = codec_apply_overrides(tlv320dac3100::INIT_DAC, &mut dac_table);
    dac.apply(delay, analog, dac_regs)
}

/// How loud the box plays until an ear says otherwise.
///
/// The level of the step `VolumeModel` starts on, so the codec and the reducer
/// agree on the starting volume. Otherwise the first ear press would step from
/// a level that is not on the volume scale. See `teddiebox_core::db_for` for
/// how the scale is set.
const BOOT_VOLUME_DB: i8 = db_for(AudioOutput::Speaker, START_VOLUME);

/// The level the codec should be playing at, in whole dB, or [`NO_VOLUME`].
///
/// The codec is driven by the task that shares its I2C bus with the
/// accelerometer, while the reducer runs in the media task, so the request
/// passes through here, like `OUTPUT_REQUEST` and `SPEAKER_REQUEST`. It is in
/// dB, the codec's unit; volume steps are the reducer's concern.
pub(crate) static VOLUME_REQUEST: AtomicI8 = AtomicI8::new(NO_VOLUME);

/// No level is waiting. Outside the codec's -63.5..=+24 dB range, so it can
/// never collide with a real request.
const NO_VOLUME: i8 = i8::MIN;

/// Set once the codec is configured and would be heard if it were driven.
///
/// The start-up jingle waits for this. `init` waits 400 ms for the output
/// drivers to ramp up, and a jingle started before then loses its start.
pub(crate) static CODEC_READY: AtomicBool = AtomicBool::new(false);

/// Asked for before the rails go down, answered when the codec is quiet.
///
/// The class-D amplifier stays powered during a session, and cutting its
/// supply makes the speaker click. The codec can power down cleanly, but only
/// over I2C, which `i2c_bus` owns, so this is a request rather than a call.
static CODEC_SHUTDOWN: AtomicBool = AtomicBool::new(false);
static CODEC_QUIET: AtomicBool = AtomicBool::new(false);

/// Ask the I2C bus task to take the codec down and bring it back up.
pub(crate) static CODEC_REINIT: AtomicBool = AtomicBool::new(false);

/// Ask the I2C bus task to run the codec's power-down, and nothing else.
pub(crate) static CODEC_POWER_DOWN: AtomicBool = AtomicBool::new(false);

/// What is plugged into the headphone jack, as far as the box knows.
///
/// **The only place the firmware records this.** The headset poll in [`Codec`]
/// writes it, `hp 1` / `hp 0` override it, and the codec bring-up reads it.
/// `Action::SetOutput` does not write it; it only drives `SPEAKER_REQUEST`, so
/// there are never two copies that could disagree.
pub(crate) static HEADPHONES_IN: AtomicBool = AtomicBool::new(false);

/// Ask the I2C bus task to read and print the headset-detect registers. A
/// request, because the codec sits on the bus that task owns.
pub(crate) static HEADPHONE_REPORT: AtomicBool = AtomicBool::new(false);

/// Full passes of the `i2c_bus` loop between headset-detect reads.
///
/// Each pass waits [`crate::i2c_bus::PASS_MS`], so three passes is about
/// 600 ms; plugging in takes effect after that plus the codec's 128 ms
/// debounce. Counted in full passes, not iterations: a served request skips
/// the wait.
const HEADSET_DETECT_EVERY: u32 = 3;

/// A pending speaker change: 0 nothing, 1 mute, 2 unmute, 3 resume.
pub(crate) static SPEAKER_REQUEST: AtomicU8 = AtomicU8::new(0);
pub(crate) const SPEAKER_MUTE: u8 = 1;
pub(crate) const SPEAKER_UNMUTE: u8 = 2;
/// Power the class-D amplifier if it is not already up, then unmute it.
///
/// Unlike `SPEAKER_UNMUTE`, which only clears the mute bit. A story started
/// with headphones in never powered the amplifier (powering it clicks), so
/// unplugging must power it first. Kept separate so the console `spk 1`
/// command can still test unmuting on its own.
pub(crate) const SPEAKER_RESUME: u8 = 3;

/// A pending output power change: 0 nothing, 1 down, 2 up.
///
/// Only written through [`request_output`], which also wakes the task that
/// acts on it.
static OUTPUT_REQUEST: AtomicU8 = AtomicU8::new(0);
pub(crate) const OUTPUT_DOWN: u8 = 1;
pub(crate) const OUTPUT_UP: u8 = 2;

/// Whether the codec's output is powered, as last set by this task.
///
/// Lets the media task wait for the output before playing a cue, and keeps
/// a second power-up off a powered codec: rerunning the sequence clicks.
pub(crate) static OUTPUT_IS_UP: AtomicBool = AtomicBool::new(false);

/// Ends the `i2c_bus` task's nap early.
///
/// Without it, starting a story's output waited up to 132 ms (measured) for
/// the nap to end.
static CODEC_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Asks for the codec's output to be powered up or down, now.
pub(crate) fn request_output(request: u8) {
    OUTPUT_REQUEST.store(request, Ordering::Relaxed);
    CODEC_WAKE.signal(());
}

/// Register overrides applied to the codec's start-up sequence.
///
/// The table and its rules live in `tlv320dac3100`, where they are tested;
/// this is only the lock around it.
static CODEC_OVERRIDES: CsMutex<RefCell<tlv320dac3100::Overrides>> =
    CsMutex::new(RefCell::new(tlv320dac3100::Overrides::new()));

pub(crate) fn codec_override_set(page: u8, register: u8, value: u8) -> bool {
    critical_section::with(|cs| {
        CODEC_OVERRIDES
            .borrow_ref_mut(cs)
            .set(page, register, value)
    })
}

pub(crate) fn codec_overrides_clear() {
    critical_section::with(|cs| CODEC_OVERRIDES.borrow_ref_mut(cs).clear());
}

/// Copies `table` into `out`, applying any override for each register.
fn codec_apply_overrides<'a>(
    table: &[(u8, u8, u8)],
    out: &'a mut [(u8, u8, u8)],
) -> &'a [(u8, u8, u8)] {
    critical_section::with(|cs| CODEC_OVERRIDES.borrow_ref(cs).apply(table, out))
}

/// How long a reboot waits for the codec before going ahead regardless.
///
/// A click is better than a box that will not reboot, so `rb` must work even
/// when the codec does not answer.
const CODEC_SHUTDOWN_TIMEOUT_MS: u64 = 800;

/// Asks the codec to go quiet, and waits until it has or the wait runs out.
pub(crate) async fn quieten_codec() {
    CODEC_SHUTDOWN.store(true, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_millis(CODEC_SHUTDOWN_TIMEOUT_MS);
    while !CODEC_QUIET.load(Ordering::Relaxed) {
        if Instant::now() > deadline {
            esp_println::println!("teddiebox: codec did not go quiet in time");
            return;
        }
        Timer::after(Duration::from_millis(5)).await;
    }
}
