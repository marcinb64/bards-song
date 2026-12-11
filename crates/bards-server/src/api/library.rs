//! The music library: `/tracks` and `/library/rescan`.

use axum::Json;
use axum::extract::State;
use bards_core::{EngineHandle, LibrarySummary, Track};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::error::{ApiError, ErrorBody};
use crate::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_tracks))
        .routes(routes!(rescan))
}

/// All playable tracks in the music folder, ordered by path.
#[utoipa::path(get, path = "/tracks", tag = "library",
    responses((status = OK, body = [TrackDto]), (status = SERVICE_UNAVAILABLE, body = ErrorBody)))]
async fn list_tracks(State(engine): State<EngineHandle>) -> Result<Json<Vec<TrackDto>>, ApiError> {
    let tracks = engine.list_tracks().await?;
    Ok(Json(tracks.iter().map(TrackDto::from).collect()))
}

/// Re-reads the music folder; responds once the scan has finished.
///
/// Concurrent requests share one scan. Playlists keep tracks whose files
/// disappeared; they are skipped during playback.
#[utoipa::path(post, path = "/library/rescan", tag = "library",
    responses(
        (status = OK, body = SummaryDto),
        (status = INTERNAL_SERVER_ERROR, description = "The music folder could not be read; the previous library is kept", body = ErrorBody),
    ))]
async fn rescan(State(engine): State<EngineHandle>) -> Result<Json<SummaryDto>, ApiError> {
    let summary = engine.rescan().await?;
    Ok(Json(SummaryDto::from(summary)))
}

/// How the library changed in a rescan.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibrarySummary)]
struct SummaryDto {
    /// Tracks in the library after the scan.
    tracks: usize,
    added: usize,
    removed: usize,
}

impl From<LibrarySummary> for SummaryDto {
    fn from(summary: LibrarySummary) -> Self {
        Self {
            tracks: summary.tracks,
            added: summary.added,
            removed: summary.removed,
        }
    }
}

/// A playable audio file.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = Track)]
pub(super) struct TrackDto {
    /// Stable identifier, derived from the path.
    #[schema(example = "ab78a47af74c76e6")]
    id: String,
    /// Path relative to the music folder, `/`-separated.
    #[schema(example = "tavern/jig.mp3")]
    path: String,
    /// From the file's tags, or its name when untagged.
    title: String,
    artist: Option<String>,
    album: Option<String>,
    /// As tagged; clients usually fall back to `artist` when absent.
    album_artist: Option<String>,
    disc_number: Option<u32>,
    track_number: Option<u32>,
    duration_secs: Option<u64>,
}

impl From<&Track> for TrackDto {
    fn from(track: &Track) -> Self {
        let info = track.info();
        Self {
            id: track.id().to_string(),
            path: track.path().to_string(),
            title: track.title().to_owned(),
            artist: info.artist.clone(),
            album: info.album.clone(),
            album_artist: info.album_artist.clone(),
            disc_number: info.disc_number,
            track_number: info.track_number,
            duration_secs: info.duration.map(|d| d.as_secs()),
        }
    }
}
