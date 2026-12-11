//! Importing playlists from other apps: `/playlists/import/…`.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use bards_core::{
    EngineHandle, ImportOutcome, ImportReport, MissingReason, MissingTrack, SkipReason,
};
use bards_infra::AppleMusicImporter;
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::error::{ApiError, ErrorBody};
use crate::AppState;

/// Whole-library exports of large collections run to tens of megabytes.
const MAX_EXPORT_BYTES: usize = 256 * 1024 * 1024;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(import_apple_music))
        // Applies only to the routes above.
        .layer(DefaultBodyLimit::max(MAX_EXPORT_BYTES))
}

/// Imports playlists from an Apple Music library export.
///
/// Upload the XML written by Apple Music's *File → Library → Export
/// Library…* (or *Export Playlist…* as XML). Tracks are matched by file path,
/// so the music folder must be Apple Music's media folder or contain it.
/// Built-in playlists and folders are ignored; playlists whose name already
/// exists are skipped, so importing again is harmless. New playlists are
/// sequential.
#[utoipa::path(post, path = "/playlists/import/apple-music", tag = "playlists",
    request_body(content = String, content_type = "application/xml", description = "Apple Music library XML"),
    responses(
        (status = OK, body = ImportReportDto),
        (status = BAD_REQUEST, description = "Not an Apple Music export", body = ErrorBody),
        (status = PAYLOAD_TOO_LARGE, description = "Larger than 256 MiB"),
    ))]
async fn import_apple_music(
    State(engine): State<EngineHandle>,
    State(importer): State<AppleMusicImporter>,
    xml: Bytes,
) -> Result<Json<ImportReportDto>, ApiError> {
    // Parsing a large export is CPU-bound; keep it off the async workers.
    let imports = tokio::task::spawn_blocking(move || importer.parse(&xml))
        .await
        .map_err(|err| ApiError::BadRequest(format!("could not parse the export: {err}")))?
        .map_err(ApiError::invalid)?;
    let report = engine.import_playlists(imports).await?;
    Ok(Json(ImportReportDto::from(report)))
}

/// What happened to each playlist in the export, in export order.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = ImportReport)]
struct ImportReportDto {
    playlists: Vec<ImportedPlaylistDto>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
#[schema(as = ImportedPlaylist)]
enum ImportedPlaylistDto {
    Created {
        name: String,
        id: String,
        /// Tracks in the new playlist.
        tracks: usize,
        /// Tracks of the original playlist that could not be included.
        missing: Vec<MissingTrackDto>,
    },
    Skipped {
        name: String,
        reason: SkipReasonDto,
    },
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MissingTrack)]
struct MissingTrackDto {
    /// "Artist – Title" as known to the other app.
    track: String,
    reason: MissingReasonDto,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = MissingReason)]
enum MissingReasonDto {
    /// Streamed, cloud-only or not downloaded.
    NotLocal,
    OutsideMusicFolder,
    /// Unsupported format, or the library needs a rescan.
    NotInLibrary,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SkipReason)]
enum SkipReasonDto {
    AlreadyExists,
    NoPlayableTracks,
    InvalidName,
}

impl From<ImportReport> for ImportReportDto {
    fn from(report: ImportReport) -> Self {
        let playlists = report
            .playlists
            .into_iter()
            .map(|(name, outcome)| match outcome {
                ImportOutcome::Created {
                    id,
                    tracks,
                    missing,
                } => ImportedPlaylistDto::Created {
                    name,
                    id: id.to_string(),
                    tracks,
                    missing: missing.into_iter().map(MissingTrackDto::from).collect(),
                },
                ImportOutcome::Skipped(reason) => ImportedPlaylistDto::Skipped {
                    name,
                    reason: reason.into(),
                },
            })
            .collect();
        Self { playlists }
    }
}

impl From<MissingTrack> for MissingTrackDto {
    fn from(missing: MissingTrack) -> Self {
        Self {
            track: missing.label,
            reason: match missing.reason {
                MissingReason::NotLocal => MissingReasonDto::NotLocal,
                MissingReason::OutsideMusicFolder => MissingReasonDto::OutsideMusicFolder,
                MissingReason::NotInLibrary => MissingReasonDto::NotInLibrary,
            },
        }
    }
}

impl From<SkipReason> for SkipReasonDto {
    fn from(reason: SkipReason) -> Self {
        match reason {
            SkipReason::AlreadyExists => Self::AlreadyExists,
            SkipReason::NoPlayableTracks => Self::NoPlayableTracks,
            SkipReason::InvalidName => Self::InvalidName,
        }
    }
}
