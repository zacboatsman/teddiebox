//! mbedtls's allocations, recorded in order.
//!
//! mbedtls takes every byte it uses through one `calloc`/`free` pair, which
//! the firmware and this tool both set. Here they record each call and pass
//! it on to the C library.

use core::ffi::c_void;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// One call, in the order mbedtls made it.
#[derive(Clone, Copy)]
pub enum Event {
    /// `calloc` returned block `id`, of `bytes`.
    Alloc { id: usize, bytes: usize },
    /// Block `id` was freed.
    Free { id: usize },
}

struct Recorder {
    events: Vec<Event>,
    /// Blocks alive, by address.
    live: BTreeMap<usize, usize>,
    next: usize,
    /// While set, calls are served but not recorded; see [`unrecorded`].
    paused: bool,
    unrecorded: BTreeSet<usize>,
}

static RECORDER: Mutex<Recorder> = Mutex::new(Recorder {
    events: Vec::new(),
    live: BTreeMap::new(),
    next: 0,
    paused: false,
    unrecorded: BTreeSet::new(),
});

/// Routes mbedtls's allocations through the recorder, from now on.
pub fn install() {
    // SAFETY: both functions have the signatures mbedtls expects, and no
    // mbedtls state exists yet whose blocks came from another allocator.
    let ret =
        unsafe { mbedtls_rs::sys::mbedtls_platform_set_calloc_free(Some(calloc), Some(free)) };
    assert_eq!(ret, 0, "mbedtls_platform_set_calloc_free");
}

/// Takes the events recorded since the last call.
pub fn take() -> Vec<Event> {
    std::mem::take(&mut lock().events)
}

/// Runs `f` with its allocations served but not recorded.
///
/// For work the box does without the heap: the RSA peripheral's arithmetic,
/// done here in software. Every block `f` allocates must be freed before it
/// returns.
pub fn unrecorded<R>(f: impl FnOnce() -> R) -> R {
    lock().paused = true;
    let result = f();
    let mut recorder = lock();
    recorder.paused = false;
    assert!(
        recorder.unrecorded.is_empty(),
        "an unrecorded block outlived its scope"
    );
    result
}

fn lock() -> std::sync::MutexGuard<'static, Recorder> {
    RECORDER.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    // SAFETY: the C library's `calloc` takes any arguments.
    let p = unsafe { libc_calloc(n, size) };
    if p.is_null() {
        return p;
    }
    let mut recorder = lock();
    if recorder.paused {
        recorder.unrecorded.insert(p as usize);
    } else {
        let id = recorder.next;
        recorder.next += 1;
        recorder.live.insert(p as usize, id);
        recorder.events.push(Event::Alloc {
            id,
            bytes: n * size,
        });
    }
    p
}

unsafe extern "C" fn free(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    let mut recorder = lock();
    if !recorder.unrecorded.remove(&(p as usize)) {
        assert!(!recorder.paused, "a recorded block freed while unrecorded");
        let id = recorder
            .live
            .remove(&(p as usize))
            .expect("mbedtls freed a block it did not allocate");
        recorder.events.push(Event::Free { id });
    }
    drop(recorder);
    // SAFETY: `p` came from `libc_calloc` and is freed once.
    unsafe { libc_free(p) };
}

extern "C" {
    #[link_name = "calloc"]
    fn libc_calloc(n: usize, size: usize) -> *mut c_void;
    #[link_name = "free"]
    fn libc_free(p: *mut c_void);
}
