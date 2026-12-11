//! Playback control: `/player`.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use bards_core::{EngineHandle, NowPlaying, PlayerStatus, Transport, Volume};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::error::{ApiError, ErrorBody};
use super::library::TrackDto;
use super::playlists::parse_id;
use crate::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(status))
        .routes(routes!(play))
        .routes(routes!(set_volume))
        .routes(routes!(control))
}

/// The current player status (also pushed live by `GET /events`).
#[utoipa::path(get, path = "/player", tag = "player", responses((status = OK, body = StatusDto)))]
async fn status(State(engine): State<EngineHandle>) -> Json<StatusDto> {
    Json(StatusDto::from(&engine.status()))
}

/// Starts a playlist from the beginning, replacing whatever is playing.
#[utoipa::path(post, path = "/player/play", tag = "player", request_body = PlayRequest,
    responses(
        (status = NO_CONTENT),
        (status = NOT_FOUND, body = ErrorBody),
        (status = CONFLICT, description = "None of the playlist's tracks are in the library", body = ErrorBody),
    ))]
async fn play(
    State(engine): State<EngineHandle>,
    Json(request): Json<PlayRequest>,
) -> Result<StatusCode, ApiError> {
    engine.play(parse_id(&request.playlist_id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Applies a transport control.
///
/// Controls that do not apply in the current state (e.g. pausing while
/// paused) are accepted and do nothing, so concurrent controllers never
/// see spurious errors.
#[utoipa::path(post, path = "/player/{action}", tag = "player",
    params(("action" = inline(ControlDto), Path)),
    responses((status = NO_CONTENT), (status = BAD_REQUEST, description = "Unknown action")))]
async fn control(
    State(engine): State<EngineHandle>,
    Path(action): Path<ControlDto>,
) -> Result<StatusCode, ApiError> {
    engine.control(action.into()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sets the output volume.
#[utoipa::path(put, path = "/player/volume", tag = "player", request_body = VolumeRequest,
    responses((status = NO_CONTENT), (status = BAD_REQUEST, body = ErrorBody)))]
async fn set_volume(
    State(engine): State<EngineHandle>,
    Json(request): Json<VolumeRequest>,
) -> Result<StatusCode, ApiError> {
    let volume = Volume::new(request.volume).map_err(ApiError::invalid)?;
    engine.set_volume(volume).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, ToSchema)]
struct PlayRequest {
    #[schema(example = "1")]
    playlist_id: String,
}

#[derive(Debug, Deserialize, ToSchema)]
struct VolumeRequest {
    /// Percent, 0–100.
    #[schema(maximum = 100, example = 80)]
    volume: u32,
}

/// A transport control.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = Control)]
enum ControlDto {
    Pause,
    Resume,
    Next,
    Previous,
    Stop,
}

impl From<ControlDto> for Transport {
    fn from(control: ControlDto) -> Self {
        match control {
            ControlDto::Pause => Self::Pause,
            ControlDto::Resume => Self::Resume,
            ControlDto::Next => Self::Next,
            ControlDto::Previous => Self::Previous,
            ControlDto::Stop => Self::Stop,
        }
    }
}

/// The player status, as returned by `GET /player` and pushed by `/events`.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = PlayerStatus)]
pub(super) struct StatusDto {
    /// Percent, 0–100.
    volume: u8,
    /// `null` while stopped.
    now_playing: Option<NowPlayingDto>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = NowPlaying)]
struct NowPlayingDto {
    playlist_id: String,
    track: TrackDto,
    paused: bool,
    /// Zero-based position of `track` in the play order.
    position: usize,
    /// Number of tracks in the play order.
    length: usize,
}

impl From<&PlayerStatus> for StatusDto {
    fn from(status: &PlayerStatus) -> Self {
        Self {
            volume: status.volume.percent(),
            now_playing: status.now_playing.as_ref().map(NowPlayingDto::from),
        }
    }
}

impl From<&NowPlaying> for NowPlayingDto {
    fn from(now: &NowPlaying) -> Self {
        Self {
            playlist_id: now.playlist.to_string(),
            track: TrackDto::from(&now.track),
            paused: now.paused,
            position: now.position,
            length: now.length,
        }
    }
}
