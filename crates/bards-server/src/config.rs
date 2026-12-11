//! Command-line / environment configuration.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;

/// Bard's Song — a music player for tabletop RPG sessions.
#[derive(Debug, Clone, Parser)]
#[command(version, about)]
pub struct Config {
    /// Directory containing the music files to index.
    #[arg(long, env = "BARDS_MUSIC_DIR")]
    pub music_dir: PathBuf,

    /// Directory where playlists, their cover images and other state are stored.
    #[arg(long, env = "BARDS_DATA_DIR", default_value = "data")]
    pub data_dir: PathBuf,

    /// Address the HTTP server listens on. Use 0.0.0.0 to allow LAN controllers.
    #[arg(long, env = "BARDS_BIND", default_value = "127.0.0.1:8080")]
    pub bind: SocketAddr,

    /// Announce the server on the local network (mDNS service
    /// `_bards-song._tcp`) so controllers can discover it. Requires binding
    /// to a non-loopback address, e.g. `--bind 0.0.0.0:8080`.
    #[arg(long, env = "BARDS_ADVERTISE")]
    pub advertise: bool,

    /// Run without an audio device (playback is only logged).
    #[arg(long, env = "BARDS_NO_AUDIO")]
    pub no_audio: bool,
}
