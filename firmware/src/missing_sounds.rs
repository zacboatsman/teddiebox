//! Fetching the box's language's missing system sounds, as stock does: each is
//! asked for like a figure's story, by its path, one at a time while the box is
//! idle.

use core::cell::Cell;
use core::sync::atomic::Ordering;

use critical_section::Mutex as CsMutex;
use teddiebox_core::plate::Placed;
use teddiebox_core::sounds::{content_directory, Missing};

use crate::storage::Mounted;
use crate::{FetchRequest, FETCH_REQUEST, NET_GET, NET_REQUEST, REQUEST_NONE};

/// The sounds still to ask for, and the one asked for, until its download
/// ends.
static MISSING: CsMutex<Cell<(Missing, Option<u64>)>> =
    CsMutex::new(Cell::new((Missing::NONE, None)));

/// Lists the sounds the box's language lacks on `card`. Media task, once the
/// card's config is read.
pub(crate) fn list(card: &Mounted) {
    let directory = content_directory(crate::language());
    let missing = Missing::of(|id| {
        card.audio_length(directory, id)
            .is_some_and(|length| length > 0)
    });
    critical_section::with(|cs| MISSING.borrow(cs).set((missing, None)));
}

/// Asks for the next missing sound, if the box has a network to ask on, is
/// idle, and nothing else uses the network. Media task, every pass.
pub(crate) fn maybe_fetch(configured: bool, placed: &Placed) {
    if !configured
        || placed.figure().is_some()
        || crate::offline::is_on()
        || !crate::STARTUP_SOUNDED.load(Ordering::Relaxed)
        || crate::ANNOUNCING.load(Ordering::Relaxed)
        || crate::PLAYING.load(Ordering::Relaxed)
        || NET_REQUEST.load(Ordering::Relaxed) != REQUEST_NONE
    {
        return;
    }
    let asked = critical_section::with(|cs| {
        let cell = MISSING.borrow(cs);
        let (mut missing, asked) = cell.get();
        if asked.is_some() {
            return None;
        }
        let id = missing.take_next()?;
        let ruid = u64::from(content_directory(crate::language())) << 32 | u64::from(id);
        cell.set((missing, Some(ruid)));
        *FETCH_REQUEST.borrow_ref_mut(cs) = Some(FetchRequest { ruid, token: None });
        Some(ruid)
    });
    if let Some(ruid) = asked {
        esp_println::println!("teddiebox: sounds fetching the missing {ruid:016X}");
        NET_REQUEST.store(NET_GET, Ordering::Relaxed);
    }
}

/// The download for `ruid` ended, so the next sound may be asked for.
pub(crate) fn ended(ruid: u64) {
    critical_section::with(|cs| {
        let cell = MISSING.borrow(cs);
        let (missing, asked) = cell.get();
        if asked == Some(ruid) {
            cell.set((missing, None));
        }
    });
}
