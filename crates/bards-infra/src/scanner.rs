//! Discovers audio files under the music root and reads their tags.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use bards_core::{LibraryPath, MediaScanner, ScanError, Track, TrackInfo};
use lofty::prelude::{Accessor, AudioFile, ItemKey, TaggedFileExt};
use walkdir::WalkDir;

/// File extensions treated as playable audio (compared case-insensitively).
/// Must match the formats the audio adapter can decode.
const AUDIO_EXTENSIONS: &[&str] = &["mp3", "ogg", "flac", "wav", "m4a"];

#[derive(Debug, thiserror::Error)]
#[error("cannot read music directory {}: {source}", root.display())]
struct UnreadableRoot {
    root: PathBuf,
    source: std::io::Error,
}

/// Indexes audio files on the local filesystem.
#[derive(Debug, Clone)]
pub struct FsScanner {
    root: PathBuf,
}

impl FsScanner {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn track_for(&self, absolute: &Path) -> Option<Track> {
        let relative = absolute.strip_prefix(&self.root).ok()?;
        let path = LibraryPath::new(relative)
            .inspect_err(|err| tracing::warn!(%err, "skipping file"))
            .ok()?;
        Some(Track::new(path, read_info(absolute)))
    }
}

impl MediaScanner for FsScanner {
    /// Walks the music root (following symlinks) and returns every audio file.
    ///
    /// Unreadable entries and unreadable tags are logged and skipped or
    /// defaulted; only an unreadable root is an error.
    fn scan(&self) -> Result<Vec<Track>, ScanError> {
        std::fs::read_dir(&self.root).map_err(|source| {
            ScanError(Box::new(UnreadableRoot {
                root: self.root.clone(),
                source,
            }))
        })?;

        let tracks = WalkDir::new(&self.root)
            .follow_links(true)
            .into_iter()
            .filter_map(|entry| {
                entry
                    .inspect_err(|err| tracing::warn!(%err, "skipping unreadable entry"))
                    .ok()
            })
            .filter(|entry| entry.file_type().is_file() && is_audio(entry.path()))
            .filter_map(|entry| self.track_for(entry.path()))
            .collect();
        Ok(tracks)
    }
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(ext)))
}

fn read_info(path: &Path) -> TrackInfo {
    let file = match lofty::read_from_path(path) {
        Ok(file) => file,
        Err(err) => {
            tracing::debug!(path = %path.display(), %err, "no readable tags");
            return TrackInfo::default();
        }
    };
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let duration = file.properties().duration();
    TrackInfo {
        title: tag.and_then(Accessor::title).map(Cow::into_owned),
        artist: tag.and_then(Accessor::artist).map(Cow::into_owned),
        album: tag.and_then(Accessor::album).map(Cow::into_owned),
        album_artist: tag
            .and_then(|t| t.get_string(ItemKey::AlbumArtist))
            .map(str::to_owned),
        disc_number: tag.and_then(Accessor::disk),
        track_number: tag.and_then(Accessor::track),
        duration: (!duration.is_zero()).then_some(duration),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny valid WAV file (mono, 16-bit, 10 ms of silence).
    fn silent_wav() -> Vec<u8> {
        const RATE: u32 = 8_000;
        let data_len: u32 = RATE / 100 * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        for (value, width) in [
            (16, 4),
            (1, 2),
            (1, 2),
            (RATE, 4),
            (RATE * 2, 4),
            (2, 2),
            (16, 2),
        ] {
            bytes.extend_from_slice(&u32::to_le_bytes(value)[..width]);
        }
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        bytes
    }

    #[test]
    fn reads_album_metadata_from_tags() {
        use lofty::config::WriteOptions;
        use lofty::tag::{Tag, TagType};

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("song.wav");
        std::fs::write(&file, silent_wav()).unwrap();
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("Battle Hymn".into());
        tag.set_artist("Guest Singer".into());
        tag.set_album("Songs of the North".into());
        tag.insert_text(ItemKey::AlbumArtist, "The Bards".into());
        tag.set_disk(2);
        tag.set_track(7);
        let mut tagged = lofty::read_from_path(&file).unwrap();
        tagged.insert_tag(tag);
        tagged.save_to_path(&file, WriteOptions::default()).unwrap();

        let tracks = FsScanner::new(dir.path()).scan().unwrap();

        let info = tracks[0].info();
        assert_eq!(tracks[0].title(), "Battle Hymn");
        assert_eq!(info.artist.as_deref(), Some("Guest Singer"));
        assert_eq!(info.album.as_deref(), Some("Songs of the North"));
        assert_eq!(info.album_artist.as_deref(), Some("The Bards"));
        assert_eq!((info.disc_number, info.track_number), (Some(2), Some(7)));
    }

    #[test]
    fn finds_audio_files_recursively_and_ignores_others() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("combat/bosses")).unwrap();
        for file in [
            "combat/bosses/dragon.MP3",
            "tavern.ogg",
            "notes.txt",
            "cover.jpg",
        ] {
            std::fs::write(dir.path().join(file), b"not really audio").unwrap();
        }

        let mut paths: Vec<_> = FsScanner::new(dir.path())
            .scan()
            .unwrap()
            .iter()
            .map(|t| (t.path().as_str().to_owned(), t.title().to_owned()))
            .collect();
        paths.sort();

        assert_eq!(
            paths,
            [
                ("combat/bosses/dragon.MP3".into(), "dragon".into()),
                ("tavern.ogg".into(), "tavern".into())
            ]
        );
    }

    #[test]
    fn missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(FsScanner::new(dir.path().join("nope")).scan().is_err());
    }
}
