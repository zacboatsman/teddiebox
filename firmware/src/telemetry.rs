//! The box's telemetry (see `teddiebox_core::telemetry`): the media task
//! records what happens in a batch of stock's size, and the net task sends
//! the batch while a connection is up, on a connection of its own, as stock
//! does. What does not fit before the next connection is dropped.

use core::cell::RefCell;

use critical_section::Mutex as CsMutex;
use embassy_net::Stack;
use embassy_time::Instant;
use teddiebox_cloud::rtnl::{self, Entry};
use teddiebox_core::heapless::Vec;
use teddiebox_core::telemetry::Telemetry;
use teddiebox_core::{Action, Event};

use crate::tls;

struct Batch {
    frames: Vec<u8, { rtnl::BATCH }>,
    sequence: u32,
    /// Entries dropped since the last send, for the console.
    dropped: u32,
}

static MAPPER: CsMutex<RefCell<Telemetry>> = CsMutex::new(RefCell::new(Telemetry::new()));
static BATCH: CsMutex<RefCell<Batch>> = CsMutex::new(RefCell::new(Batch {
    frames: Vec::new(),
    sequence: 0,
    dropped: 0,
}));

/// Records what `event`, which led to `actions`, tells teddyCloud.
pub(crate) fn note(event: Event, actions: &[Action]) {
    if !crate::telemetry_on() {
        return;
    }
    let entries = critical_section::with(|cs| MAPPER.borrow_ref_mut(cs).note(event, actions));
    for entry in entries {
        record(entry);
    }
}

/// Records one entry, if the batch has room for it.
pub(crate) fn record(entry: Entry) {
    if !crate::telemetry_on() {
        return;
    }
    let uptime = Instant::now().as_millis();
    critical_section::with(|cs| {
        let mut batch = BATCH.borrow_ref_mut(cs);
        let sequence = batch.sequence;
        let mut frame = [0u8; rtnl::MAX_FRAME];
        let fits = rtnl::frame(entry, uptime, sequence, &mut frame)
            .ok()
            .is_some_and(|n| batch.frames.extend_from_slice(&frame[..n]).is_ok());
        if fits {
            batch.sequence = sequence.wrapping_add(1);
        } else {
            batch.dropped += 1;
        }
    });
}

/// Sends the batch to `server`, after the session start stock opens each
/// connection with. Net task, connection up.
pub(crate) async fn flush(client: &tls::Client, stack: &Stack<'_>, server: &str) {
    if critical_section::with(|cs| BATCH.borrow_ref(cs).frames.is_empty()) {
        return;
    }
    let mut start = [0u8; rtnl::MAX_FRAME];
    let start_len = rtnl::frame(
        Entry::SessionStart,
        Instant::now().as_millis(),
        0,
        &mut start,
    )
    .expect("a session start fits a frame");
    let mut started = false;
    let mut sent = 0;
    let result = tls::send_raw(client, stack, server, &mut |chunk| {
        if !started {
            started = true;
            chunk[..start_len].copy_from_slice(&start[..start_len]);
            return start_len;
        }
        critical_section::with(|cs| {
            let batch = BATCH.borrow_ref(cs);
            let rest = &batch.frames[sent..];
            let n = rest.len().min(chunk.len());
            chunk[..n].copy_from_slice(&rest[..n]);
            sent += n;
            n
        })
    })
    .await;
    let dropped = critical_section::with(|cs| {
        let mut batch = BATCH.borrow_ref_mut(cs);
        if result.is_ok() {
            // Entries recorded while this ran stay for the next send.
            let left = batch.frames.len() - sent;
            batch.frames.copy_within(sent.., 0);
            batch.frames.truncate(left);
        }
        core::mem::take(&mut batch.dropped)
    });
    match result {
        Ok(()) => esp_println::println!(
            "teddiebox: telemetry sent {sent} bytes{}",
            if dropped > 0 {
                " — some did not fit"
            } else {
                ""
            }
        ),
        Err(e) => esp_println::println!("teddiebox: telemetry not sent — {e:?}"),
    }
}
