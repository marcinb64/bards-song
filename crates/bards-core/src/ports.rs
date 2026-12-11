//! Ports: interfaces the engine needs from the outside world.
//!
//! Implementations live in `bards-infra` (and as fakes in tests). The engine
//! is generic over them, so the choice is resolved at compile time.

use std::error::Error;

use crate::cover::{Cover, CoverImage};
use crate::library::{LibraryPath, Track};
use crate::playback::PlaybackToken;
use crate::player::Volume;
use crate::playlist::Playlist;

/// A failure reported by a storage adapter.
#[derive(Debug, thiserror::Error)]
#[error("storage failure: {0}")]
pub struct StorageError(#[source] pub Box<dyn Error + Send + Sync>);

/// A failure reported by a media scanner.
#[derive(Debug, thiserror::Error)]
#[error("library scan failed: {0}")]
pub struct ScanError(#[source] pub Box<dyn Error + Send + Sync>);

/// Discovers the tracks in the music library.
///
/// Scanning is slow, blocking IO; the engine runs it on a background thread.
pub trait MediaScanner: Send + Sync + 'static {
    /// Every playable track currently in the library.
    ///
    /// # Errors
    /// [`ScanError`] if the library as a whole cannot be read.
    fn scan(&self) -> Result<Vec<Track>, ScanError>;
}

/// Durable storage for playlists.
///
/// The whole collection is loaded and saved at once: playlists are small, and
/// this keeps adapters trivially consistent.
pub trait PlaylistRepository: Send + 'static {
    /// Loads all playlists; an absent store yields an empty list.
    ///
    /// # Errors
    /// [`StorageError`] if the store exists but cannot be read.
    fn load(&self) -> Result<Vec<Playlist>, StorageError>;

    /// Replaces the stored playlists with `playlists`.
    ///
    /// # Errors
    /// [`StorageError`] if the playlists could not be persisted.
    fn save(&mut self, playlists: &[Playlist]) -> Result<(), StorageError>;
}

/// Durable storage for cover images, addressed by their [`Cover`] reference.
///
/// Images with the same content share one reference, so the engine removes an
/// image only once no playlist uses it.
pub trait CoverStore: Send + 'static {
    /// Stores an image. Saving one that is already stored is harmless.
    ///
    /// # Errors
    /// [`StorageError`] if the image could not be persisted.
    fn save(&mut self, image: &CoverImage) -> Result<(), StorageError>;

    /// Reads a stored image's bytes.
    ///
    /// # Errors
    /// [`StorageError`] if the image is missing or cannot be read.
    fn load(&self, cover: Cover) -> Result<Vec<u8>, StorageError>;

    /// Deletes an image. Removing one that is not stored is harmless.
    ///
    /// # Errors
    /// [`StorageError`] if the image exists but could not be deleted.
    fn remove(&mut self, cover: Cover) -> Result<(), StorageError>;
}

/// Plays audio on the machine running the server.
///
/// Calls must return promptly; decoding and playback happen elsewhere.
/// Outcomes are reported asynchronously through the
/// [`AudioEventSender`](crate::AudioEventSender) given to the adapter when it
/// was built, tagged with the token passed to [`AudioOutput::play`].
pub trait AudioOutput: Send + 'static {
    /// Stops whatever is playing and starts `track`.
    fn play(&mut self, track: &LibraryPath, token: PlaybackToken);

    /// Pauses the current track, keeping its position.
    fn pause(&mut self);

    /// Resumes a paused track.
    fn resume(&mut self);

    /// Stops playback.
    fn stop(&mut self);

    /// Sets the output volume for the current and all later tracks.
    fn set_volume(&mut self, volume: Volume);
}
