//! The heap, in two, so that what cannot survive running out never shares
//! memory with what can fill it.
//!
//! | Heap | Holds | When it is full |
//! |---|---|---|
//! | Rust | esp-rtos's tasks, queues and locks, esp-radio's Rust objects | panic |
//! | C | the Wi-Fi driver, its frame buffers, and mbedtls | a frame is dropped, a request or a handshake fails |
//!
//! The Rust heap is `esp_alloc::HEAP`, the global allocator. The C heap is
//! this module's: it provides the C allocation functions that esp-radio's
//! driver adapter, the driver's own libraries and mbedtls call, in place of
//! esp-alloc's `compat` ones, which are off.
//!
//! The driver tests what every allocation returns, but one: while a scan
//! takes beacons, it copies each one's elements (`cnx_update_bss_more`) and
//! writes through the copy unchecked. A scan therefore runs only while the
//! network is down, when the C heap holds no frames in flight and no TLS
//! session (see `net::Radio::scan`).

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;

use esp_alloc::{EspHeap, HeapRegion, MemoryCapability};

/// Bytes for the Rust heap: the most esp-rtos and esp-radio hold at once,
/// 15,236, and a second driver task stack, 6,676 with its alignment, for
/// the first fit allocator's placement while one driver stops and the next
/// starts.
pub const RUST: usize = 22_016;

/// Bytes the driver allocates while it starts, all of which it holds until
/// it stops, counted from the linked driver's allocation sites. Frames it
/// receives and sends come on top.
const DRIVER: usize = 27_520;

/// Bytes mbedtls needs at its peak, as `just tls-heap` measures it: a full
/// handshake while the last session is still held.
const TLS: usize = 38_132;

/// Bytes for the C heap: what the single heap had, 88 KiB, but for Rust's.
/// The driver and mbedtls's peak fit beside each other, and frames have
/// what they leave.
pub const C: usize = 88 * 1024 - RUST;

const _: () = assert!(
    C >= DRIVER + TLS,
    "mbedtls's peak must fit beside the driver"
);

/// What esp-alloc's `malloc` puts before each block: the block's size, which
/// `free` needs and C does not pass.
const HEADER: usize = 4;

static C_HEAP: EspHeap = EspHeap::empty();

#[repr(C, align(8))]
struct Memory(UnsafeCell<[u8; C]>);

// SAFETY: the bytes are reached only through `C_HEAP`, whose mutex
// serialises every access.
unsafe impl Sync for Memory {}

static C_MEMORY: Memory = Memory(UnsafeCell::new([0; C]));

/// Sets up both heaps. Once, before anything allocates.
pub fn init() {
    esp_alloc::heap_allocator!(size: RUST);
    // SAFETY: `C_MEMORY` is handed over once, here, and nothing else
    // reaches it.
    unsafe {
        C_HEAP.add_region(HeapRegion::new(
            C_MEMORY.0.get().cast(),
            C,
            MemoryCapability::Internal.into(),
        ));
    }
}

/// Prints each heap's peak use, its size, and what is in use now.
///
/// With the stack report, by the `stack` console command and by the setup
/// portal.
pub fn report() {
    for (name, stats) in [("rust", esp_alloc::HEAP.stats()), ("c", C_HEAP.stats())] {
        esp_println::println!(
            "teddiebox: heap {name} peak {} of {} bytes, {} in use",
            stats.max_usage,
            stats.size,
            stats.current_usage
        );
    }
}

/// The most the C heap has held at once, in bytes.
pub fn c_peak() -> usize {
    C_HEAP.stats().max_usage
}

/// Bytes free in the C heap, which mbedtls shares with the driver.
pub fn c_free() -> usize {
    C_HEAP.free()
}

fn allocate(size: usize) -> *mut u8 {
    let Some(total) = size.checked_add(HEADER) else {
        return core::ptr::null_mut();
    };
    // SAFETY: the alignment is a power of two and `total` was checked for
    // overflow.
    let layout = unsafe { Layout::from_size_align_unchecked(total, HEADER) };
    // SAFETY: a non-zero size; every C heap block has this layout.
    let ptr = unsafe { C_HEAP.alloc_caps(MemoryCapability::Internal.into(), layout) };
    if ptr.is_null() {
        return ptr;
    }
    // SAFETY: the block is `total` bytes, and `HEADER` of them hold its size.
    unsafe {
        ptr.cast::<usize>().write(total);
        ptr.add(HEADER)
    }
}

/// The size `allocate` was asked for, from the header before `ptr`.
///
/// # Safety
///
/// `ptr` came from [`allocate`] and is not yet freed.
unsafe fn requested(ptr: *mut u8) -> usize {
    // SAFETY: the caller's; the header is the block's first bytes.
    unsafe { ptr.sub(HEADER).cast::<usize>().read() - HEADER }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn malloc(size: usize) -> *mut u8 {
    allocate(size)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn malloc_internal(size: usize) -> *mut u8 {
    allocate(size)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn calloc(number: u32, size: usize) -> *mut u8 {
    let Some(total) = (number as usize).checked_mul(size) else {
        return core::ptr::null_mut();
    };
    let ptr = allocate(total);
    if !ptr.is_null() {
        // SAFETY: the block holds `total` bytes.
        unsafe { ptr.write_bytes(0, total) };
    }
    ptr
}

#[unsafe(no_mangle)]
unsafe extern "C" fn calloc_internal(number: u32, size: usize) -> *mut u8 {
    // SAFETY: the same function, with the same contract.
    unsafe { calloc(number, size) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn realloc(ptr: *mut u8, size: usize) -> *mut u8 {
    let new = allocate(size);
    if !new.is_null() && !ptr.is_null() {
        // SAFETY: both blocks hold at least the bytes copied, and are
        // distinct.
        unsafe {
            new.copy_from_nonoverlapping(ptr, requested(ptr).min(size));
            free(ptr);
        }
    }
    new
}

#[unsafe(no_mangle)]
unsafe extern "C" fn realloc_internal(ptr: *mut u8, size: usize) -> *mut u8 {
    // SAFETY: the same function, with the same contract.
    unsafe { realloc(ptr, size) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn free(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` came from `allocate`, whose block starts `HEADER`
    // bytes before it with its size.
    unsafe {
        let block = ptr.sub(HEADER);
        let total = block.cast::<usize>().read();
        C_HEAP.dealloc(block, Layout::from_size_align_unchecked(total, HEADER));
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn free_internal(ptr: *mut u8) {
    // SAFETY: the same function, with the same contract.
    unsafe { free(ptr) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn get_free_internal_heap_size() -> usize {
    C_HEAP.free()
}
