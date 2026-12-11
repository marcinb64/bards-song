//! The application engine: a single actor that owns all mutable state.
//!
//! Controllers never touch state directly. They hold a cloneable
//! [`EngineHandle`] and send typed commands; each command carries a
//! `oneshot` sender whose type fixes the reply type at compile time.
//! Because the [`Engine`] owns its state by value and processes one command
//! at a time, no locks or runtime borrow checks are needed.

use std::collections::HashSet;
use std::ops::ControlFlow;

use tokio::sync::{mpsc, oneshot, watch};

use crate::cover::{Cover, CoverImage};
use crate::import::{self, ImportOutcome, ImportReport, Planned, PlaylistImport};
use crate::library::{Library, Track, TrackId};
use crate::playback::{AudioEvents, Queue};
use crate::player::{Player, PlayerStatus, Transport, Volume};
use crate::playlist::{Playlist, PlaylistId, PlaylistSpec, Playlists};
use crate::ports::{AudioOutput, CoverStore, MediaScanner, PlaylistRepository, StorageError};
use crate::scan::{LibrarySummary, ScanResult, Scans};

/// Everything that can go wrong when talking to the engine.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("the engine is not running")]
    Stopped,
    #[error("track {0} is not in the library")]
    UnknownTrack(TrackId),
    #[error("playlist {0} does not exist")]
    PlaylistNotFound(PlaylistId),
    #[error("playlist {0} has no playable tracks")]
    NothingToPlay(PlaylistId),
    #[error("playlist {0} has no cover")]
    NoCover(PlaylistId),
    /// The message of the underlying [`ScanError`](crate::ScanError); several
    /// callers may share one scan, so the error itself cannot be handed out.
    #[error("library scan failed: {0}")]
    ScanFailed(String),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

pub(crate) type Reply<T> = oneshot::Sender<Result<T, EngineError>>;

/// Commands understood by the engine. Private: the handle is the only API.
#[derive(Debug)]
enum Command {
    ListTracks(Reply<Vec<Track>>),
    Rescan(Reply<LibrarySummary>),
    ListPlaylists(Reply<Vec<Playlist>>),
    CreatePlaylist(PlaylistSpec, Reply<Playlist>),
    UpdatePlaylist(PlaylistId, PlaylistSpec, Reply<Playlist>),
    DeletePlaylist(PlaylistId, Reply<()>),
    SetCover(PlaylistId, Option<CoverImage>, Reply<Playlist>),
    Cover(PlaylistId, Reply<CoverImage>),
    ImportPlaylists(Vec<PlaylistImport>, Reply<ImportReport>),
    Play(PlaylistId, Reply<()>),
    Control(Transport, Reply<()>),
    SetVolume(Volume, Reply<()>),
    Shutdown(Reply<()>),
}

/// The adapters an engine works with, one per port.
#[derive(Debug)]
pub struct Adapters<R, C, S, A> {
    pub playlists: R,
    pub covers: C,
    pub scanner: S,
    pub audio: A,
    /// The receiving end of the channel whose sender was given to `audio`
    /// (see [`audio_events`](crate::audio_events)).
    pub audio_events: AudioEvents,
}

/// Owns the application state. Drive it with [`Engine::run`].
#[derive(Debug)]
pub struct Engine<R, C, S, A> {
    library: Library,
    playlists: Playlists,
    repository: R,
    covers: C,
    scans: Scans<S>,
    player: Player<A>,
    commands: mpsc::Receiver<Command>,
    audio_events: AudioEvents,
}

impl<R: PlaylistRepository, C: CoverStore, S: MediaScanner, A: AudioOutput> Engine<R, C, S, A> {
    const QUEUE_CAPACITY: usize = 64;

    /// Creates an engine over an already scanned `library`, loading
    /// playlists from storage, and returns it together with the handle used
    /// to talk to it.
    ///
    /// # Errors
    /// [`StorageError`] if the stored playlists cannot be loaded.
    pub fn new(
        library: Library,
        adapters: Adapters<R, C, S, A>,
    ) -> Result<(Self, EngineHandle), StorageError> {
        let Adapters {
            playlists: repository,
            covers,
            scanner,
            audio,
            audio_events,
        } = adapters;
        let playlists = Playlists::new(repository.load()?);
        let (tx, commands) = mpsc::channel(Self::QUEUE_CAPACITY);
        let engine = Self {
            library,
            playlists,
            repository,
            covers,
            scans: Scans::new(scanner),
            player: Player::new(audio),
            commands,
            audio_events,
        };
        let handle = EngineHandle {
            commands: tx,
            status: engine.player.subscribe(),
        };
        Ok((engine, handle))
    }

