//! The music library: tracks discovered under the music root.

use std::collections::HashMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use unicode_normalization::UnicodeNormalization;

/// A path relative to the music root, guaranteed not to escape it.
///
/// Stored with `/` separators so it is portable and serialisable verbatim.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LibraryPath(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid library path {0:?}: must be relative, UTF-8, non-empty and must not contain `..`")]
pub struct InvalidLibraryPath(pub String);

impl LibraryPath {
    /// Validates a path relative to the music root.
    ///
    /// # Errors
    /// Fails for absolute paths, `..` components, non-UTF-8 names and empty paths.
    pub fn new(relative: &Path) -> Result<Self, InvalidLibraryPath> {
        let invalid = || InvalidLibraryPath(relative.display().to_string());
        let mut parts = Vec::new();
        for component in relative.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_str().ok_or_else(invalid)?),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(invalid());
                }
            }
        }
        if parts.is_empty() {
            return Err(invalid());
        }
        Ok(Self(parts.join("/")))
    }

    /// The absolute location of this file under `root`.
    pub fn resolve(&self, root: &Path) -> PathBuf {
        root.join(&self.0)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The file name without extension, used as a fallback title.
    fn stem(&self) -> &str {
        let name = self.0.rsplit('/').next().unwrap_or(&self.0);
        name.rsplit_once('.').map_or(name, |(stem, _)| stem)
    }
}

impl fmt::Display for LibraryPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stable identifier of a track, derived from its [`LibraryPath`].
///
/// Stable across restarts and rescans (unlike `std`'s randomised hasher),
/// so playlists can reference tracks by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TrackId(u64);

impl TrackId {
    fn for_path(path: &LibraryPath) -> Self {
        Self(crate::hash::fnv1a(path.as_str().as_bytes()))
    }
}

impl fmt::Display for TrackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl FromStr for TrackId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        u64::from_str_radix(s, 16).map(Self)
    }
}

/// Metadata read from a file's tags; every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackInfo {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// The album's artist, when it differs per track (compilations) or is
    /// tagged explicitly.
    pub album_artist: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub duration: Option<Duration>,
}

/// A playable audio file in the library.
///
/// The id is derived from the path and the title always has a value; all
/// other metadata is plain tag data, available through [`Track::info`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    id: TrackId,
    path: LibraryPath,
    info: TrackInfo,
}

impl Track {
    pub fn new(path: LibraryPath, info: TrackInfo) -> Self {
        Self {
            id: TrackId::for_path(&path),
            path,
            info,
        }
    }

    pub fn id(&self) -> TrackId {
        self.id
    }

    pub fn path(&self) -> &LibraryPath {
        &self.path
    }

    /// The tagged title, or the file name when the tags have none.
    pub fn title(&self) -> &str {
        self.info
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| self.path.stem())
    }

    pub fn info(&self) -> &TrackInfo {
        &self.info
    }
}

/// All indexed tracks, ordered by path, with lookup by id.
#[derive(Debug, Clone, Default)]
pub struct Library {
    tracks: Vec<Track>,
    index: HashMap<TrackId, usize>,
    /// Tracks by Unicode-normalised (NFC) path, for [`Library::find`].
    by_path: HashMap<String, usize>,
}

impl Library {
    pub fn new(tracks: impl IntoIterator<Item = Track>) -> Self {
        let mut tracks: Vec<Track> = tracks.into_iter().collect();
        tracks.sort_by(|a, b| a.path.cmp(&b.path));
        tracks.dedup_by(|a, b| a.id == b.id);
        let index = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
        let by_path = tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (nfc(t.path.as_str()), i))
            .collect();
        Self {
            tracks,
            index,
            by_path,
        }
    }

    /// Finds the track at `path`, ignoring Unicode normalisation.
    ///
    /// The same accented name can be stored composed ("é") or decomposed
    /// ("e" + accent); macOS file names and other apps' exports disagree.
    pub fn find(&self, path: &LibraryPath) -> Option<&Track> {
        self.by_path
            .get(&nfc(path.as_str()))
            .map(|&i| &self.tracks[i])
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn get(&self, id: TrackId) -> Option<&Track> {
        self.index.get(&id).map(|&i| &self.tracks[i])
    }
}

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_ignores_unicode_normalisation() {
        let decomposed = "Cafe\u{301}/Me\u{301}lodie.mp3";
        let composed = "Caf\u{e9}/M\u{e9}lodie.mp3";
        assert_ne!(decomposed, composed);
        let track = Track::new(path(decomposed), TrackInfo::default());
        let library = Library::new([track.clone()]);

        assert_eq!(library.find(&path(composed)), Some(&track));
        assert_eq!(library.find(&path(decomposed)), Some(&track));
        assert_eq!(library.find(&path("other.mp3")), None);
    }

    fn path(s: &str) -> LibraryPath {
        LibraryPath::new(Path::new(s)).unwrap()
    }

    #[test]
    fn library_path_rejects_escaping_and_absolute_paths() {
        for bad in ["../x.mp3", "a/../../x.mp3", "/abs/x.mp3", "", "."] {
            assert!(
                LibraryPath::new(Path::new(bad)).is_err(),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn library_path_normalises_separators_and_current_dir() {
        assert_eq!(path("./combat/boss.ogg").as_str(), "combat/boss.ogg");
        assert_eq!(
            path("combat/boss.ogg").resolve(Path::new("/music")),
            PathBuf::from("/music/combat/boss.ogg")
        );
    }

    #[test]
    fn track_id_is_stable_and_round_trips() {
        let a = Track::new(path("tavern/jig.mp3"), TrackInfo::default());
        let b = Track::new(path("tavern/jig.mp3"), TrackInfo::default());
        assert_eq!(a.id(), b.id());
        assert_eq!(a.id().to_string().parse::<TrackId>().unwrap(), a.id());
        // Pinned value: changing the hash would orphan every saved playlist.
        assert_eq!(a.id().to_string(), "ab78a47af74c76e6");
        assert_ne!(
            a.id(),
            Track::new(path("tavern/reel.mp3"), TrackInfo::default()).id()
        );
    }

    #[test]
    fn title_falls_back_to_file_stem() {
        let untagged = Track::new(path("forest/Night Birds.flac"), TrackInfo::default());
        assert_eq!(untagged.title(), "Night Birds");
        let blank = TrackInfo {
            title: Some("  ".into()),
            ..TrackInfo::default()
        };
        assert_eq!(Track::new(path("x/y.mp3"), blank).title(), "y");
    }

    #[test]
    fn library_sorts_by_path_dedups_and_looks_up() {
        let b = Track::new(path("b.mp3"), TrackInfo::default());
        let a = Track::new(path("a.mp3"), TrackInfo::default());
        let library = Library::new([b.clone(), a.clone(), b.clone()]);
        assert_eq!(library.tracks(), &[a.clone(), b.clone()]);
        assert_eq!(library.get(b.id()), Some(&b));
    }
}
