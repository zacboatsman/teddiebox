//! The battery and charger voltages: the task that samples them, and the
//! readings other tasks consult before doing something the battery may not
//! survive.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use core::cell::RefCell;

use critical_section::Mutex as CsMutex;
use embassy_time::{Duration, Instant, Timer};
use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcPin};
use esp_hal::gpio::{Input, InputConfig};
use esp_hal::peripherals::{ADC1, GPIO8, GPIO9};
use teddiebox_core::battery::pack_mv;
use teddiebox_core::power;
use teddiebox_core::supervisor::Task;
use teddiebox_core::{BatteryConfig, BatterySampler, Event};

use crate::inputs::{INPUT_EVENTS, SLEEP_WANTED};
use crate::nfc::FIELD_IN_USE;
use crate::{park_task, watchdog, BENCH, PARKED};

/// Set when the box is in setup mode (the portal) instead of normal
/// operation.
///
/// Read by [`sense`], the one task that also runs in setup mode. In setup
/// mode nothing else uses its readings, so they only go to the console.
pub(crate) static SETUP_MODE: AtomicBool = AtomicBool::new(false);

/// The battery pin, read through the ADC's curve-fitting calibration in
/// millivolts, as stock firmware reads it.
pub(crate) type BatteryPin = AdcPin<GPIO9<'static>, ADC1<'static>, AdcCalCurve<ADC1<'static>>>;

/// Samples the battery every two seconds and tells the reducer the pack
/// voltage to judge, on stock firmware's schedule (see
/// [`BatterySampler`]), and whether the charger is plugged in.
#[embassy_executor::task]
pub(crate) async fn sense(
    mut adc: Adc<'static, ADC1<'static>, esp_hal::Blocking>,
    mut battery: BatteryPin,
    mut charger: AdcPin<GPIO8<'static>, ADC1<'static>>,
) {
    // Stock's period.
    const SAMPLE_EVERY: Duration = Duration::from_secs(2);
    // Only printed on development builds.
    const PRINT_EVERY: u8 = 5;
    let mut since_printed = 0u8;
    let mut batlog_ticks: u8 = 0;
    let mut sampler = BatterySampler::new();

    loop {
        // Nothing to do for the rest of this power-on: see `PARKED`.
        if PARKED.load(Ordering::Relaxed) {
            park_task().await;
        }
        watchdog::beat(Task::Battery);

        // The sleep code wakes on the charger too. Hand its pin over, then
        // park rather than return: a returning task drops its pin, which
        // would leave the pad in the wrong state for sleep.
        if SLEEP_WANTED.load(Ordering::Relaxed) {
            break;
        }

        let charger_raw = adc.read_blocking(&mut charger);
        let charging = power::charger_present(charger_raw);
        CHARGING.store(charging, Ordering::Relaxed);
        // Not while the reader's field is on, as stock firmware reads it: the
        // field draws on the battery.
        let adc_mv = {
            let _field = FIELD_IN_USE.lock().await;
            adc.read_blocking(&mut battery)
        };
        let single_mv = pack_mv(adc_mv);

        // Published for boot, which must decide whether the battery is good
        // enough before powering anything up, and cannot wait two minutes
        // for a judgement. The counter shows whether a reading is new.
        PACK_MV.store(single_mv, Ordering::Relaxed);
        PACK_SAMPLES.store(
            PACK_SAMPLES.load(Ordering::Relaxed).wrapping_add(1),
            Ordering::Relaxed,
        );

        let judged = sampler.sample(adc_mv, charging);

        // The reducer decides the LED. Both go through the same channel the
        // ears use: the media task drains it once per loop pass and once per
        // decoded frame, so a warning is not held behind a story that has
        // half an hour left to run.
        //
        // Except in setup mode, where that task does not exist. Posting to a
        // queue nothing drains fills it and then reports a dropped event
        // every two seconds, which buries the readings this task was kept
        // running to produce.
        if !SETUP_MODE.load(Ordering::Relaxed) {
            let events = [Some(Event::Charger(charging)), judged.map(Event::Battery)];
            for event in events.into_iter().flatten() {
                // A full queue is somebody else's bug — this is the slowest
                // producer on it.
                if INPUT_EVENTS.try_send(event).is_err() {
                    esp_println::println!("teddiebox: battery event dropped — the queue is full");
                }
            }
        }

        since_printed += 1;
        if BENCH && since_printed >= PRINT_EVERY {
            since_printed = 0;
            esp_println::println!(
                "teddiebox: battery {single_mv} mV (pin {adc_mv} mV), charger {} mV (raw {charger_raw})",
                power::charger_mv(charger_raw)
            );
        }
        if let Some(judged) = judged {
            esp_println::println!("teddiebox: battery judged at {judged} mV");
        }

        // One CSV line. The header is printed when the log starts, so a
        // capture can go straight into a plotting tool.
        let every = BATLOG_EVERY.load(Ordering::Relaxed);
        if every > 0 {
            batlog_ticks += 1;
            // Compared in u64. An interval that is not a multiple of the 2 s
            // sample period rounds up to the next sample.
            if u64::from(batlog_ticks) * SAMPLE_EVERY.as_millis() >= u64::from(every) * 1_000 {
                batlog_ticks = 0;
                esp_println::println!(
                    "batlog,{},{adc_mv},{single_mv},{},{charger_raw}",
                    Instant::now().as_millis(),
                    charging as u8
                );
            }
        }

        Timer::after(SAMPLE_EVERY).await;
    }

    // Read as a level, with no pull, as stock firmware reads it.
    let line = Input::new(charger.pin, InputConfig::default());
    critical_section::with(|cs| {
        CHARGER_LINE.borrow_ref_mut(cs).replace(line);
    });
    park_task().await;
}

