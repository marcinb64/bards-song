//! The single place where failures become HTTP responses.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bards_core::EngineError;
use serde::Serialize;
use utoipa::ToSchema;

/// Every error the API can return, mapped to a status code in one place.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    NotFound(String),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// Body of every error response.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    /// Human-readable description of what went wrong.
    error: String,
}

impl ApiError {
    pub fn invalid(err: impl std::fmt::Display) -> Self {
        Self::BadRequest(err.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::NotFound(_)
            | Self::Engine(EngineError::PlaylistNotFound(_) | EngineError::NoCover(_)) => {
                StatusCode::NOT_FOUND
            }
            Self::Engine(EngineError::UnknownTrack(_)) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Engine(EngineError::NothingToPlay(_)) => StatusCode::CONFLICT,
            Self::Engine(EngineError::Stopped) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Engine(EngineError::Storage(err)) => {
                tracing::error!(%err, "storage failure");
                StatusCode::INTERNAL_SERVER_ERROR
            }
            // Already logged by the engine.
            Self::Engine(EngineError::ScanFailed(_)) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        let body = ErrorBody {
            error: self.to_string(),
        };
        (status, Json(body)).into_response()
    }
}
