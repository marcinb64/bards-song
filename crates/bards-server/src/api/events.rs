//! Live updates for controllers: `/events` (Server-Sent Events).
//!
//! Each connection first receives the current state, then every change, as
//! `event: status` messages carrying the same JSON as `GET /player`. Commands
//! still go through the REST endpoints; this stream is read-only.

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use bards_core::EngineHandle;
use tokio_stream::wrappers::WatchStream;
use tokio_stream::{Stream, StreamExt};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::player::StatusDto;
use crate::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(events))
}

/// Server-Sent Events stream of player status changes.
///
/// Sends `event: status` with the current status on connect and after every
/// change; the `data` is the same JSON as `GET /player`. The stream ends
/// when the server shuts down.
#[utoipa::path(get, path = "/events", tag = "player",
    responses((status = OK, content_type = "text/event-stream", body = StatusDto)))]
async fn events(
    State(engine): State<EngineHandle>,
) -> Sse<impl Stream<Item = Result<Event, axum::Error>>> {
    let updates = WatchStream::new(engine.watch_status()).map(|status| {
        Event::default()
            .event("status")
            .json_data(StatusDto::from(&status))
    });
    Sse::new(updates).keep_alive(KeepAlive::default())
}