/// Where the charger's pin waits for the sleep code, as
/// [`crate::inputs::WAKE_LINE`] waits for it.
///
/// [`crate::sleep_now`] puts it back if sleep fails, so `sleep` can be tried
/// again.
pub(crate) static CHARGER_LINE: CsMutex<RefCell<Option<Input<'static>>>> =
    CsMutex::new(RefCell::new(None));

/// Whether the charger was plugged in at the most recent sample.
static CHARGING: AtomicBool = AtomicBool::new(false);

/// Whether the charger is plugged in, once the first sample says.
///
/// Waits at most a second, against a sense task that samples at once when
/// it starts; without an answer, the charger counts as absent.
pub(crate) async fn charging() -> bool {
    for _ in 0..20 {
        if PACK_SAMPLES.load(Ordering::Relaxed) > 0 {
            return CHARGING.load(Ordering::Relaxed);
        }
        Timer::after(Duration::from_millis(50)).await;
    }
    false
}

/// Set when the box powers off because the battery fell critical, and read
/// by the next boot: see [`power::may_start`]. Kept through deep sleep.
///
/// `portable_atomic`'s, which esp-hal can keep in persistent memory.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static PACK_EMPTY: portable_atomic::AtomicU32 = portable_atomic::AtomicU32::new(0);

/// Records that the box is powering off because the battery fell critical.
pub(crate) fn latch_pack_empty() {
    PACK_EMPTY.store(power::PACK_EMPTY_LATCHED, Ordering::Relaxed);
}

/// Whether the box last powered off because the battery fell critical.
///
/// Clears the latch, so only this boot answers it, as stock firmware clears
/// it.
pub(crate) fn take_pack_empty_latch() -> bool {
    PACK_EMPTY.swap(0, Ordering::Relaxed) == power::PACK_EMPTY_LATCHED
}

/// The most recent single reading of the pack, in millivolts, and how many
/// have been taken.
///
/// Zero samples means no reading yet, which is not the same as a flat battery.
static PACK_MV: AtomicU32 = AtomicU32::new(0);
static PACK_SAMPLES: AtomicU32 = AtomicU32::new(0);

/// The most recent single reading of the pack, if there is one yet.
pub(crate) fn pack_mv_now() -> Option<u32> {
    (PACK_SAMPLES.load(Ordering::Relaxed) > 0).then(|| PACK_MV.load(Ordering::Relaxed))
}

/// Whether the battery is too low to spend radio time nobody asked for.
///
/// No reading yet counts as not low. The sense task samples every two seconds,
/// so there is normally a reading long before the jingle ends.
pub(crate) fn pack_too_low_to_prime() -> bool {
    PACK_SAMPLES.load(Ordering::Relaxed) > 0
        && PACK_MV.load(Ordering::Relaxed) < BatteryConfig::default().low_below_mv
}

/// Waits for fresh battery readings and answers whether they agree it is too
/// low to start, as stock firmware's boot refuses one below its critical
/// threshold.
///
/// **Two readings.** Agreement guards against one implausible sample, and
/// two consecutive readings are enough for that. More would keep the box dark
/// while a child holds an ear, and a wrong answer here only costs a return to
/// sleep.
///
/// `None` as soon as a reading is at or above the threshold, and `None` if no
/// reading arrives: without an answer, booting normally is the safe choice.
pub(crate) async fn pack_says_empty() -> Option<u32> {
    const READINGS_TO_AGREE: u8 = 2;
    let critical = BatteryConfig::default().critical_below_mv;
    let mut seen = PACK_SAMPLES.load(Ordering::Relaxed);
    let mut agreed = 0u8;

    // Ten seconds, against a sense task that samples every two.
    for _ in 0..200 {
        let taken = PACK_SAMPLES.load(Ordering::Relaxed);
        if taken != seen {
            seen = taken;
            let mv = PACK_MV.load(Ordering::Relaxed);
            if mv >= critical {
                return None;
            }
            agreed += 1;
            if agreed >= READINGS_TO_AGREE {
                return Some(mv);
            }
        }
        Timer::after(Duration::from_millis(50)).await;
    }
    None
}

/// Seconds between `batlog` lines, or zero for off.
pub(crate) static BATLOG_EVERY: AtomicU8 = AtomicU8::new(0);
