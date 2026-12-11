//! Static web UI, embedded in the binary.
//!
//! The UI talks to the server exclusively through the public `/api/v1` API,
//! exactly as any other controller (e.g. a mobile app) would.

use axum::Router;
use axum::http::header;
use axum::routing::get;

/// `(url path, content type, contents)` for every embedded asset.
const ASSETS: &[(&str, &str, &str)] = &[
    (
        "/",
        "text/html; charset=utf-8",
        include_str!("../static/index.html"),
    ),
    (
        "/api.js",
        "text/javascript",
        include_str!("../static/api.js"),
    ),
    (
        "/app.js",
        "text/javascript",
        include_str!("../static/app.js"),
    ),
    (
        "/style.css",
        "text/css",
        include_str!("../static/style.css"),
    ),
];

pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    ASSETS
        .iter()
        .fold(Router::new(), |router, &(path, content_type, body)| {
            router.route(
                path,
                get(move || async move { ([(header::CONTENT_TYPE, content_type)], body) }),
            )
        })
}
