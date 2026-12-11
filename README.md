# Bard's Song

A music player for tabletop RPG sessions. It indexes a local music folder, lets you build playlists (sequential or shuffled), and starts them from a one-click dashboard. Audio plays on the machine running the server. Any browser on the LAN (and later a mobile app) acts as a remote control.

## Run

```sh
cargo run -- --music-dir ~/Music/ttrpg            # http://127.0.0.1:8080
cargo run -- --music-dir ~/Music/ttrpg --bind 0.0.0.0:8080   # allow LAN controllers
```

| Option | Env | Default | |
|---|---|---|---|
| `--music-dir` | `BARDS_MUSIC_DIR` | (required) | Folder to index (mp3, ogg, flac, wav, m4a) |
| `--data-dir` | `BARDS_DATA_DIR` | `data` | Where `playlists.json` and cover images (`covers/`) are kept |
| `--bind` | `BARDS_BIND` | `127.0.0.1:8080` | Use `0.0.0.0:8080` to allow controllers on the LAN |
| `--advertise` | `BARDS_ADVERTISE` | off | Announce via mDNS as `_bards-song._tcp` |
| `--no-audio` | `BARDS_NO_AUDIO` | off | Run without a sound device (playback is logged) |

## Importing Apple Music playlists

1. Start the server with Apple Music's media folder as the music folder, e.g. `--music-dir ~/Music/Music/Media.localized` (Finder shows it as "Media").
2. In the Music app choose **File → Library → Export Library…** and save the XML.
3. In Bard's Song open **Playlists → Import from Apple Music** and pick the file (or `POST` it to `/api/v1/playlists/import/apple-music`).

Tracks are matched by file location. Streamed or cloud-only tracks, and files outside the music folder, are listed in the import report. Built-in playlists and folders are ignored, and smart playlists are imported as their current contents. Playlists whose name already exists are skipped, so importing again is safe. Imported playlists are sequential; switch them to shuffled in the editor.

## Writing another controller

Everything the web UI does goes through the public API, so a mobile app can do the same:

- **Spec:** `GET /api/v1/openapi.json` (OpenAPI 3.1, generated from the routes, so it can't drift).
- **Commands:** REST, e.g. `POST /api/v1/player/play {"playlist_id":"1"}` or `POST /api/v1/player/pause`.
- **Covers:** `PUT /api/v1/playlists/{id}/cover` with the image file as the body (PNG, JPEG, GIF or WebP, up to 10 MiB); each playlist's `cover_url` points at the current image.
- **Live state:** `GET /api/v1/events` (Server-Sent Events). It sends `event: status` with the current state on connect and after every change.
- **Discovery:** with `--advertise`, browse for `_bards-song._tcp`. The TXT records `api` and `spec` give the paths.

## Layout

| Crate | Role |
|---|---|
| `bards-core` | Domain model, ports (traits) and the `Engine` actor. No IO. |
| `bards-infra` | Adapters: filesystem scanner, JSON storage, rodio audio. |
| `bards-server` | Composition root, HTTP API (`/api/v1`), embedded web UI. |

Design decisions and per-iteration reviews are in [docs/design-log.md](docs/design-log.md).

## Checks

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test --workspace
```

The real sound device is exercised by an ignored test: `cargo test -p bards-infra -- --ignored`.
