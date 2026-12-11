//! Exercises the real audio device; run with `cargo test -- --ignored`.

use std::path::Path;
use std::time::Duration;

use bards_core::{AudioEvent, AudioEvents, AudioOutput, LibraryPath, PlaybackToken, audio_events};
use bards_infra::RodioAudioOutput;

/// Writes a mono 16-bit PCM WAV file of silence.
fn write_silent_wav(path: &Path, millis: u32) {
    const RATE: u32 = 8_000;
    let samples = RATE * millis / 1000;
    let data_len = samples * 2;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&RATE.to_le_bytes());
    bytes.extend_from_slice(&(RATE * 2).to_le_bytes()); // byte rate
    bytes.extend_from_slice(&2u16.to_le_bytes()); // block align
    bytes.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(bytes.len() + data_len as usize, 0);
    std::fs::write(path, bytes).unwrap();
}

async fn next_event(events: &mut AudioEvents) -> AudioEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("no audio event within 5s")
        .expect("audio thread stopped")
}

#[tokio::test]
#[ignore = "needs an audio output device"]
async fn reports_finished_and_failed_tracks() {
    let dir = tempfile::tempdir().unwrap();
    write_silent_wav(&dir.path().join("silence.wav"), 200);
    let (sender, mut events) = audio_events();
    let mut audio = RodioAudioOutput::start(dir.path(), sender).unwrap();

    let (missing, silence) = (PlaybackToken::for_tests(1), PlaybackToken::for_tests(2));

    audio.play(
        &LibraryPath::new(Path::new("missing.wav")).unwrap(),
        missing,
    );
    assert!(matches!(next_event(&mut events).await, AudioEvent::Failed(t, _) if t == missing));

    audio.play(
        &LibraryPath::new(Path::new("silence.wav")).unwrap(),
        silence,
    );
    assert_eq!(next_event(&mut events).await, AudioEvent::Finished(silence));
}
