//! Versioned JSON API (`/api/v1`) shared by every controller.
//!
//! Each resource module owns its handlers and DTOs. DTOs are separate from
//! domain types so the wire format can evolve independently of the core
//! model; requests are parsed into validated domain types at this boundary.
//!
//! Routes are registered with `utoipa_axum::routes!`, which records each
//! handler's `#[utoipa::path]` documentation as it registers the route, so the
//! published OpenAPI spec cannot drift from the routes actually served.

mod covers;
mod error;
mod events;
mod import;
mod library;
mod player;
mod playlists;

use crate::AppState;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

/// Top-level OpenAPI metadata; paths and schemas come from the routers.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Bard's Song API",
        description = "Control a Bard's Song music server: library, playlists and playback. \
                       Live state is pushed over `GET /api/v1/events` (Server-Sent Events)."
    ),
    tags(
        (name = "library", description = "Indexed music files"),
        (name = "playlists", description = "Playlist management"),
        (name = "player", description = "Playback control and live status"),
    )
)]
struct ApiDoc;

/// The API routes under `/api/v1`, with their OpenAPI documentation.
pub fn router() -> OpenApiRouter<AppState> {
    let resources = OpenApiRouter::new()
        .merge(library::router())
        .merge(playlists::router())
        .merge(covers::router())
        .merge(import::router())
        .merge(player::router())
        .merge(events::router());
    OpenApiRouter::with_openapi(ApiDoc::openapi()).nest("/api/v1", resources)
}
