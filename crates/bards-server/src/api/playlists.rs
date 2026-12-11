//! Playlist management: `/playlists`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use bards_core::{EngineHandle, PlaybackMode, Playlist, PlaylistId, PlaylistName, PlaylistSpec};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::error::{ApiError, ErrorBody};
use crate::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_playlists, create_playlist))
        .routes(routes!(update_playlist, delete_playlist))
}

/// All playlists, ordered by name (case-insensitive).
#[utoipa::path(get, path = "/playlists", tag = "playlists",
    responses((status = OK, body = [PlaylistDto])))]
async fn list_playlists(
    State(engine): State<EngineHandle>,
) -> Result<Json<Vec<PlaylistDto>>, ApiError> {
    let playlists = engine.list_playlists().await?;
    Ok(Json(playlists.iter().map(PlaylistDto::from).collect()))
}

/// Creates a playlist. Every track must be in the library.
#[utoipa::path(post, path = "/playlists", tag = "playlists", request_body = PlaylistRequest,
    responses(
        (status = CREATED, body = PlaylistDto),
        (status = BAD_REQUEST, description = "Invalid name or malformed track id", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "A track is not in the library", body = ErrorBody),
    ))]
async fn create_playlist(
    State(engine): State<EngineHandle>,
    Json(request): Json<PlaylistRequest>,
) -> Result<(StatusCode, Json<PlaylistDto>), ApiError> {
    let playlist = engine.create_playlist(request.try_into()?).await?;
    Ok((StatusCode::CREATED, Json(PlaylistDto::from(&playlist))))
}

/// Replaces a playlist's name, mode and tracks. The cover is kept.
///
/// Tracks already in the playlist may be missing from the library; newly
/// added ones must be present.
#[utoipa::path(put, path = "/playlists/{id}", tag = "playlists", request_body = PlaylistRequest,
    params(("id" = String, Path, description = "Playlist id")),
    responses(
        (status = OK, body = PlaylistDto),
        (status = BAD_REQUEST, body = ErrorBody),
        (status = NOT_FOUND, body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "A newly added track is not in the library", body = ErrorBody),
    ))]
async fn update_playlist(
    State(engine): State<EngineHandle>,
    Path(id): Path<String>,
    Json(request): Json<PlaylistRequest>,
) -> Result<Json<PlaylistDto>, ApiError> {
    let playlist = engine
        .update_playlist(parse_id(&id)?, request.try_into()?)
        .await?;
    Ok(Json(PlaylistDto::from(&playlist)))
}

/// Deletes a playlist.
#[utoipa::path(delete, path = "/playlists/{id}", tag = "playlists",
    params(("id" = String, Path, description = "Playlist id")),
    responses((status = NO_CONTENT), (status = NOT_FOUND, body = ErrorBody)))]
async fn delete_playlist(
    State(engine): State<EngineHandle>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    engine.delete_playlist(parse_id(&id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// An id that cannot even be parsed names no resource: 404, not 400.
pub(super) fn parse_id(id: &str) -> Result<PlaylistId, ApiError> {
    id.parse()
        .map_err(|_| ApiError::NotFound(format!("playlist {id:?} does not exist")))
}

/// Play order of a playlist.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = PlaybackMode)]
enum ModeDto {
    Sequential,
    /// A fresh random order every time the playlist is started.
    Shuffled,
}

impl From<PlaybackMode> for ModeDto {
    fn from(mode: PlaybackMode) -> Self {
        match mode {
            PlaybackMode::Sequential => Self::Sequential,
            PlaybackMode::Shuffled => Self::Shuffled,
        }
    }
}

impl From<ModeDto> for PlaybackMode {
    fn from(mode: ModeDto) -> Self {
        match mode {
            ModeDto::Sequential => Self::Sequential,
            ModeDto::Shuffled => Self::Shuffled,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = Playlist)]
pub(super) struct PlaylistDto {
    #[schema(example = "1")]
    id: String,
    name: String,
    mode: ModeDto,
    /// Track ids in playlist order; may include tracks missing from the library.
    tracks: Vec<String>,
    /// Where to fetch the cover image (a square crop is shown), or `null`
    /// if there is none. Relative to the server; changes with the image.
    #[schema(example = "/api/v1/playlists/1/cover?v=9f86d081884c7d65")]
    cover_url: Option<String>,
}

impl From<&Playlist> for PlaylistDto {
    fn from(playlist: &Playlist) -> Self {
        Self {
            id: playlist.id().to_string(),
            name: playlist.name().to_string(),
            mode: playlist.mode().into(),
            tracks: playlist.tracks().iter().map(ToString::to_string).collect(),
            cover_url: playlist
                .cover()
                .map(|cover| format!("/api/v1/playlists/{}/cover?v={}", playlist.id(), cover.id())),
        }
    }
}

/// Body of a request that creates or replaces a playlist.
#[derive(Debug, Deserialize, ToSchema)]
struct PlaylistRequest {
    /// 1–100 characters after trimming.
    #[schema(example = "Tavern")]
    name: String,
    mode: ModeDto,
    /// Track ids in playlist order.
    #[serde(default)]
    tracks: Vec<String>,
}

impl TryFrom<PlaylistRequest> for PlaylistSpec {
    type Error = ApiError;

    fn try_from(request: PlaylistRequest) -> Result<Self, ApiError> {
        Ok(Self {
            name: PlaylistName::new(&request.name).map_err(ApiError::invalid)?,
            mode: request.mode.into(),
            tracks: request
                .tracks
                .iter()
                .map(|id| {
                    id.parse()
                        .map_err(|_| ApiError::BadRequest(format!("invalid track id {id:?}")))
                })
                .collect::<Result<_, _>>()?,
        })
    }
}
