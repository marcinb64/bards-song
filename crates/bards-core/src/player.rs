//! The playback state machine: what is playing, and how controls change it.

use std::mem;

use tokio::sync::watch;

use crate::library::{Library, Track};
use crate::playback::{AudioEvent, PlaybackToken, Queue};
use crate::playlist::PlaylistId;
use crate::ports::AudioOutput;

/// A transport control, as found on any media player.
///
/// Controls that do not apply in the current state (pausing while paused,
/// skipping while stopped) do nothing: with several remote controls pressing
/// buttons concurrently, "already done" is not an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    Pause,
    Resume,
    Next,
    Previous,
    Stop,
}

/// Output volume in percent, `0..=100`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Volume(u8);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("volume must be between 0 and 100, got {0}")]
pub struct InvalidVolume(pub u32);

impl Volume {
    pub const MAX: Self = Self(100);

    /// # Errors
    /// [`InvalidVolume`] above 100.
    pub fn new(percent: u32) -> Result<Self, InvalidVolume> {
        u8::try_from(percent)
            .ok()
            .filter(|&p| p <= Self::MAX.0)
            .map(Self)
            .ok_or(InvalidVolume(percent))
    }

    pub fn percent(self) -> u8 {
        self.0
    }
}

impl Default for Volume {
    fn default() -> Self {
        Self(80)
    }
}

/// A snapshot of the player, published to every controller on each change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayerStatus {
    pub volume: Volume,
    /// `None` while stopped.
    pub now_playing: Option<NowPlaying>,
}

/// The track being played (or paused) and its place in the playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub playlist: PlaylistId,
    pub track: Track,
    pub paused: bool,
    /// Zero-based position of `track` in the play order.
    pub position: usize,
    /// Number of tracks in the play order.
    pub length: usize,
}

/// A playlist being played and where in it we are.
#[derive(Debug)]
struct Session {
    playlist: PlaylistId,
    queue: Queue,
    /// The library entry for `queue.current()`.
    track: Track,
}

impl Session {
    fn now_playing(&self, paused: bool) -> NowPlaying {
        NowPlaying {
            playlist: self.playlist,
            track: self.track.clone(),
            paused,
            position: self.queue.position(),
            length: self.queue.len(),
        }
    }
}

#[derive(Debug)]
enum State {
    Stopped,
    Playing(Session),
    Paused(Session),
}

/// Drives an [`AudioOutput`] through playlists and publishes its status.
///
/// Every change goes through [`Player::transition`], which computes the next
/// state from the current one with a single exhaustive `match` and then
/// publishes, so no change can forget to notify controllers.
#[derive(Debug)]
pub(crate) struct Player<A> {
    audio: A,
    state: State,
    /// Token of the most recent `play` sent to the audio adapter; events
    /// carrying any other token are stale.
    token: PlaybackToken,
    volume: Volume,
    status: watch::Sender<PlayerStatus>,
}

impl<A: AudioOutput> Player<A> {
    pub(crate) fn new(mut audio: A) -> Self {
        let volume = Volume::default();
        audio.set_volume(volume);
        let (status, _) = watch::channel(PlayerStatus {
            volume,
            now_playing: None,
        });
        Self {
            audio,
            state: State::Stopped,
            token: PlaybackToken::first(),
            volume,
            status,
        }
    }

    /// A receiver that always holds the latest status.
    pub(crate) fn subscribe(&self) -> watch::Receiver<PlayerStatus> {
        self.status.subscribe()
    }

    /// Starts `queue` from its current position, replacing whatever plays.
    pub(crate) fn play(&mut self, playlist: PlaylistId, queue: Queue, library: &Library) {
        self.transition(|player, _| player.start(playlist, Some(queue), library));
    }

    pub(crate) fn control(&mut self, action: Transport, library: &Library) {
        self.transition(|player, state| match (state, action) {
            (State::Playing(session), Transport::Pause) => {
                player.audio.pause();
                State::Paused(session)
            }
            (State::Paused(session), Transport::Resume) => {
                player.audio.resume();
                State::Playing(session)
            }
            (State::Playing(session) | State::Paused(session), Transport::Next) => {
                player.start(session.playlist, session.queue.advance(), library)
            }
            (State::Playing(session) | State::Paused(session), Transport::Previous) => {
                player.start(session.playlist, Some(session.queue.back()), library)
            }
            (State::Playing(_) | State::Paused(_), Transport::Stop) => {
                player.audio.stop();
                State::Stopped
            }
            (unchanged, _) => unchanged,
        });
    }

    pub(crate) fn set_volume(&mut self, volume: Volume) {
        self.volume = volume;
        self.audio.set_volume(volume);
        self.transition(|_, state| state);
    }

    /// Advances past the current track when it ends or cannot be played.
    pub(crate) fn on_audio_event(&mut self, event: AudioEvent, library: &Library) {
        let token = match event {
            AudioEvent::Finished(token) => token,
            AudioEvent::Failed(token, reason) => {
                tracing::warn!(%reason, "track could not be played; skipping");
                token
            }
        };
        self.transition(|player, state| match state {
            State::Playing(session) if token == player.token => {
                player.start(session.playlist, session.queue.advance(), library)
            }
            unchanged => unchanged,
        });
    }

    pub(crate) fn shutdown(&mut self) {
        self.transition(|player, _| {
            player.audio.stop();
            State::Stopped
        });
    }

    /// Replaces the state with `change(current)` and publishes the result
    /// if it differs from what controllers last saw.
    fn transition(&mut self, change: impl FnOnce(&mut Self, State) -> State) {
        let current = mem::replace(&mut self.state, State::Stopped);
        self.state = change(self, current);
        let status = self.status();
        self.status.send_if_modified(|published| {
            let changed = *published != status;
            *published = status;
            changed
        });
    }

    fn status(&self) -> PlayerStatus {
        let now_playing = match &self.state {
            State::Stopped => None,
            State::Playing(session) => Some(session.now_playing(false)),
            State::Paused(session) => Some(session.now_playing(true)),
        };
        PlayerStatus {
            volume: self.volume,
            now_playing,
        }
    }

    /// Plays the queue's current track, skipping tracks that have left the
    /// library, and returns the resulting state (stopped once the queue runs out).
    fn start(
        &mut self,
        playlist: PlaylistId,
        mut queue: Option<Queue>,
        library: &Library,
    ) -> State {
        while let Some(q) = queue {
            if let Some(track) = library.get(q.current()) {
                tracing::info!(track = %track.path(), "now playing");
                self.token = self.token.next();
                self.audio.play(track.path(), self.token);
                return State::Playing(Session {
                    playlist,
                    queue: q,
                    track: track.clone(),
                });
            }
            queue = q.advance();
        }
        tracing::info!("playlist finished");
        self.audio.stop();
        State::Stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_is_a_percentage() {
        assert_eq!(Volume::new(0).unwrap().percent(), 0);
        assert_eq!(Volume::new(100).unwrap(), Volume::MAX);
        assert_eq!(Volume::new(101), Err(InvalidVolume(101)));
        assert_eq!(Volume::new(300), Err(InvalidVolume(300)));
    }
}
