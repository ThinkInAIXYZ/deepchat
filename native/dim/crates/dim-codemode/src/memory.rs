use rquickjs::allocator::{Allocator, RustAllocator};
use std::{
    alloc::Layout,
    mem, ptr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const ALLOC_ALIGN: usize = mem::align_of::<u64>();
const ALLOC_HEADER_BYTES: usize = if mem::size_of::<usize>() < ALLOC_ALIGN {
    ALLOC_ALIGN
} else {
    mem::size_of::<usize>()
};

fn rounded_bytes(size: usize) -> Option<usize> {
    let aligned = size.checked_add(ALLOC_ALIGN - 1)? & !(ALLOC_ALIGN - 1);
    let total = aligned.checked_add(ALLOC_HEADER_BYTES)?;
    Layout::from_size_align(total, ALLOC_ALIGN).ok()?;
    Some(aligned)
}

pub(crate) struct SharedMemoryBudget {
    used_bytes: AtomicUsize,
    limit_bytes: usize,
}

impl SharedMemoryBudget {
    pub(crate) fn new(limit_bytes: usize) -> Self {
        Self {
            used_bytes: AtomicUsize::new(0),
            limit_bytes,
        }
    }

    fn try_reserve(&self, bytes: usize) -> bool {
        if bytes == 0 {
            return true;
        }
        let mut current = self.used_bytes.load(Ordering::Relaxed);
        loop {
            let Some(next) = current.checked_add(bytes) else {
                return false;
            };
            if next > self.limit_bytes {
                return false;
            }
            match self.used_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    fn release(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let previous = self.used_bytes.fetch_sub(bytes, Ordering::AcqRel);
        debug_assert!(
            previous >= bytes,
            "shared memory budget underflow: released {bytes} with {previous} reserved"
        );
    }
}

pub(crate) struct BoundedAllocator {
    budget: Arc<SharedMemoryBudget>,
}

impl BoundedAllocator {
    pub(crate) fn new(budget: Arc<SharedMemoryBudget>) -> Self {
        Self { budget }
    }

    unsafe fn reconcile_fresh(&self, ptr: *mut u8, expected: usize) -> *mut u8 {
        if ptr.is_null() {
            self.budget.release(expected);
            return ptr::null_mut();
        }
        // SAFETY: ptr is non-null and was just returned by RustAllocator.
        let actual = unsafe { RustAllocator::usable_size(ptr) };
        if actual > expected {
            if !self.budget.try_reserve(actual - expected) {
                // SAFETY: ptr was allocated by RustAllocator and has not been shared.
                unsafe { RustAllocator.dealloc(ptr) };
                self.budget.release(expected);
                return ptr::null_mut();
            }
        } else if actual < expected {
            self.budget.release(expected - actual);
        }
        ptr
    }
}

// SAFETY: Every returned non-null pointer comes directly from RustAllocator with its alignment,
// size, and usable_size contract intact; null is returned whenever the shared budget is exhausted.
unsafe impl Allocator for BoundedAllocator {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        let Some(expected) = rounded_bytes(size) else {
            return ptr::null_mut();
        };
        if !self.budget.try_reserve(expected) {
            return ptr::null_mut();
        }
        let ptr = RustAllocator.alloc(size);
        // SAFETY: ptr is either null or freshly returned by RustAllocator::alloc.
        unsafe { self.reconcile_fresh(ptr, expected) }
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        if count == 0 || size == 0 {
            return ptr::null_mut();
        }
        let Some(total) = count.checked_mul(size) else {
            return ptr::null_mut();
        };
        let Some(expected) = rounded_bytes(total) else {
            return ptr::null_mut();
        };
        if !self.budget.try_reserve(expected) {
            return ptr::null_mut();
        }
        let ptr = RustAllocator.calloc(count, size);
        // SAFETY: ptr is either null or freshly returned by RustAllocator::calloc.
        unsafe { self.reconcile_fresh(ptr, expected) }
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        // SAFETY: caller guarantees ptr was allocated by this allocator via RustAllocator.
        let size = unsafe { RustAllocator::usable_size(ptr) };
        // SAFETY: caller guarantees ptr is valid and owned by RustAllocator.
        unsafe { RustAllocator.dealloc(ptr) };
        self.budget.release(size);
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        if ptr.is_null() {
            return self.alloc(new_size);
        }
        if new_size == 0 {
            // SAFETY: caller guarantees non-null ptr was allocated by this allocator.
            unsafe { self.dealloc(ptr) };
            return ptr::null_mut();
        }
        let Some(expected_new) = rounded_bytes(new_size) else {
            return ptr::null_mut();
        };
        // SAFETY: caller guarantees non-null ptr was allocated by this allocator via RustAllocator.
        let old = unsafe { RustAllocator::usable_size(ptr) };
        let extra = expected_new.saturating_sub(old);
        if !self.budget.try_reserve(extra) {
            return ptr::null_mut();
        }
        // SAFETY: ptr came from RustAllocator and new_size passed Layout validation in rounded_bytes.
        let res = unsafe { RustAllocator.realloc(ptr, new_size) };
        if res.is_null() {
            self.budget.release(extra);
            return ptr::null_mut();
        }
        // SAFETY: res is non-null and was returned by RustAllocator::realloc.
        let actual_new = unsafe { RustAllocator::usable_size(res) };
        let reserved = old + extra;
        if actual_new < reserved {
            self.budget.release(reserved - actual_new);
        } else if actual_new > reserved {
            self.budget
                .used_bytes
                .fetch_add(actual_new - reserved, Ordering::AcqRel);
        }
        res
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        // SAFETY: caller guarantees ptr was allocated by this allocator via RustAllocator.
        unsafe { RustAllocator::usable_size(ptr) }
    }
}