    /// Processes commands and audio events until [`EngineHandle::shutdown`]
    /// is called or every handle has been dropped, then stops playback.
    ///
    /// Once this returns, status subscriptions end.
    pub async fn run(mut self) {
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    Some(command) => if self.handle(command).is_break() { break },
                    None => break,
                },
                // If the adapter drops its sender this branch is disabled.
                Some(event) = self.audio_events.recv() => {
                    self.player.on_audio_event(event, &self.library);
                }
                (result, waiting) = self.scans.completed() => {
                    let outcome = self.replace_library(result);
                    for reply in waiting {
                        let _ = reply.send(outcome.clone().map_err(EngineError::ScanFailed));
                    }
                }
            }
        }
        self.player.shutdown();
    }

    fn handle(&mut self, command: Command) -> ControlFlow<()> {
        // A dropped reply receiver just means the caller lost interest.
        match command {
            Command::ListTracks(reply) => {
                let _ = reply.send(Ok(self.library.tracks().to_vec()));
            }
            Command::Rescan(reply) => self.scans.request(reply),
            Command::ListPlaylists(reply) => {
                let _ = reply.send(Ok(self.playlists.sorted_by_name()));
            }
            Command::CreatePlaylist(spec, reply) => {
                let _ = reply.send(self.create_playlist(spec));
            }
            Command::UpdatePlaylist(id, spec, reply) => {
                let _ = reply.send(self.update_playlist(id, spec));
            }
            Command::ImportPlaylists(imports, reply) => {
                let _ = reply.send(self.import_playlists(imports));
            }
            Command::DeletePlaylist(id, reply) => {
                let _ = reply.send(self.delete_playlist(id));
            }
            Command::SetCover(id, image, reply) => {
                let _ = reply.send(self.set_cover(id, image.as_ref()));
            }
            Command::Cover(id, reply) => {
                let _ = reply.send(self.cover(id));
            }
            Command::Play(id, reply) => {
                let _ = reply.send(self.play(id));
            }
            Command::Control(action, reply) => {
                self.player.control(action, &self.library);
                let _ = reply.send(Ok(()));
            }
            Command::SetVolume(volume, reply) => {
                self.player.set_volume(volume);
                let _ = reply.send(Ok(()));
            }
            Command::Shutdown(reply) => {
                let _ = reply.send(Ok(()));
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    /// Installs a freshly scanned library. Playlists keep tracks that
    /// disappeared (they are skipped when playing) so nothing is lost if a
    /// drive was temporarily unplugged.
    ///
    /// On failure the old library stays and the error message is returned.
    fn replace_library(&mut self, result: ScanResult) -> Result<LibrarySummary, String> {
        let library = Library::new(result.map_err(|err| {
            tracing::error!(%err, "library scan failed");
            err.to_string()
        })?);
        let ids = |library: &Library| {
            library
                .tracks()
                .iter()
                .map(Track::id)
                .collect::<HashSet<_>>()
        };
        let (before, after) = (ids(&self.library), ids(&library));
        let summary = LibrarySummary {
            tracks: after.len(),
            added: after.difference(&before).count(),
            removed: before.difference(&after).count(),
        };
        tracing::info!(?summary, "library rescanned");
        self.library = library;
        Ok(summary)
    }

    fn play(&mut self, id: PlaylistId) -> Result<(), EngineError> {
        let playlist = self
            .playlists
            .get(id)
            .ok_or(EngineError::PlaylistNotFound(id))?;
        let queue = Queue::for_playlist(playlist, |track| self.library.get(track).is_some())
            .ok_or(EngineError::NothingToPlay(id))?;
        self.player.play(id, queue, &self.library);
        Ok(())
    }

    fn create_playlist(&mut self, spec: PlaylistSpec) -> Result<Playlist, EngineError> {
        self.ensure_in_library(&spec.tracks, |_| false)?;
        self.change_playlists(|playlists| Ok(playlists.create(spec).clone()))
    }

    fn update_playlist(
        &mut self,
        id: PlaylistId,
        spec: PlaylistSpec,
    ) -> Result<Playlist, EngineError> {
        let current = self
            .playlists
            .get(id)
            .ok_or(EngineError::PlaylistNotFound(id))?;
        // Tracks already in the playlist may be missing from the library
        // (e.g. a drive is unplugged); keeping them must not block an edit.
        self.ensure_in_library(&spec.tracks, |track| current.contains(track))?;
        self.change_playlists(|playlists| {
            playlists
                .replace(id, spec)
                .cloned()
                .ok_or(EngineError::PlaylistNotFound(id))
        })
    }

    /// Creates every importable playlist in a single save: on a storage
    /// failure nothing is imported.
    fn import_playlists(
        &mut self,
        imports: Vec<PlaylistImport>,
    ) -> Result<ImportReport, EngineError> {
        let existing = self.playlists.as_slice().iter().map(Playlist::name);
        let plan = import::plan(imports, &self.library, existing);
        let report = self.change_playlists(|playlists| {
            let outcomes = plan.into_iter().map(|(name, planned)| {
                let outcome = match planned {
                    Planned::Create { spec, missing } => ImportOutcome::Created {
                        tracks: spec.tracks.len(),
                        id: playlists.create(spec).id(),
                        missing,
                    },
                    Planned::Skip(reason) => ImportOutcome::Skipped(reason),
                };
                (name, outcome)
            });
            Ok(ImportReport {
                playlists: outcomes.collect(),
            })
        })?;
        tracing::info!(playlists = report.playlists.len(), "imported playlists");
        Ok(report)
    }

    fn delete_playlist(&mut self, id: PlaylistId) -> Result<(), EngineError> {
        let removed = self.change_playlists(|playlists| {
            playlists
                .remove(id)
                .ok_or(EngineError::PlaylistNotFound(id))
        })?;
        if let Some(cover) = removed.cover() {
            self.discard_if_unused(cover);
        }
        Ok(())
    }

    /// Stores the new image first, so a saved playlist never points at a
    /// missing file; then discards whichever image ended up unused.
    fn set_cover(
        &mut self,
        id: PlaylistId,
        image: Option<&CoverImage>,
    ) -> Result<Playlist, EngineError> {
        let old = self
            .playlists
            .get(id)
            .ok_or(EngineError::PlaylistNotFound(id))?
            .cover();
        let new = image.map(CoverImage::cover);
        if let Some(image) = image {
            self.covers.save(image)?;
        }
        let result = self.change_playlists(|playlists| {
            playlists
                .set_cover(id, new)
                .cloned()
                .ok_or(EngineError::PlaylistNotFound(id))
        });
        if let Some(unused) = if result.is_ok() { old } else { new } {
            self.discard_if_unused(unused);
        }
        result
    }

    fn cover(&self, id: PlaylistId) -> Result<CoverImage, EngineError> {
        let cover = self
            .playlists
            .get(id)
            .ok_or(EngineError::PlaylistNotFound(id))?
            .cover()
            .ok_or(EngineError::NoCover(id))?;
        Ok(CoverImage::stored(cover, self.covers.load(cover)?))
    }

    /// Deletes a cover image no playlist shows any more. Failure only leaves
    /// an unreferenced file behind, so it is logged rather than reported.
    fn discard_if_unused(&mut self, cover: Cover) {
        if self.playlists.uses_cover(cover) {
            return;
        }
        if let Err(err) = self.covers.remove(cover) {
            tracing::warn!(%err, id = %cover.id(), "could not delete an unused cover image");
        }
    }

    /// Fails with the first track that is neither in the library nor `allowed`.
    fn ensure_in_library(
        &self,
        tracks: &[TrackId],
        allowed: impl Fn(TrackId) -> bool,
    ) -> Result<(), EngineError> {
        match tracks
            .iter()
            .find(|&&id| self.library.get(id).is_none() && !allowed(id))
        {
            Some(&missing) => Err(EngineError::UnknownTrack(missing)),
            None => Ok(()),
        }
    }

    /// Applies `change` to a copy of the playlists, persists the copy, and
    /// only then commits it, so memory and storage never diverge. Nothing is
    /// saved if `change` fails.
    fn change_playlists<T>(
        &mut self,
        change: impl FnOnce(&mut Playlists) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let mut updated = self.playlists.clone();
        let result = change(&mut updated)?;
        self.repository.save(updated.as_slice())?;
        self.playlists = updated;
        Ok(result)
    }
}

/// Cheap, cloneable access to the engine for any controller.
///
/// Not generic: controllers never learn which adapters the engine uses.
#[derive(Debug, Clone)]
pub struct EngineHandle {
    commands: mpsc::Sender<Command>,
    status: watch::Receiver<PlayerStatus>,
}

impl EngineHandle {
    /// All tracks in the library, ordered by path.
    ///
    /// # Errors
    /// [`EngineError::Stopped`] if the engine is no longer running.
    pub async fn list_tracks(&self) -> Result<Vec<Track>, EngineError> {
        self.request(Command::ListTracks).await
    }

    /// All playlists, ordered by id.
    ///
    /// # Errors
    /// [`EngineError::Stopped`] if the engine is no longer running.
    pub async fn list_playlists(&self) -> Result<Vec<Playlist>, EngineError> {
        self.request(Command::ListPlaylists).await
    }

    /// Creates and persists a new playlist.
    ///
    /// # Errors
    /// [`EngineError::UnknownTrack`] if a track is not in the library,
    /// [`EngineError::Storage`] if it could not be saved.
    pub async fn create_playlist(&self, spec: PlaylistSpec) -> Result<Playlist, EngineError> {
        self.request(|reply| Command::CreatePlaylist(spec, reply))
            .await
    }

    /// Replaces a playlist's name, mode and tracks.
    ///
    /// Tracks the playlist already contains may be missing from the library;
    /// newly added tracks must be present.
    ///
    /// # Errors
    /// [`EngineError::PlaylistNotFound`], [`EngineError::UnknownTrack`] or
    /// [`EngineError::Storage`].
    pub async fn update_playlist(
        &self,
        id: PlaylistId,
        spec: PlaylistSpec,
    ) -> Result<Playlist, EngineError> {
        self.request(|reply| Command::UpdatePlaylist(id, spec, reply))
            .await
    }

    /// Creates playlists read from another app. Tracks are matched by path
    /// (ignoring Unicode normalisation); playlists whose name is taken, or
    /// with no track in the library, are skipped. New playlists are
    /// sequential.
    ///
    /// # Errors
    /// [`EngineError::Storage`]: then nothing was imported.
    pub async fn import_playlists(
        &self,
        imports: Vec<PlaylistImport>,
    ) -> Result<ImportReport, EngineError> {
        self.request(|reply| Command::ImportPlaylists(imports, reply))
            .await
    }

    /// Deletes a playlist.
    ///
    /// # Errors
    /// [`EngineError::PlaylistNotFound`] or [`EngineError::Storage`].
    pub async fn delete_playlist(&self, id: PlaylistId) -> Result<(), EngineError> {
        self.request(|reply| Command::DeletePlaylist(id, reply))
            .await
    }

    /// Sets (`Some`) or removes (`None`) a playlist's cover image.
    ///
    /// # Errors
    /// [`EngineError::PlaylistNotFound`] or [`EngineError::Storage`].
    pub async fn set_cover(
        &self,
        id: PlaylistId,
        image: Option<CoverImage>,
    ) -> Result<Playlist, EngineError> {
        self.request(|reply| Command::SetCover(id, image, reply))
            .await
    }

    /// A playlist's cover image.
    ///
    /// # Errors
    /// [`EngineError::PlaylistNotFound`], [`EngineError::NoCover`] or
    /// [`EngineError::Storage`] if the stored image cannot be read.
    pub async fn cover(&self, id: PlaylistId) -> Result<CoverImage, EngineError> {
        self.request(|reply| Command::Cover(id, reply)).await
    }

    /// Starts playing a playlist from the beginning, replacing whatever is
    /// playing. Shuffled playlists get a fresh random order every time.
    ///
    /// # Errors
    /// [`EngineError::PlaylistNotFound`] or [`EngineError::NothingToPlay`]
    /// if none of its tracks are in the library.
    pub async fn play(&self, playlist: PlaylistId) -> Result<(), EngineError> {
        self.request(|reply| Command::Play(playlist, reply)).await
    }

    /// Applies a transport control (pause, resume, next, previous, stop).
    /// Controls that do not apply in the current state are ignored.
    ///
    /// # Errors
    /// [`EngineError::Stopped`] if the engine is no longer running.
    pub async fn control(&self, action: Transport) -> Result<(), EngineError> {
        self.request(|reply| Command::Control(action, reply)).await
    }

    /// Sets the output volume.
    ///
    /// # Errors
    /// [`EngineError::Stopped`] if the engine is no longer running.
    pub async fn set_volume(&self, volume: Volume) -> Result<(), EngineError> {
        self.request(|reply| Command::SetVolume(volume, reply))
            .await
    }

    /// The current player status.
    pub fn status(&self) -> PlayerStatus {
        self.status.borrow().clone()
    }

    /// A receiver that is notified whenever the player status changes.
    /// It closes when the engine stops.
    pub fn watch_status(&self) -> watch::Receiver<PlayerStatus> {
        self.status.clone()
    }

    /// Stops playback and the engine. Further requests fail with
    /// [`EngineError::Stopped`] and status subscriptions end.
    ///
    /// # Errors
    /// [`EngineError::Stopped`] if the engine was already stopped.
    pub async fn shutdown(&self) -> Result<(), EngineError> {
        self.request(Command::Shutdown).await
    }

    /// Rescans the music library and reports what changed. Concurrent
    /// requests share a single scan.
    ///
    /// # Errors
    /// [`EngineError::ScanFailed`] if the library could not be read; the
    /// previous library stays in place.
    pub async fn rescan(&self) -> Result<LibrarySummary, EngineError> {
        self.request(Command::Rescan).await
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<T, EngineError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| EngineError::Stopped)?;
        response.await.map_err(|_| EngineError::Stopped)?
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::cover::CoverId;
    use crate::library::{LibraryPath, TrackInfo};
    use crate::playback::{AudioEvent, AudioEventSender, PlaybackToken, audio_events};
    use crate::playlist::{PlaybackMode, PlaylistName};
    use crate::ports::ScanError;

    /// What the engine asked the audio adapter to do.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum AudioCall {
        Play(String, PlaybackToken),
        Pause,
        Resume,
        Stop,
        Volume(u8),
    }

    /// Reports every call over a channel, so tests can observe the engine
    /// without sharing (and locking) the adapter.
    #[derive(Debug)]
    struct FakeAudio(mpsc::UnboundedSender<AudioCall>);

    impl AudioOutput for FakeAudio {
        fn play(&mut self, track: &LibraryPath, token: PlaybackToken) {
            let _ = self.0.send(AudioCall::Play(track.to_string(), token));
        }

        fn pause(&mut self) {
            let _ = self.0.send(AudioCall::Pause);
        }

        fn resume(&mut self) {
            let _ = self.0.send(AudioCall::Resume);
        }

        fn stop(&mut self) {
            let _ = self.0.send(AudioCall::Stop);
        }

        fn set_volume(&mut self, volume: Volume) {
            let _ = self.0.send(AudioCall::Volume(volume.percent()));
        }
    }

    /// A running engine plus the test's view of its audio adapter.
    struct Harness {
        handle: EngineHandle,
        calls: mpsc::UnboundedReceiver<AudioCall>,
        events: AudioEventSender,
    }

    impl Harness {
        /// The next track the engine started, with its token.
        async fn next_play(&mut self) -> (String, PlaybackToken) {
            match self.calls.recv().await {
                Some(AudioCall::Play(path, token)) => (path, token),
                other => panic!("expected a play call, got {other:?}"),
            }
        }

        /// Reports the track as finished and returns what the engine did next.
        async fn finish(&mut self, token: PlaybackToken) -> AudioCall {
            self.events.send(AudioEvent::Finished(token));
            self.calls.recv().await.unwrap()
        }
    }

    /// Returns a fixed list of tracks, optionally slowly or failing, and
    /// counts calls (atomically: scans run on their own thread).
    #[derive(Debug, Default, Clone)]
    struct FakeScanner {
        tracks: Vec<Track>,
        fail: bool,
        delay: std::time::Duration,
        calls: Arc<AtomicUsize>,
    }

    impl MediaScanner for FakeScanner {
        fn scan(&self) -> Result<Vec<Track>, ScanError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            if self.fail {
                return Err(ScanError("music folder is gone".into()));
            }
            Ok(self.tracks.clone())
        }
    }

    fn harness(library: Library, repository: FakeRepository) -> Harness {
        harness_with_scanner(library, repository, FakeScanner::default())
    }

    fn harness_with_scanner(
        library: Library,
        repository: FakeRepository,
        scanner: FakeScanner,
    ) -> Harness {
        let (calls_tx, calls) = mpsc::unbounded_channel();
        let (events, audio_events) = audio_events();
        let adapters = Adapters {
            playlists: repository,
            covers: FakeCovers::default(),
            scanner,
            audio: FakeAudio(calls_tx),
            audio_events,
        };
        let (engine, handle) = Engine::new(library, adapters).unwrap();
        tokio::spawn(engine.run());
        let mut harness = Harness {
            handle,
            calls,
            events,
        };
        // The initial volume is applied when the engine is created.
        assert_eq!(
            harness.calls.try_recv(),
            Ok(AudioCall::Volume(Volume::default().percent()))
        );
        harness
    }

    /// Keeps saved playlists in memory; optionally fails every save.
    #[derive(Debug, Default)]
    struct FakeRepository {
        stored: Vec<Playlist>,
        fail_saves: bool,
    }

    impl PlaylistRepository for FakeRepository {
        fn load(&self) -> Result<Vec<Playlist>, StorageError> {
            Ok(self.stored.clone())
        }

        fn save(&mut self, playlists: &[Playlist]) -> Result<(), StorageError> {
            if self.fail_saves {
                return Err(StorageError("disk full".into()));
            }
            self.stored = playlists.to_vec();
            Ok(())
        }
    }

    /// Keeps images in memory, shared with the test so it can see which
    /// ones are stored (the engine owns the adapter).
    #[derive(Debug, Default, Clone)]
    struct FakeCovers(Arc<Mutex<HashMap<CoverId, Vec<u8>>>>);

    impl FakeCovers {
        fn stored(&self) -> Vec<CoverId> {
            let mut ids: Vec<_> = self.0.lock().unwrap().keys().copied().collect();
            ids.sort();
            ids
        }
    }

    impl CoverStore for FakeCovers {
        fn save(&mut self, image: &CoverImage) -> Result<(), StorageError> {
            self.0
                .lock()
                .unwrap()
                .insert(image.cover().id(), image.bytes().to_vec());
            Ok(())
        }

        fn load(&self, cover: Cover) -> Result<Vec<u8>, StorageError> {
            self.0
                .lock()
                .unwrap()
                .get(&cover.id())
                .cloned()
                .ok_or_else(|| StorageError("no such image".into()))
        }

        fn remove(&mut self, cover: Cover) -> Result<(), StorageError> {
            self.0.lock().unwrap().remove(&cover.id());
            Ok(())
        }
    }

    fn png(marker: u8) -> CoverImage {
        CoverImage::new([b"\x89PNG\r\n\x1a\n".as_slice(), &[marker]].concat()).unwrap()
    }

    /// An engine with no tracks, and its cover store.
    fn start_with_covers(repository: FakeRepository) -> (EngineHandle, FakeCovers) {
        let covers = FakeCovers::default();
        let adapters = Adapters {
            playlists: repository,
            covers: covers.clone(),
            scanner: FakeScanner::default(),
            audio: FakeAudio(mpsc::unbounded_channel().0),
            audio_events: audio_events().1,
        };
        let (engine, handle) = Engine::new(Library::default(), adapters).unwrap();
        tokio::spawn(engine.run());
        (handle, covers)
    }

    fn track(path: &str) -> Track {
        Track::new(
            LibraryPath::new(Path::new(path)).unwrap(),
            TrackInfo::default(),
        )
    }

    fn spec(name: &str, tracks: &[&Track]) -> PlaylistSpec {
        PlaylistSpec {
            name: PlaylistName::new(name).unwrap(),
            mode: PlaybackMode::Shuffled,
            tracks: tracks.iter().map(|t| t.id()).collect(),
        }
    }

    fn start(library: Library, repository: FakeRepository) -> EngineHandle {
        harness(library, repository).handle
    }

    fn sequential(name: &str, tracks: &[&Track]) -> PlaylistSpec {
        PlaylistSpec {
            mode: PlaybackMode::Sequential,
            ..spec(name, tracks)
        }
    }

    #[tokio::test]
    async fn lists_library_tracks() {
        let a = track("a.mp3");
        let handle = start(Library::new([a.clone()]), FakeRepository::default());
        assert_eq!(handle.list_tracks().await.unwrap(), vec![a]);
    }

    #[tokio::test]
    async fn reports_stopped_engine() {
        let adapters = Adapters {
            playlists: FakeRepository::default(),
            covers: FakeCovers::default(),
            scanner: FakeScanner::default(),
            audio: FakeAudio(mpsc::unbounded_channel().0),
            audio_events: audio_events().1,
        };
        let (engine, handle) = Engine::new(Library::default(), adapters).unwrap();
        drop(engine);
        assert!(matches!(
            handle.list_tracks().await,
            Err(EngineError::Stopped)
        ));
    }

    #[tokio::test]
    async fn creates_and_lists_playlists() {
        let a = track("a.mp3");
        let handle = start(Library::new([a.clone()]), FakeRepository::default());

        let created = handle.create_playlist(spec("Tavern", &[&a])).await.unwrap();

        assert_eq!(created.name().as_str(), "Tavern");
        assert_eq!(created.tracks(), &[a.id()]);
        assert_eq!(handle.list_playlists().await.unwrap(), vec![created]);
    }

    #[tokio::test]
    async fn loads_existing_playlists_on_start() {
        let stored = Playlist::new("3".parse().unwrap(), spec("Old", &[]));
        let handle = start(
            Library::default(),
            FakeRepository {
                stored: vec![stored.clone()],
                fail_saves: false,
            },
        );
        assert_eq!(handle.list_playlists().await.unwrap(), vec![stored]);
    }

    #[tokio::test]
    async fn rejects_tracks_outside_the_library() {
        let handle = start(Library::default(), FakeRepository::default());
        let result = handle
            .create_playlist(spec("Ghosts", &[&track("gone.mp3")]))
            .await;
        assert!(matches!(result, Err(EngineError::UnknownTrack(_))));
    }

    #[tokio::test]
    async fn updates_playlists_keeping_their_id() {
        let (a, b) = (track("a.mp3"), track("b.mp3"));
        let handle = start(
            Library::new([a.clone(), b.clone()]),
            FakeRepository::default(),
        );
        let created = handle.create_playlist(spec("Tavern", &[&a])).await.unwrap();

        let updated = handle
            .update_playlist(created.id(), spec("Inn", &[&b, &a]))
            .await
            .unwrap();

        assert_eq!(updated.id(), created.id());
        assert_eq!(updated.name().as_str(), "Inn");
        assert_eq!(updated.tracks(), &[b.id(), a.id()]);
        assert_eq!(handle.list_playlists().await.unwrap(), vec![updated]);
    }

    #[tokio::test]
    async fn update_keeps_missing_tracks_but_rejects_new_unknown_ones() {
        let (present, missing, unknown) =
            (track("here.mp3"), track("gone.mp3"), track("never.mp3"));
        let stored = Playlist::new("1".parse().unwrap(), spec("Old", &[&present, &missing]));
        let handle = start(
            Library::new([present.clone()]),
            FakeRepository {
                stored: vec![stored.clone()],
                fail_saves: false,
            },
        );

        let renamed = handle
            .update_playlist(stored.id(), spec("Renamed", &[&missing, &present]))
            .await;
        assert!(renamed.is_ok(), "{renamed:?}");
        let added = handle
            .update_playlist(stored.id(), spec("Renamed", &[&present, &unknown]))
            .await;
        assert!(matches!(added, Err(EngineError::UnknownTrack(id)) if id == unknown.id()));
    }

    #[tokio::test]
    async fn deletes_playlists() {
        let handle = start(Library::default(), FakeRepository::default());
        let created = handle.create_playlist(spec("Doomed", &[])).await.unwrap();

        handle.delete_playlist(created.id()).await.unwrap();

        assert_eq!(
            handle.list_playlists().await.unwrap(),
            Vec::<Playlist>::new()
        );
        assert!(matches!(
            handle.delete_playlist(created.id()).await,
            Err(EngineError::PlaylistNotFound(_))
        ));
    }

    #[tokio::test]
    async fn failed_save_leaves_state_unchanged() {
        let handle = start(
            Library::default(),
            FakeRepository {
                stored: vec![],
                fail_saves: true,
            },
        );
        let result = handle.create_playlist(spec("Lost", &[])).await;
        assert!(matches!(result, Err(EngineError::Storage(_))));
        assert_eq!(
            handle.list_playlists().await.unwrap(),
            Vec::<Playlist>::new()
        );
    }

    #[tokio::test]
    async fn plays_sequential_playlist_to_the_end() {
        let (a, b) = (track("a.mp3"), track("b.mp3"));
        let mut h = harness(
            Library::new([a.clone(), b.clone()]),
            FakeRepository::default(),
        );
        let playlist = h
            .handle
            .create_playlist(sequential("Tavern", &[&b, &a]))
            .await
            .unwrap();

        h.handle.play(playlist.id()).await.unwrap();

        let (first, token) = h.next_play().await;
        assert_eq!(first, "b.mp3");
        let AudioCall::Play(second, token) = h.finish(token).await else {
            panic!("expected play")
        };
        assert_eq!(second, "a.mp3");
        assert_eq!(h.finish(token).await, AudioCall::Stop);
    }

    #[tokio::test]
    async fn shuffled_playlist_plays_every_track_once() {
        let tracks: Vec<Track> = (0..10).map(|i| track(&format!("{i}.mp3"))).collect();
        let mut h = harness(Library::new(tracks.clone()), FakeRepository::default());
        let refs: Vec<&Track> = tracks.iter().collect();
        let playlist = h
            .handle
            .create_playlist(spec("Battle", &refs))
            .await
            .unwrap();

        h.handle.play(playlist.id()).await.unwrap();

        let (mut played, mut token) = h.next_play().await;
        let mut all = vec![played];
        while let AudioCall::Play(path, next) = h.finish(token).await {
            (played, token) = (path, next);
            all.push(played);
        }
        all.sort();
        let mut expected: Vec<String> = tracks.iter().map(|t| t.path().to_string()).collect();
        expected.sort();
        assert_eq!(all, expected);
    }

    #[tokio::test]
    async fn ignores_events_about_replaced_tracks() {
        let (a, b) = (track("a.mp3"), track("b.mp3"));
        let mut h = harness(
            Library::new([a.clone(), b.clone()]),
            FakeRepository::default(),
        );
        let first = h
            .handle
            .create_playlist(sequential("One", &[&a]))
            .await
            .unwrap();
        let second = h
            .handle
            .create_playlist(sequential("Two", &[&b, &a]))
            .await
            .unwrap();

        h.handle.play(first.id()).await.unwrap();
        let (_, stale) = h.next_play().await;
        h.handle.play(second.id()).await.unwrap();
        let (now, current) = h.next_play().await;
        assert_eq!(now, "b.mp3");

        h.events.send(AudioEvent::Finished(stale));
        // The stale event changed nothing: the current one still advances.
        assert_eq!(
            h.finish(current).await,
            AudioCall::Play("a.mp3".into(), current.next())
        );
    }

    #[tokio::test]
    async fn failed_tracks_are_skipped() {
        let (a, b) = (track("a.mp3"), track("b.mp3"));
        let mut h = harness(
            Library::new([a.clone(), b.clone()]),
            FakeRepository::default(),
        );
        let playlist = h
            .handle
            .create_playlist(sequential("P", &[&a, &b]))
            .await
            .unwrap();

        h.handle.play(playlist.id()).await.unwrap();
        let (_, token) = h.next_play().await;
        h.events.send(AudioEvent::Failed(token, "corrupt".into()));

        assert!(matches!(h.calls.recv().await, Some(AudioCall::Play(path, _)) if path == "b.mp3"));
    }

    #[tokio::test]
    async fn playing_requires_a_playlist_with_playable_tracks() {
        let present = track("here.mp3");
        let stored = Playlist::new("1".parse().unwrap(), spec("Gone", &[&track("gone.mp3")]));
        let h = harness(
            Library::new([present]),
            FakeRepository {
                stored: vec![stored.clone()],
                fail_saves: false,
            },
        );

        assert!(matches!(
            h.handle.play(stored.id()).await,
            Err(EngineError::NothingToPlay(_))
        ));
        assert!(matches!(
            h.handle.play("99".parse().unwrap()).await,
            Err(EngineError::PlaylistNotFound(_))
        ));
    }
    #[tokio::test]
    async fn transport_controls_drive_playback() {
        let (a, b, c) = (track("a.mp3"), track("b.mp3"), track("c.mp3"));
        let mut h = harness(
            Library::new([a.clone(), b.clone(), c.clone()]),
            FakeRepository::default(),
        );
        let playlist = h
            .handle
            .create_playlist(sequential("P", &[&a, &b, &c]))
            .await
            .unwrap();
        h.handle.play(playlist.id()).await.unwrap();
        assert_eq!(h.next_play().await.0, "a.mp3");

        let expectations = [
            (Transport::Pause, Some(AudioCall::Pause)),
            (Transport::Resume, Some(AudioCall::Resume)),
            (Transport::Next, None),     // b
            (Transport::Next, None),     // c
            (Transport::Previous, None), // b
            (Transport::Stop, Some(AudioCall::Stop)),
        ];
        let mut played = Vec::new();
        for (action, expected) in expectations {
            h.handle.control(action).await.unwrap();
            match (h.calls.recv().await.unwrap(), expected) {
                (AudioCall::Play(path, _), None) => played.push(path),
                (call, Some(expected)) => assert_eq!(call, expected, "{action:?}"),
                (call, None) => panic!("{action:?} should start a track, got {call:?}"),
            }
        }
        assert_eq!(played, ["b.mp3", "c.mp3", "b.mp3"]);
    }

    #[tokio::test]
    async fn inapplicable_controls_are_ignored() {
        let mut h = harness(Library::default(), FakeRepository::default());
        for action in [
            Transport::Pause,
            Transport::Resume,
            Transport::Next,
            Transport::Previous,
            Transport::Stop,
        ] {
            h.handle.control(action).await.unwrap();
        }
        // Prove nothing reached the adapter: the next call is the volume change.
        h.handle.set_volume(Volume::new(30).unwrap()).await.unwrap();
        assert_eq!(h.calls.recv().await, Some(AudioCall::Volume(30)));
    }

    #[tokio::test]
    async fn next_on_the_last_track_stops() {
        let a = track("a.mp3");
        let mut h = harness(Library::new([a.clone()]), FakeRepository::default());
        let playlist = h
            .handle
            .create_playlist(sequential("P", &[&a]))
            .await
            .unwrap();
        h.handle.play(playlist.id()).await.unwrap();
        h.next_play().await;

        h.handle.control(Transport::Next).await.unwrap();

        assert_eq!(h.calls.recv().await, Some(AudioCall::Stop));
    }

    #[tokio::test]
    async fn a_paused_track_stays_paused_even_if_reported_finished() {
        let (a, b) = (track("a.mp3"), track("b.mp3"));
        let mut h = harness(
            Library::new([a.clone(), b.clone()]),
            FakeRepository::default(),
        );
        let playlist = h
            .handle
            .create_playlist(sequential("P", &[&a, &b]))
            .await
            .unwrap();
        h.handle.play(playlist.id()).await.unwrap();
        let (_, token) = h.next_play().await;
        h.handle.control(Transport::Pause).await.unwrap();
        assert_eq!(h.calls.recv().await, Some(AudioCall::Pause));

        h.events.send(AudioEvent::Finished(token));
        h.handle.control(Transport::Resume).await.unwrap();

        assert_eq!(h.calls.recv().await, Some(AudioCall::Resume));
    }

    #[tokio::test]
    async fn status_follows_playback() {
        let (a, b) = (track("a.mp3"), track("b.mp3"));
        let mut h = harness(
            Library::new([a.clone(), b.clone()]),
            FakeRepository::default(),
        );
        let playlist = h
            .handle
            .create_playlist(sequential("P", &[&a, &b]))
            .await
            .unwrap();
        assert_eq!(h.handle.status(), PlayerStatus::default());

        // Command replies are sent after the status is published, so
        // `status()` is up to date as soon as a command returns.
        h.handle.play(playlist.id()).await.unwrap();
        let playing = h.handle.status().now_playing.unwrap();
        assert_eq!(
            (playing.playlist, playing.track.id(), playing.paused),
            (playlist.id(), a.id(), false)
        );
        assert_eq!((playing.position, playing.length), (0, 2));
        let (_, token) = h.next_play().await;

        h.handle.control(Transport::Pause).await.unwrap();
        assert!(h.handle.status().now_playing.unwrap().paused);
        h.handle.control(Transport::Resume).await.unwrap();
        assert!(!h.handle.status().now_playing.unwrap().paused);
        assert_eq!(h.calls.recv().await, Some(AudioCall::Pause));
        assert_eq!(h.calls.recv().await, Some(AudioCall::Resume));

        // Track ends are asynchronous: wait for the published change.
        h.events.send(AudioEvent::Finished(token));
        let mut status = h.handle.watch_status();
        let now = status
            .wait_for(|s| {
                s.now_playing
                    .as_ref()
                    .is_some_and(|n| n.track.id() == b.id())
            })
            .await
            .unwrap()
            .clone();
        assert_eq!(now.now_playing.unwrap().position, 1);

        h.handle.set_volume(Volume::new(10).unwrap()).await.unwrap();
        h.handle.control(Transport::Stop).await.unwrap();
        assert_eq!(
            h.handle.status(),
            PlayerStatus {
                volume: Volume::new(10).unwrap(),
                now_playing: None
            }
        );
    }

    #[tokio::test]
    async fn unchanged_status_is_not_republished() {
        let h = harness(Library::default(), FakeRepository::default());
        let mut status = h.handle.watch_status();
        status.borrow_and_update();

        h.handle.control(Transport::Pause).await.unwrap(); // no-op while stopped
        h.handle.set_volume(Volume::default()).await.unwrap(); // same volume

        assert!(!status.has_changed().unwrap());
    }

    #[tokio::test]
    async fn shutdown_stops_audio_and_ends_subscriptions() {
        let mut h = harness(Library::default(), FakeRepository::default());
        let mut status = h.handle.watch_status();

        h.handle.shutdown().await.unwrap();

        assert_eq!(h.calls.recv().await, Some(AudioCall::Stop));
        assert!(status.changed().await.is_err(), "subscription should close");
        assert!(matches!(
            h.handle.list_tracks().await,
            Err(EngineError::Stopped)
        ));
    }

    #[tokio::test]
    async fn rescan_replaces_the_library_and_summarises_changes() {
        let (kept, gone, new) = (track("kept.mp3"), track("gone.mp3"), track("new.mp3"));
        let scanner = FakeScanner {
            tracks: vec![kept.clone(), new.clone()],
            ..FakeScanner::default()
        };
        let h = harness_with_scanner(
            Library::new([kept.clone(), gone]),
            FakeRepository::default(),
            scanner,
        );

        let summary = h.handle.rescan().await.unwrap();

        assert_eq!(
            summary,
            LibrarySummary {
                tracks: 2,
                added: 1,
                removed: 1
            }
        );
        assert_eq!(h.handle.list_tracks().await.unwrap(), vec![kept, new]);
    }

    #[tokio::test]
    async fn concurrent_rescans_share_one_scan() {
        let scanner = FakeScanner {
            tracks: vec![track("a.mp3")],
            delay: std::time::Duration::from_millis(100),
            ..FakeScanner::default()
        };
        let calls = Arc::clone(&scanner.calls);
        let h = harness_with_scanner(Library::default(), FakeRepository::default(), scanner);

        let (first, second) = tokio::join!(h.handle.rescan(), h.handle.rescan());

        assert_eq!(first.unwrap(), second.unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // The engine kept answering while the scan ran.
        h.handle.rescan().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn failed_rescan_keeps_the_old_library() {
        let a = track("a.mp3");
        let scanner = FakeScanner {
            fail: true,
            ..FakeScanner::default()
        };
        let h = harness_with_scanner(
            Library::new([a.clone()]),
            FakeRepository::default(),
            scanner,
        );

        assert!(
            matches!(h.handle.rescan().await, Err(EngineError::ScanFailed(msg)) if msg.contains("gone"))
        );
        assert_eq!(h.handle.list_tracks().await.unwrap(), vec![a]);
    }

    #[tokio::test]
    async fn tracks_removed_by_a_rescan_are_skipped_but_kept_in_playlists() {
        let (a, b, c) = (track("a.mp3"), track("b.mp3"), track("c.mp3"));
        let scanner = FakeScanner {
            tracks: vec![a.clone(), c.clone()],
            ..FakeScanner::default()
        };
        let mut h = harness_with_scanner(
            Library::new([a.clone(), b.clone(), c.clone()]),
            FakeRepository::default(),
            scanner,
        );
        let playlist = h
            .handle
            .create_playlist(sequential("P", &[&a, &b, &c]))
            .await
            .unwrap();
        h.handle.rescan().await.unwrap();

        h.handle.play(playlist.id()).await.unwrap();
        let (_, token) = h.next_play().await;

        assert!(matches!(h.finish(token).await, AudioCall::Play(path, _) if path == "c.mp3"));
        assert_eq!(
            h.handle.list_playlists().await.unwrap()[0].tracks().len(),
            3
        );
    }

    #[tokio::test]
    async fn imports_playlists_in_one_save_and_reports_outcomes() {
        use crate::import::{ImportedTrack, MissingReason, SkipReason};
        let a = track("a.mp3");
        let h = harness(Library::new([a.clone()]), FakeRepository::default());
        h.handle
            .create_playlist(sequential("Existing", &[&a]))
            .await
            .unwrap();
        let imports = vec![
            PlaylistImport {
                name: "Tavern".into(),
                tracks: vec![
                    ImportedTrack {
                        label: "a".into(),
                        source: Ok(a.path().clone()),
                    },
                    ImportedTrack {
                        label: "cloud".into(),
                        source: Err(MissingReason::NotLocal),
                    },
                ],
            },
            PlaylistImport {
                name: "Existing".into(),
                tracks: vec![ImportedTrack {
                    label: "a".into(),
                    source: Ok(a.path().clone()),
                }],
            },
        ];

        let report = h.handle.import_playlists(imports).await.unwrap();

        let playlists = h.handle.list_playlists().await.unwrap();
        assert_eq!(playlists.len(), 2);
        let created = &playlists[1];
        assert_eq!(
            (created.name().as_str(), created.tracks()),
            ("Tavern", &[a.id()][..])
        );
        assert_eq!(
            report.playlists,
            [
                (
                    "Tavern".to_owned(),
                    ImportOutcome::Created {
                        id: created.id(),
                        tracks: 1,
                        missing: vec![crate::import::MissingTrack {
                            label: "cloud".into(),
                            reason: MissingReason::NotLocal
                        }],
                    }
                ),
                (
                    "Existing".to_owned(),
                    ImportOutcome::Skipped(SkipReason::AlreadyExists)
                ),
            ]
        );
    }

    #[tokio::test]
    async fn failed_import_save_creates_nothing() {
        use crate::import::ImportedTrack;
        let a = track("a.mp3");
        let h = harness(
            Library::new([a.clone()]),
            FakeRepository {
                stored: vec![],
                fail_saves: true,
            },
        );
        let import = PlaylistImport {
            name: "Tavern".into(),
            tracks: vec![ImportedTrack {
                label: "a".into(),
                source: Ok(a.path().clone()),
            }],
        };

        assert!(matches!(
            h.handle.import_playlists(vec![import]).await,
            Err(EngineError::Storage(_))
        ));
        assert_eq!(
            h.handle.list_playlists().await.unwrap(),
            Vec::<Playlist>::new()
        );
    }

    #[tokio::test]
    async fn sets_and_reads_covers() {
        let (handle, covers) = start_with_covers(FakeRepository::default());
        let playlist = handle.create_playlist(spec("Tavern", &[])).await.unwrap();
        assert!(matches!(
            handle.cover(playlist.id()).await,
            Err(EngineError::NoCover(_))
        ));

        let image = png(1);
        let updated = handle
            .set_cover(playlist.id(), Some(image.clone()))
            .await
            .unwrap();

        assert_eq!(updated.cover(), Some(image.cover()));
        assert_eq!(handle.cover(playlist.id()).await.unwrap(), image);
        assert_eq!(covers.stored(), [image.cover().id()]);
        // Editing the playlist's content keeps its cover.
        let edited = handle
            .update_playlist(playlist.id(), spec("Inn", &[]))
            .await
            .unwrap();
        assert_eq!(edited.cover(), Some(image.cover()));
        assert!(matches!(
            handle.set_cover("99".parse().unwrap(), Some(png(2))).await,
            Err(EngineError::PlaylistNotFound(_))
        ));
        assert_eq!(
            covers.stored(),
            [image.cover().id()],
            "nothing stored for a missing playlist"
        );
    }

    #[tokio::test]
    async fn unused_cover_images_are_deleted_but_shared_ones_kept() {
        let (handle, covers) = start_with_covers(FakeRepository::default());
        let a = handle.create_playlist(spec("A", &[])).await.unwrap().id();
        let b = handle.create_playlist(spec("B", &[])).await.unwrap().id();
        let (shared, other) = (png(1), png(2));
        handle.set_cover(a, Some(shared.clone())).await.unwrap();
        handle.set_cover(b, Some(shared.clone())).await.unwrap();

        handle.set_cover(a, Some(other.clone())).await.unwrap();
        assert_eq!(covers.stored().len(), 2, "B still shows the shared image");

        handle.delete_playlist(b).await.unwrap();
        assert_eq!(covers.stored(), [other.cover().id()]);

        let cleared = handle.set_cover(a, None).await.unwrap();
        assert_eq!(cleared.cover(), None);
        assert_eq!(covers.stored(), Vec::<CoverId>::new());
    }

    #[tokio::test]
    async fn failed_cover_save_keeps_the_old_cover() {
        let old = png(1);
        let stored =
            Playlist::new("1".parse().unwrap(), spec("P", &[])).with_cover(Some(old.cover()));
        let (handle, covers) = start_with_covers(FakeRepository {
            stored: vec![stored.clone()],
            fail_saves: true,
        });
        let mut seeded = covers.clone();
        seeded.save(&old).unwrap();

        let result = handle.set_cover(stored.id(), Some(png(2))).await;

        assert!(matches!(result, Err(EngineError::Storage(_))));
        assert_eq!(handle.cover(stored.id()).await.unwrap(), old);
        assert_eq!(
            covers.stored(),
            [old.cover().id()],
            "the new image was discarded"
        );
    }
}
