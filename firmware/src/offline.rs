//! Stock's offline mode: the box keeps to its card and leaves the radio off.
//!
//! Kept on the card as `CACHE/OFFLINE.TXT`. Setup mode turns it on when one
//! ear is held for 3 s; the reducer turns it off when both ears are held for
//! 5 s, on the way into setup.

use core::sync::atomic::{AtomicBool, Ordering};

use embassy_time::{Duration, Instant, Timer};
use esp_hal::gpio::Input;
use portable_atomic::AtomicU32;
use teddiebox_core::gesture::{Gesture, Holds};
use teddiebox_core::sounds::Sound;
use teddiebox_core::Event;

use crate::inputs;
use crate::storage::Mounted;

/// Left by setup mode before its restart, for the boot that turns offline
/// mode on. Only this exact word counts, for the reason
/// `teddiebox_core::setup_request` gives.
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static REQUEST: AtomicU32 = AtomicU32::new(0);
const TURN_ON: u32 = 0x0FF1_14E0;

/// Whether this boot follows setup mode turning offline mode on.
static TURNED_ON: AtomicBool = AtomicBool::new(false);

/// Whether offline mode is on. The net task reads it before it touches the
/// radio.
static ON: AtomicBool = AtomicBool::new(false);

/// Takes the request setup mode left into this boot. Called once, early.
pub(crate) fn take_request() {
    let word = REQUEST.swap(0, Ordering::Relaxed);
    TURNED_ON.store(word == TURN_ON, Ordering::Relaxed);
}

pub(crate) fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// What the box says as it starts: stock's "You've put me in offline mode"
/// once setup mode has turned it on, else the jingle.
pub(crate) fn startup_sound() -> Sound {
    if TURNED_ON.load(Ordering::Relaxed) {
        Sound::OfflineOn
    } else {
        Sound::Startup
    }
}

/// Reads offline mode from the card, turning it on first if setup mode
/// asked, and tells the reducer.
pub(crate) fn read(card: &Mounted) {
    let on = if TURNED_ON.load(Ordering::Relaxed) {
        if let Err(reason) = card.set_offline(true) {
            esp_println::println!("teddiebox: offline for this boot only — {reason}");
        }
        true
    } else {
        card.offline()
    };
    ON.store(on, Ordering::Relaxed);
    if on {
        esp_println::println!("teddiebox: offline — the radio stays off");
    }
    if inputs::INPUT_EVENTS.try_send(Event::Offline(on)).is_err() {
        esp_println::println!("teddiebox: offline mode not told — the queue is full");
    }
}

/// Turns offline mode on or off, on the card and for this boot.
pub(crate) fn set(card: &Mounted, on: bool) {
    if let Err(reason) = card.set_offline(on) {
        esp_println::println!("teddiebox: offline mode not kept — {reason}");
    }
    ON.store(on, Ordering::Relaxed);
}

/// Setup mode's half of the gesture: once one ear is held for 3 s, as on
/// stock, asks the next boot to turn offline mode on and restarts into it.
///
/// An ear already down when setup mode starts, held from the power-on that
/// asked for setup, counts only once let go and pressed again.
pub(crate) async fn watch_ears(ears: [&Input<'_>; 2]) -> ! {
    let mut holds = Holds::new();
    let mut was_down = ears.map(Input::is_low);
    let mut down = [None; 2];
    loop {
        Timer::after(Duration::from_millis(50)).await;
        let now = Instant::now().as_millis();
        for (ear, input) in ears.iter().enumerate() {
            let is_down = input.is_low();
            if is_down && !was_down[ear] {
                down[ear] = Some(now);
                holds.pressed(ear);
            } else if !is_down {
                down[ear] = None;
            }
            was_down[ear] = is_down;
        }
        if holds.check(down, now, false) == Some(Gesture::OneEar) {
            esp_println::println!("teddiebox: one ear held in setup — turning offline mode on");
            REQUEST.store(TURN_ON, Ordering::Relaxed);
            crate::drain_console();
            esp_hal::system::software_reset();
        }
    }
}
