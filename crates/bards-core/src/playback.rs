//! Playback: the queue being played and the channel audio adapters use to
//! report back to the engine.

use rand::seq::SliceRandom;
use tokio::sync::mpsc;

use crate::library::TrackId;
use crate::playlist::{PlaybackMode, Playlist};

/// Identifies one `play` request sent to an [`AudioOutput`](crate::AudioOutput).
///
/// Adapters echo it back in [`AudioEvent`]s so the engine can ignore late
/// events about tracks it has already replaced. Only the engine can create
/// tokens, so an adapter cannot forge one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlaybackToken(u64);

impl PlaybackToken {
    pub(crate) fn first() -> Self {
        Self(0)
    }

    #[must_use]
    pub(crate) fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
    /// Creates an arbitrary token, for testing adapters in other crates.
    #[cfg(feature = "test-util")]
    pub fn for_tests(raw: u64) -> Self {
        Self(raw)
    }
}

/// Something that happened to the track started with a given token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioEvent {
    /// The track played to its end.
    Finished(PlaybackToken),
    /// The track could not be played (unreadable or undecodable file).
    Failed(PlaybackToken, String),
}

/// Given to an audio adapter so it can report [`AudioEvent`]s.
///
/// Usable from any thread, async or not; never blocks.
#[derive(Debug, Clone)]
pub struct AudioEventSender(mpsc::UnboundedSender<AudioEvent>);

impl AudioEventSender {
    /// Reports an event. If the engine has stopped, nobody is listening and
    /// the event is dropped.
    pub fn send(&self, event: AudioEvent) {
        let _ = self.0.send(event);
    }
}

/// The engine's end of the audio event channel.
#[derive(Debug)]
pub struct AudioEvents(mpsc::UnboundedReceiver<AudioEvent>);

impl AudioEvents {
    /// The next event; `None` once every sender has been dropped.
    pub async fn recv(&mut self) -> Option<AudioEvent> {
        self.0.recv().await
    }
}

/// Creates the channel connecting an audio adapter to the engine.
pub fn audio_events() -> (AudioEventSender, AudioEvents) {
    let (tx, rx) = mpsc::unbounded_channel();
    (AudioEventSender(tx), AudioEvents(rx))
}

/// The tracks of a playlist in play order, with the current position.
///
/// Never empty, and the position is always valid: [`Queue::new`] refuses an
/// empty list and [`Queue::advance`] consumes the queue, returning `None`
/// once it is exhausted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Queue {
    tracks: Vec<TrackId>,
    position: usize,
}

impl Queue {
    pub(crate) fn new(tracks: Vec<TrackId>) -> Option<Self> {
        (!tracks.is_empty()).then_some(Self {
            tracks,
            position: 0,
        })
    }

    /// Orders the playlist's playable tracks according to its mode.
    pub(crate) fn for_playlist(
        playlist: &Playlist,
        playable: impl Fn(TrackId) -> bool,
    ) -> Option<Self> {
        let mut tracks: Vec<TrackId> = playlist
            .tracks()
            .iter()
            .copied()
            .filter(|&t| playable(t))
            .collect();
        match playlist.mode() {
            PlaybackMode::Sequential => {}
            PlaybackMode::Shuffled => tracks.shuffle(&mut rand::rng()),
        }
        Self::new(tracks)
    }

    pub(crate) fn current(&self) -> TrackId {
        self.tracks[self.position]
    }

    pub(crate) fn position(&self) -> usize {
        self.position
    }

    pub(crate) fn len(&self) -> usize {
        self.tracks.len()
    }

    pub(crate) fn advance(mut self) -> Option<Self> {
        self.position += 1;
        (self.position < self.tracks.len()).then_some(self)
    }

    /// Steps back one track; at the first track, stays there (restarting it).
    pub(crate) fn back(mut self) -> Self {
        self.position = self.position.saturating_sub(1);
        self
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::playlist::{PlaylistName, PlaylistSpec};

    fn ids(n: u64) -> Vec<TrackId> {
        (1..=n).map(|i| format!("{i:x}").parse().unwrap()).collect()
    }

    fn playlist(mode: PlaybackMode, tracks: Vec<TrackId>) -> Playlist {
        let name = PlaylistName::new("p").unwrap();
        Playlist::new("1".parse().unwrap(), PlaylistSpec { name, mode, tracks })
    }

    fn drain(queue: Option<Queue>) -> Vec<TrackId> {
        std::iter::successors(queue, |q| q.clone().advance())
            .map(|q| q.current())
            .collect()
    }

    #[test]
    fn back_stops_at_the_first_track() {
        let tracks = ids(3);
        let queue = Queue::new(tracks.clone()).unwrap();
        assert_eq!(queue.clone().back().current(), tracks[0]);
        let last = queue.advance().unwrap().advance().unwrap();
        assert_eq!(last.back().current(), tracks[1]);
    }

    #[test]
    fn empty_queue_cannot_exist() {
        assert_eq!(Queue::new(vec![]), None);
    }

    #[test]
    fn sequential_keeps_order_and_skips_unplayable_tracks() {
        let tracks = ids(4);
        let unplayable = tracks[1];
        let queue = Queue::for_playlist(&playlist(PlaybackMode::Sequential, tracks.clone()), |t| {
            t != unplayable
        });
        assert_eq!(drain(queue), [tracks[0], tracks[2], tracks[3]]);
    }

    #[test]
    fn shuffled_plays_every_track_exactly_once() {
        let tracks = ids(50);
        let played = drain(Queue::for_playlist(
            &playlist(PlaybackMode::Shuffled, tracks.clone()),
            |_| true,
        ));
        assert_eq!(played.len(), tracks.len());
        assert_eq!(
            played.iter().collect::<HashSet<_>>(),
            tracks.iter().collect::<HashSet<_>>()
        );
        assert_ne!(
            played, tracks,
            "50 tracks staying in order is astronomically unlikely"
        );
    }
}
