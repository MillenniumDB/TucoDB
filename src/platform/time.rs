//! Monotonic and wall-clock time helpers that avoid panicking on `wasm32-unknown-unknown`.
//!
//! On native targets these delegate directly to [`std::time::Instant`] and
//! [`std::time::SystemTime`]. On `wasm32` targets `std::time::Instant::now()` and
//! `SystemTime::now()` panic unconditionally, so hosts (such as `bindings/wasm`) can register
//! JS-backed clocks via `install_wasm_clock` (on `wasm32`), falling back to a non-panicking monotonic
//! stub when no host clock is installed.

#[cfg(not(target_arch = "wasm32"))]
pub use std::time::Instant;

/// Returns current wall-clock time as nanoseconds since the Unix epoch, or `0` if unavailable.
#[cfg(not(target_arch = "wasm32"))]
pub fn unix_nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::sync::OnceLock;
    use std::time::Duration;

    /// Host-supplied clock callbacks for `wasm32` builds (e.g. backed by `performance.now()`
    /// and `Date.now()` in a browser Worker).
    #[derive(Debug, Clone, Copy)]
    pub struct WasmClock {
        /// Monotonic timestamp in nanoseconds.
        pub monotonic_nanos: fn() -> u64,
        /// Wall-clock timestamp in nanoseconds since the Unix epoch.
        pub unix_nanos: fn() -> u64,
    }

    static WASM_CLOCK: OnceLock<WasmClock> = OnceLock::new();

    /// Installs the global `wasm32` clock provider. Returns `true` if installed, or `false` if a
    /// clock was already registered.
    pub fn install_wasm_clock(clock: WasmClock) -> bool {
        WASM_CLOCK.set(clock).is_ok()
    }

    /// Monotonic timestamp compatible with [`std::time::Instant::now`] and [`Instant::elapsed`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub struct Instant(u64);

    impl Instant {
        #[inline]
        pub fn now() -> Self {
            let nanos = WASM_CLOCK.get().map_or(0, |c| (c.monotonic_nanos)());
            Self(nanos)
        }

        #[inline]
        pub fn elapsed(&self) -> Duration {
            Duration::from_nanos(Self::now().0.saturating_sub(self.0))
        }
    }

    /// Returns current wall-clock time as nanoseconds since the Unix epoch, or `0` when no
    /// host clock has been installed.
    #[inline]
    pub fn unix_nanos() -> u64 {
        WASM_CLOCK.get().map_or(0, |c| (c.unix_nanos)())
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm::{Instant, WasmClock, install_wasm_clock, unix_nanos};
