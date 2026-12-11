//! Reads playlists from an Apple Music (or iTunes) library XML export:
//! *File → Library → Export Library…* or *Export Playlist…* as XML.
//!
//! The format is an Apple property list: a `Tracks` dictionary keyed by
//! track id (each with a `file://` `Location` for local files) and a
//! `Playlists` array listing track ids in order.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bards_core::{ImportedTrack, LibraryPath, MissingReason, PlaylistImport};
use serde::Deserialize;
use url::Url;

#[derive(Debug, thiserror::Error)]
#[error("not an Apple Music library export: {0}")]
pub struct AppleMusicError(#[from] plist::Error);

/// Translates Apple Music exports into format-neutral [`PlaylistImport`]s,
/// resolving each file against the music folder.
#[derive(Debug, Clone)]
pub struct AppleMusicImporter {
    /// The music folder as configured and, if different, with symlinks
    /// resolved: the export may use either form.
    roots: Vec<PathBuf>,
}

impl AppleMusicImporter {
    pub fn new(music_root: impl Into<PathBuf>) -> Self {
        let root = music_root.into();
        let mut roots = vec![root.clone()];
        if let Ok(canonical) = root.canonicalize()
            && canonical != root
        {
            roots.push(canonical);
        }
        Self { roots }
    }

    /// Parses an exported library or playlist. Apple Music's built-in
    /// playlists (Library, Music, Purchased, …) and folders are left out;
    /// smart playlists are imported as a snapshot of their current tracks.
    ///
    /// # Errors
    /// [`AppleMusicError`] if `xml` is not an Apple Music export.
    pub fn parse(&self, xml: &[u8]) -> Result<Vec<PlaylistImport>, AppleMusicError> {
        let export: Export = plist::from_bytes(xml)?;
        Ok(export
            .playlists
            .iter()
            .filter(|p| p.is_user_playlist())
            .map(|playlist| PlaylistImport {
                name: playlist.name.clone(),
                tracks: playlist
                    .items
                    .iter()
                    .map(|item| self.track(&export.tracks, item.track_id))
                    .collect(),
            })
            .collect())
    }

    fn track(&self, tracks: &HashMap<String, TrackEntry>, id: i64) -> ImportedTrack {
        let Some(entry) = tracks.get(&id.to_string()) else {
            return ImportedTrack {
                label: format!("track #{id}"),
                source: Err(MissingReason::NotLocal),
            };
        };
        let source = match entry.location.as_deref().and_then(file_path) {
            None => Err(MissingReason::NotLocal),
            Some(path) => self
                .library_path(&path)
                .ok_or(MissingReason::OutsideMusicFolder),
        };
        ImportedTrack {
            label: entry.label(id),
            source,
        }
    }

    fn library_path(&self, absolute: &Path) -> Option<LibraryPath> {
        self.roots
            .iter()
            .find_map(|root| absolute.strip_prefix(root).ok())
            .and_then(|relative| LibraryPath::new(relative).ok())
    }
}

/// The local path of a `file://` URL (percent-decoded); `None` for streams.
fn file_path(location: &str) -> Option<PathBuf> {
    let url = Url::parse(location).ok()?;
    (url.scheme() == "file")
        .then(|| url.to_file_path().ok())
        .flatten()
}

#[derive(Deserialize)]
struct Export {
    #[serde(rename = "Tracks", default)]
    tracks: HashMap<String, TrackEntry>,
    #[serde(rename = "Playlists", default)]
    playlists: Vec<PlaylistEntry>,
}

#[derive(Deserialize)]
struct TrackEntry {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Artist")]
    artist: Option<String>,
    /// Absent for cloud-only and streamed tracks.
    #[serde(rename = "Location")]
    location: Option<String>,
}

impl TrackEntry {
    fn label(&self, id: i64) -> String {
        match (&self.artist, &self.name) {
            (Some(artist), Some(name)) => format!("{artist} – {name}"),
            (None, Some(name)) => name.clone(),
            (_, None) => format!("track #{id}"),
        }
    }
}

#[derive(Deserialize)]
struct PlaylistEntry {
    #[serde(rename = "Name")]
    name: String,
    /// The whole library.
    #[serde(rename = "Master", default)]
    master: bool,
    /// Built-in playlists: Music, Movies, Podcasts, Purchased, …
    #[serde(rename = "Distinguished Kind")]
    distinguished_kind: Option<i64>,
    #[serde(rename = "Folder", default)]
    folder: bool,
    #[serde(rename = "Visible", default = "visible_by_default")]
    visible: bool,
    #[serde(rename = "Playlist Items", default)]
    items: Vec<PlaylistItem>,
}

fn visible_by_default() -> bool {
    true
}

impl PlaylistEntry {
    fn is_user_playlist(&self) -> bool {
        !self.master && self.distinguished_kind.is_none() && !self.folder && self.visible
    }
}

#[derive(Deserialize)]
struct PlaylistItem {
    #[serde(rename = "Track ID")]
    track_id: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/Users/gm/Music/Music/Media.localized";

    /// A trimmed-down but structurally faithful export.
    fn export() -> String {
        let track = |id: u32, name: &str, artist: Option<&str>, location: Option<&str>| {
            let artist = artist.map_or(String::new(), |a| {
                format!("<key>Artist</key><string>{a}</string>")
            });
            let location = location.map_or(String::new(), |l| {
                format!("<key>Location</key><string>{l}</string>")
            });
            format!(
                "<key>{id}</key><dict><key>Track ID</key><integer>{id}</integer>\
                 <key>Name</key><string>{name}</string>{artist}{location}</dict>"
            )
        };
        let playlist = |name: &str, extra: &str, ids: &[u32]| {
            let items = ids
                .iter()
                .map(|id| format!("<dict><key>Track ID</key><integer>{id}</integer></dict>"))
                .collect::<Vec<_>>()
                .concat();
            format!(
                "<dict><key>Name</key><string>{name}</string>{extra}\
                 <key>Playlist Items</key><array>{items}</array></dict>"
            )
        };
        let tracks = [
            track(
                1,
                "Tavern Jig",
                Some("The Bards"),
                Some(&format!(
                    "file://{ROOT}/Music/The%20Bards/Folk/01%20Tavern%20Jig.mp3"
                )),
            ),
            track(2, "Cloud Only", Some("Streamer"), None),
            track(3, "Radio", None, Some("http://radio.example/stream")),
            track(4, "Elsewhere", None, Some("file:///Volumes/Other/song.mp3")),
            // "é" percent-encoded in decomposed form, as macOS file names are.
            track(
                5,
                "Mélodie",
                None,
                Some(&format!("file://{ROOT}/Music/Me%CC%81lodie.flac")),
            ),
        ]
        .concat();
        let playlists = [
            playlist(
                "Library",
                "<key>Master</key><true/><key>Visible</key><false/>",
                &[1, 2, 3, 4, 5],
            ),
            playlist(
                "Music",
                "<key>Distinguished Kind</key><integer>4</integer>",
                &[1, 5],
            ),
            playlist("Campaign", "<key>Folder</key><true/>", &[1]),
            playlist("Tavern", "", &[1, 2, 3, 4, 5, 99]),
            playlist(
                "Smart Combat",
                "<key>Smart Info</key><data>AQEAAwAAAAI=</data>",
                &[5],
            ),
        ]
        .concat();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Major Version</key><integer>1</integer>
<key>Music Folder</key><string>file://{ROOT}/</string>
<key>Tracks</key><dict>{tracks}</dict>
<key>Playlists</key><array>{playlists}</array>
</dict></plist>"#
        )
    }

    fn path(s: &str) -> LibraryPath {
        LibraryPath::new(Path::new(s)).unwrap()
    }

    #[test]
    fn imports_user_playlists_with_resolved_tracks() {
        let imports = AppleMusicImporter::new(ROOT)
            .parse(export().as_bytes())
            .unwrap();

        let names: Vec<_> = imports.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Tavern", "Smart Combat"]);

        let sources: Vec<_> = imports[0]
            .tracks
            .iter()
            .map(|t| (t.label.as_str(), t.source.clone()))
            .collect();
        assert_eq!(
            sources,
            [
                (
                    "The Bards – Tavern Jig",
                    Ok(path("Music/The Bards/Folk/01 Tavern Jig.mp3"))
                ),
                ("Streamer – Cloud Only", Err(MissingReason::NotLocal)),
                ("Radio", Err(MissingReason::NotLocal)),
                ("Elsewhere", Err(MissingReason::OutsideMusicFolder)),
                ("Mélodie", Ok(path("Music/Me\u{301}lodie.flac"))),
                ("track #99", Err(MissingReason::NotLocal)),
            ]
        );
    }

    #[test]
    fn rejects_files_that_are_not_exports() {
        let importer = AppleMusicImporter::new(ROOT);
        assert!(importer.parse(b"not xml").is_err());
        assert!(
            importer
                .parse(b"<plist version=\"1.0\"><string>hi</string></plist>")
                .is_err()
        );
    }
}
