//! HTTP server and composition root for Bard's Song.

mod api;
pub mod config;
pub mod discovery;
mod web;

use axum::extract::FromRef;
use axum::routing::get;
use axum::{Json, Router};
use bards_core::EngineHandle;
use bards_infra::AppleMusicImporter;

/// What request handlers can extract with `State<…>`.
#[derive(Debug, Clone)]
pub struct AppState {
    engine: EngineHandle,
    apple_music: AppleMusicImporter,
}

impl FromRef<AppState> for EngineHandle {
    fn from_ref(state: &AppState) -> Self {
        state.engine.clone()
    }
}

impl FromRef<AppState> for AppleMusicImporter {
    fn from_ref(state: &AppState) -> Self {
        state.apple_music.clone()
    }
}

/// Builds the complete HTTP application on top of a running engine.
///
/// Serves the API under `/api/v1`, its OpenAPI spec at
/// `/api/v1/openapi.json`, and the web UI at `/`.
pub fn app(engine: EngineHandle, apple_music: AppleMusicImporter) -> Router {
    let (api, spec) = api::router().split_for_parts();
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route(
            "/api/v1/openapi.json",
            get(move || async move { Json(spec) }),
        )
        .merge(api)
        .merge(web::router())
        .with_state(AppState {
            engine,
            apple_music,
        })
}
