//! The last run's record, kept for the setup page's status section; see
//! `teddiebox_core::status`.

use portable_atomic::{AtomicU32, Ordering};
use teddiebox_core::status::{Accelerometer, LastRun, Part, WORDS};

use crate::{heap, stack};

/// `portable_atomic`'s, which esp-hal can keep in persistent memory.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static LAST_RUN: [AtomicU32; WORDS] = [const { AtomicU32::new(0) }; WORDS];

/// The record the last normal run kept, if it kept one.
pub(crate) fn last_run() -> Option<LastRun> {
    LastRun::from_words(&core::array::from_fn(|i| {
        LAST_RUN[i].load(Ordering::Relaxed)
    }))
}

fn save(run: &LastRun) {
    for (slot, word) in LAST_RUN.iter().zip(run.to_words()) {
        slot.store(word, Ordering::Relaxed);
    }
}

fn change(note: impl FnOnce(&mut LastRun)) {
    critical_section::with(|_| {
        let mut run = last_run().unwrap_or_default();
        note(&mut run);
        save(&run);
    });
}

/// Starts this run's record, so setup mode shows this run and not an older
/// one. A normal boot only.
pub(crate) fn begin_run() {
    save(&LastRun::default());
}

pub(crate) fn note_accelerometer(accelerometer: Accelerometer) {
    change(|run| run.accelerometer = accelerometer);
}

pub(crate) fn note_reader(answered: bool) {
    change(|run| run.reader = part(answered));
}

pub(crate) fn note_codec(answered: bool) {
    change(|run| run.codec = part(answered));
}

/// Keeps the stack's and the C heap's peaks so far.
pub(crate) fn note_peaks() {
    let stack = stack::high_water().map_or(0, |used| used.bytes as u32);
    let heap = heap::c_peak() as u32;
    change(|run| {
        run.stack_peak = stack;
        run.heap_peak = heap;
    });
}

fn part(answered: bool) -> Part {
    if answered {
        Part::Answered
    } else {
        Part::Silent
    }
}
