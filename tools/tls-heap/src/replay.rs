//! A trace placed as esp-alloc would place it.
//!
//! The box's allocator is first fit, whose fragmentation no general bound
//! describes, so the trace is replayed through the same allocator. A block
//! the allocator placed in some region keeps its place in any larger one, so
//! the smallest region that holds the whole trace is where it reaches
//! highest, checked by replaying it in a region of that size.

use core::alloc::Layout;
use core::ptr::NonNull;
use std::collections::BTreeMap;

use linked_list_allocator::Heap;

use crate::trace::Event;

/// What `calloc` asks esp-alloc's heap for: the block, behind the 4-byte
/// size header esp-alloc's `malloc` keeps (`malloc_with_caps`), 4-aligned.
pub fn layout(bytes: usize) -> Layout {
    Layout::from_size_align(bytes + 4, 4).expect("block size")
}

/// The smallest region, in bytes, in which `events` never fails to allocate.
pub fn smallest_region(events: &[Event]) -> usize {
    let high = highest(events, 1 << 20).expect("the trace fits in a megabyte");
    // The top block may need the allocator's padding; grow until it fits.
    (high..)
        .step_by(4)
        .find(|&size| highest(events, size).is_some())
        .expect("a region that fits")
}

/// Replays `events` in a region of `size` bytes and returns how far into it
/// the blocks reached, or `None` if one did not fit.
fn highest(events: &[Event], size: usize) -> Option<usize> {
    // `u32`s, so the region starts 4-aligned as the box's does.
    let mut region = vec![0u32; size.div_ceil(4)];
    let bottom = region.as_mut_ptr().cast::<u8>();
    // SAFETY: the region is `size` bytes, owned here, and outlives the heap.
    let mut heap = unsafe { Heap::new(bottom, size) };
    let mut live: BTreeMap<usize, (NonNull<u8>, Layout)> = BTreeMap::new();
    let mut high = 0;
    for event in events {
        match *event {
            Event::Alloc { id, bytes } => {
                let layout = layout(bytes);
                let block = heap.allocate_first_fit(layout).ok()?;
                let end = block.as_ptr() as usize - bottom as usize + layout.size();
                high = high.max(end);
                live.insert(id, (block, layout));
            }
            Event::Free { id } => {
                let (block, layout) = live.remove(&id).expect("freed once");
                // SAFETY: allocated from this heap with this layout.
                unsafe { heap.deallocate(block, layout) };
            }
        }
    }
    Some(high)
}

/// The most bytes alive at once, as mbedtls asked for them.
pub fn requested_peak(events: &[Event]) -> usize {
    let mut sizes = BTreeMap::new();
    let (mut now, mut peak) = (0, 0);
    for event in events {
        match *event {
            Event::Alloc { id, bytes } => {
                sizes.insert(id, bytes);
                now += bytes;
                peak = peak.max(now);
            }
            Event::Free { id } => now -= sizes.remove(&id).expect("freed once"),
        }
    }
    peak
}

/// How many blocks are still alive after `events`.
pub fn live_at_end<'a>(events: impl Iterator<Item = &'a Event>) -> usize {
    let mut live = std::collections::BTreeSet::new();
    for event in events {
        match *event {
            Event::Alloc { id, .. } => {
                live.insert(id);
            }
            Event::Free { id } => {
                live.remove(&id);
            }
        }
    }
    live.len()
}
