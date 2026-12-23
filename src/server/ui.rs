//! Embedded Admin UI (compiled only with the `ui` feature).
//!
//! The static SPA assets are built by `npm run build` in `ui/` (which writes to `assets/ui/`)
//! and embedded at compile time via `include_bytes!`. The UI talks exclusively to the public `/v1/*`
//! REST API using the browser `fetch` client (`@tucodb/client`); it holds no server-side state.

use axum::Router;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;

const INDEX_HTML: &[u8] = include_bytes!("../../assets/ui/index.html");
const APP_JS: &[u8] = include_bytes!("../../assets/ui/app.js");
const STYLE_CSS: &[u8] = include_bytes!("../../assets/ui/style.css");

fn asset(body: &'static [u8], content_type: &'static str) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, HeaderValue::from_static(content_type))],
        body,
    )
        .into_response()
}

async fn index() -> Response {
    asset(INDEX_HTML, "text/html; charset=utf-8")
}

/// Redirect `/ui` to `/ui/` so the page's relative asset URLs resolve under `/ui/`.
async fn redirect() -> Redirect {
    Redirect::to("/ui/")
}

async fn app_js() -> Response {
    asset(APP_JS, "application/javascript; charset=utf-8")
}

async fn style_css() -> Response {
    asset(STYLE_CSS, "text/css; charset=utf-8")
}

/// Routes serving the embedded Admin UI under `/ui`. Generic over the router state so it can be
/// merged into the stateful API router (the UI handlers themselves use no state).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/ui", get(redirect))
        .route("/ui/", get(index))
        .route("/ui/app.js", get(app_js))
        .route("/ui/style.css", get(style_css))
}
