//! Poison-tolerant locking.
//!
//! A `std` lock is poisoned when a thread panics while holding it; every later `.unwrap()` on it
//! panics again. On cleanup paths (rollback, `Drop`) that turns one panic into a panic inside a
//! destructor during unwinding, which aborts the whole process (and any Python/Node host).
//!
//! These helpers recover the guard and clear the poison flag. Use them only where that is sound:
//! for small bookkeeping structures that every critical section leaves consistent, and on paths
//! that overwrite the protected state wholesale (rollback, reload). Page frames are different:
//! a poisoned frame lock means its bytes may be half-modified, and `BufferManager` tracks that
//! with the poison flag itself (see `BufferManager::get_page`).

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Locks `m`, recovering (and un-poisoning) it if a previous holder panicked.
pub fn lock_recover<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| {
        m.clear_poison();
        poisoned.into_inner()
    })
}

/// Read-locks `l`, recovering (and un-poisoning) it if a previous writer panicked.
pub fn read_recover<T: ?Sized>(l: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(|poisoned| {
        l.clear_poison();
        poisoned.into_inner()
    })
}

/// Write-locks `l`, recovering (and un-poisoning) it if a previous writer panicked.
pub fn write_recover<T: ?Sized>(l: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(|poisoned| {
        l.clear_poison();
        poisoned.into_inner()
    })
}
