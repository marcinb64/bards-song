use anyhow::Context;
use bards_core::{Adapters, AudioEvents, AudioOutput, Engine, Library, MediaScanner, audio_events};
use bards_infra::{
    AppleMusicImporter, FsCoverStore, FsScanner, JsonPlaylistRepository, NullAudioOutput,
    RodioAudioOutput,
};
use bards_server::config::Config;
use bards_server::discovery::{Advertisement, SERVICE_TYPE};
use clap::Parser;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        // The decoder logs unreadable files itself; the engine already warns about them.
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,symphonia_core::probe=off".into()),
        )
        .init();
    let config = Config::parse();

    // Scan once before serving, so that an unreadable music folder fails fast.
    let scanner = FsScanner::new(&config.music_dir);
    let initial = scanner.clone();
    let tracks = tokio::task::spawn_blocking(move || initial.scan()).await??;
    tracing::info!(count = tracks.len(), dir = %config.music_dir.display(), "indexed music library");
    let library = Library::new(tracks);

    let (sender, events) = audio_events();
    if config.no_audio {
        run(config, library, scanner, NullAudioOutput, events).await
    } else {
        let audio = RodioAudioOutput::start(&config.music_dir, sender)
            .context("starting audio (use --no-audio to run without sound)")?;
        run(config, library, scanner, audio, events).await
    }
}

/// Wires the engine to its adapters and serves HTTP until Ctrl-C.
///
/// Generic over the audio adapter so the engine stays statically dispatched.
async fn run<A: AudioOutput>(
    config: Config,
    library: Library,
    scanner: FsScanner,
    audio: A,
    audio_events: AudioEvents,
) -> anyhow::Result<()> {
    let adapters = Adapters {
        playlists: JsonPlaylistRepository::new(config.data_dir.join("playlists.json")),
        covers: FsCoverStore::new(config.data_dir.join("covers")),
        scanner,
        audio,
        audio_events,
    };
    let (engine, handle) = Engine::new(library, adapters).context("loading playlists")?;
    let engine_task = tokio::spawn(engine.run());

    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    tracing::info!(addr = %config.bind, "listening");
    let _advertisement = advertise(&config);
    let apple_music = AppleMusicImporter::new(&config.music_dir);
    let app = bards_server::app(handle.clone(), apple_music);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutting down");
            // Stopping the engine ends open event streams, so that graceful
            // shutdown does not wait for them forever.
            let _ = handle.shutdown().await;
        })
        .await?;
    engine_task.await?;
    Ok(())
}

/// Starts the mDNS announcement if requested. Failure is not fatal: the
/// server is still reachable by address.
fn advertise(config: &Config) -> Option<Advertisement> {
    if !config.advertise {
        return None;
    }
    if config.bind.ip().is_loopback() {
        tracing::warn!("--advertise has no effect when bound to a loopback address");
        return None;
    }
    Advertisement::start(config.bind.port())
        .inspect(|_| tracing::info!(service = SERVICE_TYPE, "advertising on the local network"))
        .inspect_err(|err| tracing::warn!(%err, "could not advertise on the local network"))
        .ok()
}
