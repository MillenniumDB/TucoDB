//! Installs a browser/JS-backed clock into `hupaludb::platform::time` on `wasm32` builds so
//! `EXPLAIN ANALYZE` timings and rollback journal nonces use real `performance.now()` / `Date.now()`.

#[cfg(target_arch = "wasm32")]
pub fn install_js_clock() {
    use hupaludb::platform::time::{WasmClock, install_wasm_clock};
    use js_sys::{Date, Reflect};
    use wasm_bindgen::{JsCast, JsValue};
    use web_sys::Performance;

    fn monotonic_nanos() -> u64 {
        let global = js_sys::global();
        if let Ok(perf_val) = Reflect::get(&global, &JsValue::from_str("performance"))
            && let Ok(perf) = perf_val.dyn_into::<Performance>()
        {
            let ms = perf.now();
            if ms.is_finite() && ms >= 0.0 {
                return (ms * 1_000_000.0) as u64;
            }
        }
        unix_nanos()
    }

    fn unix_nanos() -> u64 {
        let ms = Date::now();
        if ms.is_finite() && ms >= 0.0 {
            (ms * 1_000_000.0) as u64
        } else {
            0
        }
    }

    let _ = install_wasm_clock(WasmClock {
        monotonic_nanos,
        unix_nanos,
    });
}

#[cfg(not(target_arch = "wasm32"))]
pub fn install_js_clock() {}
