//! Playlist cover images: `/playlists/{id}/cover`.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bards_core::{CoverImage, EngineHandle};
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, Schema, SchemaFormat, Type};
use utoipa::{PartialSchema, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::error::{ApiError, ErrorBody};
use super::playlists::{PlaylistDto, parse_id};
use crate::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_cover, set_cover, delete_cover))
        // Applies only to the routes above.
        .layer(DefaultBodyLimit::max(CoverImage::MAX_BYTES))
}

/// Documents a raw image body as binary data (`Vec<u8>` would be documented
/// as an array of numbers).
struct ImageFile;

impl PartialSchema for ImageFile {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .into()
    }
}

impl ToSchema for ImageFile {}

/// The playlist's cover image.
///
/// Use the playlist's `cover_url`, which changes whenever the image does.
/// Responses carry an `ETag`, so revalidating an unchanged image is cheap.
#[utoipa::path(get, path = "/playlists/{id}/cover", tag = "playlists",
    params(("id" = String, Path, description = "Playlist id")),
    responses(
        (status = OK, description = "The image", content(
            (inline(ImageFile) = "image/png"), (inline(ImageFile) = "image/jpeg"),
        (inline(ImageFile) = "image/gif"), (inline(ImageFile) = "image/webp"))),
        (status = NOT_MODIFIED, description = "The image matches `If-None-Match`"),
        (status = NOT_FOUND, description = "No such playlist, or it has no cover", body = ErrorBody),
    ))]
async fn get_cover(
    State(engine): State<EngineHandle>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let image = engine.cover(parse_id(&id)?).await?;
    let cover = image.cover();
    let etag = HeaderValue::from_str(&format!("\"{}\"", cover.id()))
        .expect("hex digits are a valid header value");
    let cached = [
        (header::ETAG, etag.clone()),
        // Always revalidate: the URL without `?v=` stays the same when the image changes.
        (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
    ];
    if headers.get(header::IF_NONE_MATCH) == Some(&etag) {
        return Ok((StatusCode::NOT_MODIFIED, cached).into_response());
    }
    let content = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static(cover.format().media_type()),
        ),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
    ];
    Ok((cached, content, image.into_bytes()).into_response())
}

/// Sets the playlist's cover image, replacing any previous one.
///
/// Send the image file as the request body. The format is detected from its
/// content: PNG, JPEG, GIF or WebP, at most 10 MiB. It is shown cropped to a
/// square.
#[utoipa::path(put, path = "/playlists/{id}/cover", tag = "playlists",
    params(("id" = String, Path, description = "Playlist id")),
    request_body(description = "The image file", content(
        (inline(ImageFile) = "image/png"), (inline(ImageFile) = "image/jpeg"),
        (inline(ImageFile) = "image/gif"), (inline(ImageFile) = "image/webp"))),
    responses(
        (status = OK, body = PlaylistDto),
        (status = BAD_REQUEST, description = "Not a supported image", body = ErrorBody),
        (status = NOT_FOUND, body = ErrorBody),
        (status = PAYLOAD_TOO_LARGE, description = "Larger than 10 MiB"),
    ))]
async fn set_cover(
    State(engine): State<EngineHandle>,
    Path(id): Path<String>,
    image: Bytes,
) -> Result<Json<PlaylistDto>, ApiError> {
    let id = parse_id(&id)?;
    let image = CoverImage::new(image.to_vec()).map_err(ApiError::invalid)?;
    let playlist = engine.set_cover(id, Some(image)).await?;
    Ok(Json(PlaylistDto::from(&playlist)))
}

/// Removes the playlist's cover image. Succeeds if it had none.
#[utoipa::path(delete, path = "/playlists/{id}/cover", tag = "playlists",
    params(("id" = String, Path, description = "Playlist id")),
    responses(
        (status = OK, body = PlaylistDto),
        (status = NOT_FOUND, body = ErrorBody),
    ))]
async fn delete_cover(
    State(engine): State<EngineHandle>,
    Path(id): Path<String>,
) -> Result<Json<PlaylistDto>, ApiError> {
    let playlist = engine.set_cover(parse_id(&id)?, None).await?;
    Ok(Json(PlaylistDto::from(&playlist)))
}
