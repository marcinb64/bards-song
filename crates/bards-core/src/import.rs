//! Importing playlists from other music apps.
//!
//! Format-specific adapters (e.g. Apple Music's library XML) translate their
//! data into [`PlaylistImport`]s; this module decides, independently of any
//! format, which playlists to create and reports everything it could not use.

use std::collections::HashSet;

use crate::library::{Library, LibraryPath, Track, TrackId};
use crate::playlist::{PlaybackMode, PlaylistId, PlaylistName, PlaylistSpec};

/// A playlist read from another app, before matching against the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistImport {
    pub name: String,
    /// In playlist order.
    pub tracks: Vec<ImportedTrack>,
}

/// One entry of an imported playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedTrack {
    /// Human-readable description for reports, e.g. "Artist – Title".
    pub label: String,
    /// Where the file is, or why the adapter could not locate it.
    pub source: Result<LibraryPath, MissingReason>,
}

/// Why an imported track is not in the new playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MissingReason {
    /// No local file: streamed, cloud-only or not downloaded.
    NotLocal,
    /// A local file outside the music folder.
    OutsideMusicFolder,
    /// In the music folder but not in the library (unsupported format, or
    /// the library needs a rescan).
    NotInLibrary,
}

/// A track that could not be imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingTrack {
    pub label: String,
    pub reason: MissingReason,
}

/// Why a whole playlist was not imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// A playlist with this name exists already (importing is idempotent;
    /// delete the existing one to re-import it).
    AlreadyExists,
    /// None of its tracks are in the library.
    NoPlayableTracks,
    /// The name is empty or too long.
    InvalidName,
}

/// What happened to one imported playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportOutcome {
    Created {
        id: PlaylistId,
        tracks: usize,
        missing: Vec<MissingTrack>,
    },
    Skipped(SkipReason),
}

/// The outcome for every playlist, in import order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportReport {
    pub playlists: Vec<(String, ImportOutcome)>,
}

/// A playlist [`plan`] decided to create, or why not.
#[derive(Debug)]
pub(crate) enum Planned {
    Create {
        spec: PlaylistSpec,
        missing: Vec<MissingTrack>,
    },
    Skip(SkipReason),
}

/// Matches imported playlists against the library and existing playlist
/// names. Pure: nothing is created until the caller acts on the plan.
pub(crate) fn plan<'a>(
    imports: Vec<PlaylistImport>,
    library: &Library,
    existing_names: impl IntoIterator<Item = &'a PlaylistName>,
) -> Vec<(String, Planned)> {
    let mut taken: HashSet<PlaylistName> = existing_names.into_iter().cloned().collect();
    imports
        .into_iter()
        .map(|import| {
            let planned = plan_one(&import, library, &mut taken);
            (import.name, planned)
        })
        .collect()
}

fn plan_one(
    import: &PlaylistImport,
    library: &Library,
    taken: &mut HashSet<PlaylistName>,
) -> Planned {
    let Ok(name) = PlaylistName::new(&import.name) else {
        return Planned::Skip(SkipReason::InvalidName);
    };
    if taken.contains(&name) {
        return Planned::Skip(SkipReason::AlreadyExists);
    }
    let mut tracks: Vec<TrackId> = Vec::new();
    let mut missing = Vec::new();
    for track in &import.tracks {
        let found = match &track.source {
            Ok(path) => library
                .find(path)
                .map(Track::id)
                .ok_or(MissingReason::NotInLibrary),
            Err(reason) => Err(*reason),
        };
        match found {
            Ok(id) => tracks.push(id),
            Err(reason) => missing.push(MissingTrack {
                label: track.label.clone(),
                reason,
            }),
        }
    }
    if tracks.is_empty() {
        return Planned::Skip(SkipReason::NoPlayableTracks);
    }
    taken.insert(name.clone());
    Planned::Create {
        spec: PlaylistSpec {
            name,
            mode: PlaybackMode::Sequential,
            tracks,
        },
        missing,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::library::TrackInfo;

    fn path(s: &str) -> LibraryPath {
        LibraryPath::new(Path::new(s)).unwrap()
    }

    fn file(s: &str) -> ImportedTrack {
        ImportedTrack {
            label: s.into(),
            source: Ok(path(s)),
        }
    }

    fn unavailable(label: &str, reason: MissingReason) -> ImportedTrack {
        ImportedTrack {
            label: label.into(),
            source: Err(reason),
        }
    }

    fn import(name: &str, tracks: Vec<ImportedTrack>) -> PlaylistImport {
        PlaylistImport {
            name: name.into(),
            tracks,
        }
    }

    #[test]
    fn matches_tracks_and_reports_the_rest() {
        let (a, b) = (
            Track::new(path("a.mp3"), TrackInfo::default()),
            Track::new(path("b.mp3"), TrackInfo::default()),
        );
        let library = Library::new([a.clone(), b.clone()]);
        let imports = vec![import(
            "Tavern",
            vec![
                file("b.mp3"),
                unavailable("Cloud Song", MissingReason::NotLocal),
                file("a.mp3"),
                file("unsupported.wma"),
            ],
        )];

        let planned: [(String, Planned); 1] = plan(imports, &library, []).try_into().unwrap();
        let [(name, Planned::Create { spec, missing })] = planned else {
            panic!("expected one playlist to create");
        };

        assert_eq!(name, "Tavern");
        assert_eq!(
            (spec.name.as_str(), spec.mode),
            ("Tavern", PlaybackMode::Sequential)
        );
        assert_eq!(spec.tracks, [b.id(), a.id()]);
        assert_eq!(
            missing,
            [
                MissingTrack {
                    label: "Cloud Song".into(),
                    reason: MissingReason::NotLocal
                },
                MissingTrack {
                    label: "unsupported.wma".into(),
                    reason: MissingReason::NotInLibrary
                },
            ]
        );
    }

    #[test]
    fn skips_existing_duplicate_invalid_and_unplayable_playlists() {
        let a = Track::new(path("a.mp3"), TrackInfo::default());
        let library = Library::new([a]);
        let existing = PlaylistName::new("Combat").unwrap();
        let imports = vec![
            import("Combat", vec![file("a.mp3")]),
            import("Ambient", vec![file("a.mp3")]),
            import("Ambient", vec![file("a.mp3")]),
            import("   ", vec![file("a.mp3")]),
            import("Cloud", vec![unavailable("x", MissingReason::NotLocal)]),
        ];

        let outcomes: Vec<_> = plan(imports, &library, [&existing])
            .into_iter()
            .map(|(name, planned)| match planned {
                Planned::Create { .. } => (name, None),
                Planned::Skip(reason) => (name, Some(reason)),
            })
            .collect();

        assert_eq!(
            outcomes,
            [
                ("Combat".into(), Some(SkipReason::AlreadyExists)),
                ("Ambient".into(), None),
                ("Ambient".into(), Some(SkipReason::AlreadyExists)),
                ("   ".into(), Some(SkipReason::InvalidName)),
                ("Cloud".into(), Some(SkipReason::NoPlayableTracks)),
            ]
        );
    }
}
