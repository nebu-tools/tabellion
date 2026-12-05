//! A counting allocator, for a process that evaluates Typst under a
//! memory limit.
//!
//! Typst cannot be stopped from outside, so a caller that must bound an
//! evaluation's memory runs it in a child process whose global allocator
//! is [`Counting`], and calls [`limit_more`] there before it evaluates.
//! An allocation that would hold more than the limit fails; Rust then
//! prints `memory allocation of N bytes failed` and stops the process,
//! which the parent reads as the limit reached. Without a limit the
//! allocator only counts.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The heap the process may hold, in bytes; no limit unless one is set.
static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// The system allocator, counting what is held against [`LIMIT`].
pub struct Counting;

fn reserve(n: usize) -> bool {
    let limit = LIMIT.load(Ordering::Relaxed);
    let before = LIVE.fetch_add(n, Ordering::Relaxed);
    if limit != usize::MAX && before.saturating_add(n) > limit {
        LIVE.fetch_sub(n, Ordering::Relaxed);
        return false;
    }
    true
}

fn release(n: usize) {
    LIVE.fetch_sub(n, Ordering::Relaxed);
}

// SAFETY: every call is passed to `System` unchanged; the counting only
// decides whether to make it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !reserve(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller's contract for `alloc` holds for `System`.
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            release(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !reserve(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: as for `alloc`.
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            release(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from this allocator with `layout`.
        unsafe { System.dealloc(ptr, layout) };
        release(layout.size());
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old = layout.size();
        if new_size > old && !reserve(new_size - old) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller's contract for `realloc` holds for `System`.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if p.is_null() {
            if new_size > old {
                release(new_size - old);
            }
        } else if new_size < old {
            release(old - new_size);
        }
        p
    }
}

/// Lets the process hold `bytes` more than it holds now, and no more.
pub fn limit_more(bytes: u64) {
    let bytes = usize::try_from(bytes).unwrap_or(usize::MAX - 1);
    let now = LIVE.load(Ordering::Relaxed);
    LIMIT.store(
        now.saturating_add(bytes).min(usize::MAX - 1),
        Ordering::Relaxed,
    );
}

/// What a parent looks for in the child's error output.
pub const ALLOCATION_FAILED: &str = "memory allocation of";
