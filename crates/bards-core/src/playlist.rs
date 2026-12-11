//! Playlists: named, ordered selections of library tracks.

use std::fmt;
use std::str::FromStr;

use crate::cover::Cover;
use crate::library::TrackId;

/// Identifier of a playlist, unique within one installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlaylistId(u64);

impl fmt::Display for PlaylistId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for PlaylistId {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(Self)
    }
}

/// A playlist name: trimmed, non-empty, at most [`PlaylistName::MAX_CHARS`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlaylistName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("playlist name must be 1 to {} characters", PlaylistName::MAX_CHARS)]
pub struct InvalidPlaylistName;

impl PlaylistName {
    pub const MAX_CHARS: usize = 100;

    /// # Errors
    /// [`InvalidPlaylistName`] if the trimmed name is empty or too long.
    pub fn new(name: &str) -> Result<Self, InvalidPlaylistName> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > Self::MAX_CHARS {
            return Err(InvalidPlaylistName);
        }
        Ok(Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PlaylistName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The order in which a playlist's tracks are played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaybackMode {
    Sequential,
    Shuffled,
}

/// The user-supplied content of a playlist (everything except its id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistSpec {
    pub name: PlaylistName,
    pub mode: PlaybackMode,
    pub tracks: Vec<TrackId>,
}

/// A stored playlist.
///
/// Tracks may reference files that have since left the library; such entries
/// are kept so that they come back if the file reappears.
///
/// The cover is not part of the [`PlaylistSpec`]: it is uploaded separately,
/// so replacing a playlist's content keeps its cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    id: PlaylistId,
    spec: PlaylistSpec,
    cover: Option<Cover>,
}

impl Playlist {
    /// Rehydrates a playlist without a cover, e.g. from storage.
    pub fn new(id: PlaylistId, spec: PlaylistSpec) -> Self {
        Self {
            id,
            spec,
            cover: None,
        }
    }

    #[must_use]
    pub fn with_cover(self, cover: Option<Cover>) -> Self {
        Self { cover, ..self }
    }

    pub fn id(&self) -> PlaylistId {
        self.id
    }

    pub fn name(&self) -> &PlaylistName {
        &self.spec.name
    }

    pub fn mode(&self) -> PlaybackMode {
        self.spec.mode
    }

    pub fn tracks(&self) -> &[TrackId] {
        &self.spec.tracks
    }

    pub fn cover(&self) -> Option<Cover> {
        self.cover
    }

    pub fn contains(&self, track: TrackId) -> bool {
        self.spec.tracks.contains(&track)
    }
}

/// All playlists, kept sorted by id.
///
/// Ids are allocated in increasing order, so appending preserves the order
/// and lookups can binary-search.
#[derive(Debug, Clone, Default)]
pub(crate) struct Playlists(Vec<Playlist>);

impl Playlists {
    pub(crate) fn new(playlists: impl IntoIterator<Item = Playlist>) -> Self {
        let mut playlists: Vec<Playlist> = playlists.into_iter().collect();
        playlists.sort_by_key(Playlist::id);
        playlists.dedup_by_key(|p| p.id);
        Self(playlists)
    }

    pub(crate) fn as_slice(&self) -> &[Playlist] {
        &self.0
    }

    /// The order controllers show playlists in: by name ignoring case, with
    /// ties broken by exact name and then id, so the order is deterministic.
    pub(crate) fn sorted_by_name(&self) -> Vec<Playlist> {
        let mut playlists = self.0.clone();
        playlists
            .sort_by_cached_key(|p| (p.name().as_str().to_lowercase(), p.name().clone(), p.id()));
        playlists
    }

    pub(crate) fn create(&mut self, spec: PlaylistSpec) -> &Playlist {
        let id = PlaylistId(self.0.last().map_or(1, |p| p.id.0 + 1));
        self.0.push(Playlist::new(id, spec));
        &self.0[self.0.len() - 1]
    }

    pub(crate) fn get(&self, id: PlaylistId) -> Option<&Playlist> {
        self.position(id).map(|i| &self.0[i])
    }

    /// Replaces a playlist's content, keeping its id.
    pub(crate) fn replace(&mut self, id: PlaylistId, spec: PlaylistSpec) -> Option<&Playlist> {
        let i = self.position(id)?;
        self.0[i].spec = spec;
        Some(&self.0[i])
    }

    pub(crate) fn set_cover(&mut self, id: PlaylistId, cover: Option<Cover>) -> Option<&Playlist> {
        let i = self.position(id)?;
        self.0[i].cover = cover;
        Some(&self.0[i])
    }

    /// Whether any playlist shows `cover`.
    pub(crate) fn uses_cover(&self, cover: Cover) -> bool {
        self.0.iter().any(|p| p.cover == Some(cover))
    }

    pub(crate) fn remove(&mut self, id: PlaylistId) -> Option<Playlist> {
        self.position(id).map(|i| self.0.remove(i))
    }

    fn position(&self, id: PlaylistId) -> Option<usize> {
        self.0.binary_search_by_key(&id, Playlist::id).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_and_validated() {
        assert_eq!(PlaylistName::new("  Tavern  ").unwrap().as_str(), "Tavern");
        assert!(PlaylistName::new("   ").is_err());
        assert!(PlaylistName::new(&"x".repeat(PlaylistName::MAX_CHARS + 1)).is_err());
    }

    #[test]
    fn lists_by_name_ignoring_case() {
        let playlist = |id: &str, name: &str| {
            Playlist::new(
                id.parse().unwrap(),
                PlaylistSpec {
                    name: PlaylistName::new(name).unwrap(),
                    mode: PlaybackMode::Sequential,
                    tracks: vec![],
                },
            )
        };
        let playlists = Playlists::new([
            playlist("1", "tavern"),
            playlist("2", "Combat"),
            playlist("3", "Tavern"),
            playlist("4", "ambush"),
        ]);
        let order: Vec<_> = playlists
            .sorted_by_name()
            .iter()
            .map(|p| p.id().to_string())
            .collect();
        assert_eq!(order, ["4", "2", "3", "1"]);
    }

    #[test]
    fn ids_are_allocated_after_the_highest_existing_id() {
        let spec = PlaylistSpec {
            name: PlaylistName::new("a").unwrap(),
            mode: PlaybackMode::Sequential,
            tracks: vec![],
        };
        let mut playlists = Playlists::default();
        assert_eq!(playlists.create(spec.clone()).id().to_string(), "1");
        let mut playlists = Playlists::new([Playlist::new("7".parse().unwrap(), spec.clone())]);
        assert_eq!(playlists.create(spec).id().to_string(), "8");
    }

    #[test]
    fn ids_are_not_reused_while_a_higher_id_exists() {
        let spec = |name: &str| PlaylistSpec {
            name: PlaylistName::new(name).unwrap(),
            mode: PlaybackMode::Sequential,
            tracks: vec![],
        };
        let mut playlists = Playlists::default();
        let first = playlists.create(spec("a")).id();
        let second = playlists.create(spec("b")).id();
        playlists.remove(first).unwrap();

        assert_eq!(playlists.get(second).unwrap().name().as_str(), "b");
        assert!(playlists.get(first).is_none());
        assert_eq!(
            playlists
                .replace(second, spec("c"))
                .unwrap()
                .name()
                .as_str(),
            "c"
        );
        assert!(playlists.replace(first, spec("x")).is_none());
    }
}
