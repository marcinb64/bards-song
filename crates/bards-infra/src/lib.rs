//! Adapters implementing the ports defined in `bards-core`.

mod apple_music;
mod audio;
mod cover_store;
mod json_store;
mod scanner;

pub use apple_music::{AppleMusicError, AppleMusicImporter};
pub use audio::{AudioInitError, NullAudioOutput, RodioAudioOutput};
pub use cover_store::FsCoverStore;
pub use json_store::JsonPlaylistRepository;
pub use scanner::FsScanner;
