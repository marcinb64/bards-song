//! Audio output adapters.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use bards_core::{AudioEvent, AudioEventSender, AudioOutput, LibraryPath, PlaybackToken, Volume};
use rodio::source::EmptyCallback;
use rodio::{Decoder, DeviceSinkBuilder, DeviceSinkError, MixerDeviceSink, Player};

#[derive(Debug, thiserror::Error)]
pub enum AudioInitError {
    #[error("cannot open the audio output device: {0}")]
    Device(#[from] DeviceSinkError),
    #[error("cannot start the audio thread: {0}")]
    Thread(#[from] std::io::Error),
}

/// What the engine side asks the audio thread to do.
#[derive(Debug)]
enum Request {
    Play(PathBuf, PlaybackToken),
    Pause,
    Resume,
    Stop,
    SetVolume(Volume),
}

/// Plays audio through the default output device using `rodio`.
///
/// The device handle is not `Send`, so it lives on a dedicated thread that
/// owns all playback state; this handle only sends it requests. The thread
/// exits when the handle is dropped.
#[derive(Debug)]
pub struct RodioAudioOutput {
    music_root: PathBuf,
    requests: mpsc::Sender<Request>,
}

impl RodioAudioOutput {
    /// Opens the default output device and starts the audio thread.
    ///
    /// # Errors
    /// [`AudioInitError`] if there is no usable output device.
    pub fn start(
        music_root: impl Into<PathBuf>,
        events: AudioEventSender,
    ) -> Result<Self, AudioInitError> {
        let (requests, inbox) = mpsc::channel();
        let (ready_tx, ready) = mpsc::sync_channel(1);
        thread::Builder::new().name("audio".into()).spawn(move || {
            match DeviceSinkBuilder::open_default_sink() {
                Ok(mut device) => {
                    device.log_on_drop(false);
                    let _ = ready_tx.send(Ok(()));
                    AudioThread::new(device, events).run(&inbox);
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                }
            }
        })?;
        // If the thread died before answering, report it as a device failure.
        ready.recv().unwrap_or(Err(DeviceSinkError::NoDevice))?;
        Ok(Self {
            music_root: music_root.into(),
            requests,
        })
    }

    fn send(&self, request: Request) {
        if self.requests.send(request).is_err() {
            tracing::error!("audio thread has stopped");
        }
    }
}

impl AudioOutput for RodioAudioOutput {
    fn play(&mut self, track: &LibraryPath, token: PlaybackToken) {
        self.send(Request::Play(track.resolve(&self.music_root), token));
    }

    fn pause(&mut self) {
        self.send(Request::Pause);
    }

    fn resume(&mut self) {
        self.send(Request::Resume);
    }

    fn stop(&mut self) {
        self.send(Request::Stop);
    }

    fn set_volume(&mut self, volume: Volume) {
        self.send(Request::SetVolume(volume));
    }
}

/// State owned by the audio thread.
struct AudioThread {
    device: MixerDeviceSink,
    events: AudioEventSender,
    /// One player per track: dropping it stops that track.
    player: Option<Player>,
    /// Amplitude factor applied to every player.
    gain: f32,
}

impl AudioThread {
    fn new(device: MixerDeviceSink, events: AudioEventSender) -> Self {
        Self {
            device,
            events,
            player: None,
            gain: 1.0,
        }
    }

    fn run(mut self, inbox: &mpsc::Receiver<Request>) {
        for request in inbox {
            match request {
                Request::Play(path, token) => self.play(&path, token),
                Request::Pause => self.player.iter().for_each(Player::pause),
                Request::Resume => self.player.iter().for_each(Player::play),
                Request::Stop => self.player = None,
                Request::SetVolume(volume) => {
                    self.gain = gain(volume);
                    self.player.iter().for_each(|p| p.set_volume(self.gain));
                }
            }
        }
    }

    fn play(&mut self, path: &Path, token: PlaybackToken) {
        self.player = None;
        let source = match decode(path) {
            Ok(source) => source,
            Err(reason) => {
                let reason = format!("{}: {reason}", path.display());
                self.events.send(AudioEvent::Failed(token, reason));
                return;
            }
        };
        let player = Player::connect_new(self.device.mixer());
        player.set_volume(self.gain);
        player.append(source);
        let events = self.events.clone();
        player.append(EmptyCallback::new(Box::new(move || {
            events.send(AudioEvent::Finished(token));
        })));
        self.player = Some(player);
    }
}

/// Maps a volume percentage to an amplitude factor.
///
/// Loudness is perceived roughly logarithmically, so a squared curve makes the
/// slider feel even: 50% sounds about half as loud instead of barely quieter.
fn gain(volume: Volume) -> f32 {
    let fraction = f32::from(volume.percent()) / 100.0;
    fraction * fraction
}

fn decode(path: &Path) -> Result<Decoder<BufReader<File>>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    Decoder::try_from(file).map_err(|e| e.to_string())
}

/// Plays nothing. For tests and for running without an audio device.
#[derive(Debug, Default)]
pub struct NullAudioOutput;

impl AudioOutput for NullAudioOutput {
    fn play(&mut self, track: &LibraryPath, _token: PlaybackToken) {
        tracing::info!(%track, "(no audio) play");
    }

    fn pause(&mut self) {}

    fn resume(&mut self) {}

    fn stop(&mut self) {}

    fn set_volume(&mut self, _volume: Volume) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_follows_a_squared_curve() {
        let gain_at = |percent| gain(Volume::new(percent).unwrap());
        assert!(gain_at(0).abs() < f32::EPSILON);
        assert!((gain_at(50) - 0.25).abs() < f32::EPSILON);
        assert!((gain_at(100) - 1.0).abs() < f32::EPSILON);
    }
}
