//! Domain model and application engine for Bard's Song.
//!
//! This crate is deliberately free of IO, HTTP and audio dependencies.
//! Adapters live in `bards-infra`; controllers (HTTP, mobile) talk to the
//! engine only through [`EngineHandle`].

mod cover;
mod engine;
mod hash;
mod import;
mod library;
mod playback;
mod player;
mod playlist;
mod ports;
mod scan;

pub use cover::{Cover, CoverId, CoverImage, ImageFormat, InvalidCover};
pub use engine::{Adapters, Engine, EngineError, EngineHandle};
pub use import::{
    ImportOutcome, ImportReport, ImportedTrack, MissingReason, MissingTrack, PlaylistImport,
    SkipReason,
};
pub use library::{InvalidLibraryPath, Library, LibraryPath, Track, TrackId, TrackInfo};
pub use playback::{AudioEvent, AudioEventSender, AudioEvents, PlaybackToken, audio_events};
pub use player::{InvalidVolume, NowPlaying, PlayerStatus, Transport, Volume};
pub use playlist::{
    InvalidPlaylistName, PlaybackMode, Playlist, PlaylistId, PlaylistName, PlaylistSpec,
};
pub use ports::{
    AudioOutput, CoverStore, MediaScanner, PlaylistRepository, ScanError, StorageError,
};
pub use scan::LibrarySummary;
