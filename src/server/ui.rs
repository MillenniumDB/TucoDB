//! Embedded web UI (compiled only with the `ui` feature).
//!
//! The files of `ui/` are embedded at compile time by `build.rs`. The page talks only to the public
//! `/v1/*` API; it holds no server-side state.

use axum::Router;
use axum::extract::Path;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;

/// `(path under /ui/, is it stored gzipped, contents)`, sorted by path before compression.
static FILES: &[(&str, bool, &[u8])] = include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));

/// The WebAssembly engine, which is there only if it was built before the binary.
const ENGINE: &str = "vendor/tucodb/pkg/tucodb_wasm_bg.wasm";

/// Whether the UI can also run databases in the browser.
pub fn has_browser_engine() -> bool {
    FILES.iter().any(|(path, ..)| *path == ENGINE)
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "qm" | "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn serve(path: &str) -> Response {
    let Some((_, gzipped, bytes)) = FILES.iter().find(|(name, ..)| *name == path) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let mut resp = (StatusCode::OK, *bytes).into_response();
    let headers = resp.headers_mut();
    let mut set = |name: HeaderName, value: &'static str| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    set(header::CONTENT_TYPE, content_type(path));
    // A new binary may bring new files under the same names.
    set(header::CACHE_CONTROL, "no-cache");
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Cross-origin isolation gives the page SharedArrayBuffer, which lets Stop interrupt a query
    // that is running in the browser's engine.
    set(
        HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    );
    set(
        HeaderName::from_static("cross-origin-embedder-policy"),
        "credentialless",
    );
    if *gzipped {
        set(header::CONTENT_ENCODING, "gzip");
    }
    resp
}

/// Routes serving the web UI under `/ui`. Generic over the router state so it can be merged into the
/// stateful API router (the UI handlers themselves use no state).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        // The page's relative URLs only resolve under `/ui/`.
        .route("/ui", get(|| async { Redirect::to("/ui/") }))
        .route("/ui/", get(|| async { serve("index.html") }))
        .route(
            "/ui/{*path}",
            get(|Path(path): Path<String>| async move { serve(&path) }),
        )
}
