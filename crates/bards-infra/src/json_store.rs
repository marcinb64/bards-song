//! Playlists stored as a single, versioned JSON file.

use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use bards_core::{
    Cover, ImageFormat, PlaybackMode, Playlist, PlaylistName, PlaylistRepository, PlaylistSpec,
    StorageError,
};
use serde::{Deserialize, Serialize};

const FORMAT_VERSION: u32 = 1;

/// Stores playlists in one JSON file, replaced atomically on every save.
#[derive(Debug)]
pub struct JsonPlaylistRepository {
    path: PathBuf,
}

impl JsonPlaylistRepository {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Writes to a sibling temp file, syncs it, then renames it over the
    /// target, so a crash never leaves a half-written file behind.
    fn write_atomically(&self, contents: &[u8]) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let mut file = fs::File::create(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&tmp, &self.path)
    }
}

impl PlaylistRepository for JsonPlaylistRepository {
    fn load(&self) -> Result<Vec<Playlist>, StorageError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(storage_error(err)),
        };
        let file: StoreFile = serde_json::from_slice(&bytes).map_err(storage_error)?;
        if file.version != FORMAT_VERSION {
            return Err(storage_error(format!(
                "{} has unsupported format version {}",
                self.path.display(),
                file.version
            )));
        }
        file.playlists
            .into_iter()
            .map(PlaylistRecord::into_domain)
            .collect()
    }

    fn save(&mut self, playlists: &[Playlist]) -> Result<(), StorageError> {
        let file = StoreFile {
            version: FORMAT_VERSION,
            playlists: playlists.iter().map(PlaylistRecord::from).collect(),
        };
        let json = serde_json::to_vec_pretty(&file).map_err(storage_error)?;
        self.write_atomically(&json).map_err(storage_error)
    }
}

fn storage_error(err: impl Into<Box<dyn Error + Send + Sync>>) -> StorageError {
    StorageError(err.into())
}

#[derive(Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    playlists: Vec<PlaylistRecord>,
}

#[derive(Serialize, Deserialize)]
struct PlaylistRecord {
    id: String,
    name: String,
    mode: ModeRecord,
    tracks: Vec<String>,
    /// Added after version 1 was published: optional, so older files still load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cover: Option<CoverRecord>,
}

/// The image's file name in the cover store, e.g. `"0123456789abcdef.png"`.
#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct CoverRecord(String);

impl From<Cover> for CoverRecord {
    fn from(cover: Cover) -> Self {
        Self(format!("{}.{}", cover.id(), cover.format().extension()))
    }
}

impl CoverRecord {
    fn into_domain(self) -> Result<Cover, StorageError> {
        let invalid = || storage_error(format!("invalid cover reference {:?}", self.0));
        let (id, extension) = self.0.split_once('.').ok_or_else(invalid)?;
        let format = ImageFormat::from_extension(extension).ok_or_else(invalid)?;
        Ok(Cover::new(id.parse().map_err(|_| invalid())?, format))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ModeRecord {
    Sequential,
    Shuffled,
}

impl From<&Playlist> for PlaylistRecord {
    fn from(playlist: &Playlist) -> Self {
        Self {
            id: playlist.id().to_string(),
            name: playlist.name().to_string(),
            mode: match playlist.mode() {
                PlaybackMode::Sequential => ModeRecord::Sequential,
                PlaybackMode::Shuffled => ModeRecord::Shuffled,
            },
            tracks: playlist.tracks().iter().map(ToString::to_string).collect(),
            cover: playlist.cover().map(CoverRecord::from),
        }
    }
}

impl PlaylistRecord {
    fn into_domain(self) -> Result<Playlist, StorageError> {
        let spec = PlaylistSpec {
            name: PlaylistName::new(&self.name).map_err(storage_error)?,
            mode: match self.mode {
                ModeRecord::Sequential => PlaybackMode::Sequential,
                ModeRecord::Shuffled => PlaybackMode::Shuffled,
            },
            tracks: self
                .tracks
                .iter()
                .map(|t| t.parse())
                .collect::<Result<_, _>>()
                .map_err(storage_error)?,
        };
        let cover = self.cover.map(CoverRecord::into_domain).transpose()?;
        Ok(Playlist::new(self.id.parse().map_err(storage_error)?, spec).with_cover(cover))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playlist(id: &str, name: &str, tracks: &[&str]) -> Playlist {
        Playlist::new(
            id.parse().unwrap(),
            PlaylistSpec {
                name: PlaylistName::new(name).unwrap(),
                mode: PlaybackMode::Shuffled,
                tracks: tracks.iter().map(|t| t.parse().unwrap()).collect(),
            },
        )
    }

    #[test]
    fn missing_file_loads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let repo = JsonPlaylistRepository::new(dir.path().join("playlists.json"));
        assert_eq!(repo.load().unwrap(), Vec::<Playlist>::new());
    }

    #[test]
    fn saved_playlists_round_trip_and_leave_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/playlists.json");
        let mut repo = JsonPlaylistRepository::new(&path);
        let cover = bards_core::CoverImage::new(b"\xFF\xD8\xFFjpeg".to_vec())
            .unwrap()
            .cover();
        let playlists = vec![
            playlist("1", "Tavern", &["ab78a47af74c76e6"]).with_cover(Some(cover)),
            playlist("2", "Combat", &[]),
        ];

        repo.save(&playlists).unwrap();

        assert_eq!(
            JsonPlaylistRepository::new(&path).load().unwrap(),
            playlists
        );
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn files_written_before_covers_existed_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playlists.json");
        let old = r#"{"version": 1, "playlists": [
            {"id": "1", "name": "Tavern", "mode": "shuffled", "tracks": []}]}"#;
        fs::write(&path, old).unwrap();
        let loaded = JsonPlaylistRepository::new(&path).load().unwrap();
        assert_eq!(loaded, [playlist("1", "Tavern", &[])]);
    }

    #[test]
    fn corrupt_or_future_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("playlists.json");
        let repo = JsonPlaylistRepository::new(&path);
        for contents in ["{not json", r#"{"version": 99, "playlists": []}"#] {
            fs::write(&path, contents).unwrap();
            assert!(repo.load().is_err(), "{contents} should fail");
        }
    }
}
