# Design log

One entry per iteration: what was added, what was refactored, and what the design review found.

## Guiding decisions

- **Hexagonal architecture.** `bards-core` defines ports (traits). `bards-infra` implements them. `bards-server` wires everything together and is the only crate that knows about every concrete type.
- **Actor instead of shared state.** A single `Engine` task owns all mutable state by value. Controllers send typed commands over a channel and get typed replies through `oneshot`. There is no `Arc<Mutex<_>>` and no `RefCell`, so the borrow checker guards the state statically.
- **Controller-agnostic API.** The web UI uses only the public `/api/v1` API, so a second controller (mobile) gets the same capabilities without changes to the core.
- **Make invalid states unrepresentable.** Use validating newtypes, a non-empty `Queue`, and an enum-based playback state machine.

## Iteration 0 — Skeleton

- Created the workspace with three crates, edition 2024, pinned toolchain 1.100, workspace-wide lints (`clippy::pedantic`, `unsafe_code = forbid`).
- `bards-server` is split into a library (`app()`, `config`) and a thin `main.rs`, so HTTP tests can run the router in-process with `tower::ServiceExt::oneshot`.
- The static UI is embedded with `include_str!`, so it ships as a single binary.

**Review:** Nothing to simplify yet. `rust-embed` was considered for static files and rejected: three files don't justify a dependency. Revisit if the UI grows.

## Iteration 1 — Index music library

- **Core:** `LibraryPath` is a relative, UTF-8 path that cannot contain `..`. It is the only way to name a file, so the type system rules out path traversal. `TrackId` is an FNV-1a hash of the path, stable across runs (std's hasher is randomised). A test pins one value so playlists never orphan silently. `Track` has private fields and derives its id from its path, so the two cannot disagree. `Library` is sorted by path, with an id index.
- **Engine actor:** owns `Library` by value. `EngineHandle::request` is generic over the reply type, so every command is matched to its reply type at compile time. Core depends only on `tokio`'s runtime-agnostic `sync` feature; the caller decides where `Engine::run` executes.
- **Infra:** `FsScanner` (walkdir + lofty). Per-file problems are logged and skipped; only an unreadable root is an error.
- **Server:** `/api/v1/tracks` with DTOs. One `ApiError` enum maps every error to a status code. `main` scans in `spawn_blocking` before starting the engine.
- **Web:** the API client (`api.js`) is separate from the views (`app.js`). The DOM is built with a tiny `h()` helper, so file names are always inserted as text.

**Review / refactor:**
- *Dropped the planned `MediaScanner` port for now.* Only the composition root scans, so a trait would add indirection without a second implementation or a core caller. It will be introduced when the Engine needs to rescan (iteration 7).
- `web.rs` switched from one route per file to a single `ASSETS` table. Adding a UI file is now a one-line change (open/closed).
- Core stays serde-free. The cost is one DTO mapping per boundary; the benefit is that wire and storage formats can change without touching the domain.

## Iteration 2 — Create playlist

- **Core:** `PlaylistName` (trimmed, 1–100 chars) and `PlaybackMode` (enum). `PlaylistSpec` holds the user-editable content; `Playlist` = id + spec. `PlaylistId` is allocated as max + 1, so core needs no RNG and ids stay small and readable.
- **Port:** `PlaylistRepository { load, save(&[Playlist]) }`. It saves the whole collection, because playlists are tiny and this makes adapters trivially consistent. `StorageError` wraps a boxed source so adapters can report anything.
- **Engine:** generic over `R: PlaylistRepository` (static dispatch). `EngineHandle` stays non-generic, so controllers never see adapter types. `update_playlists` applies a change to a copy, persists it, then commits. A failed save cannot leave memory and disk out of sync (tested with a failing fake).
- **Errors:** `EngineStopped` was folded into one `EngineError` enum, so `ApiError` maps it with an exhaustive `match`. A new engine error that isn't mapped to an HTTP status won't compile.
- **Infra:** `JsonPlaylistRepository` writes a versioned file (`{"version":1,...}`) atomically (temp file, fsync, rename). Unknown versions are rejected rather than misread.
- **Server:** `GET/POST /api/v1/playlists`. Requests are parsed into domain types (`TryFrom<PlaylistRequest> for PlaylistSpec`) at the boundary. Responses: 400 for malformed input, 422 for unknown tracks.
- **Web:** a reusable `playlistForm(tracks, initial, onSubmit)`.

**Review / refactor:**
- `Playlists` is a `Vec` kept sorted by id instead of a `BTreeMap`. Ids are allocated monotonically, so appending keeps the order, and the port can take a plain `&[Playlist]`.
- Mode enums are mapped at each boundary (`ModeDto`, `ModeRecord`). This duplication is deliberate: wire format, storage format and domain can change independently, and exhaustive matches flag every mapping when a mode is added.
- **Simplification for iteration 3:** since `Playlist` = id + `PlaylistSpec`, editing becomes "replace the spec" (one `PUT`). There is no need for separate rename / add / remove / reorder commands.
- Testing: the HTTP tests use the real JSON adapter in a temp dir, plus a `restart()` helper, so persistence is tested end to end.

## Iteration 3 — Edit and delete playlists

- **Core:** `Playlists::{get, replace, remove}` (binary search over the id-sorted `Vec`). Engine commands `UpdatePlaylist` (full spec replacement) and `DeletePlaylist`. New `EngineError::PlaylistNotFound`. Playlist editing stays as plain Engine methods, with no separate service layer.
- **Rule:** tracks *already* in a playlist may be missing from the library (unplugged drive, renamed folder) and are kept. Only *newly added* tracks must exist. This is expressed as `ensure_in_library(tracks, allowed)`.
- **Server:** `PUT/DELETE /api/v1/playlists/{id}`. An unparseable id returns 404, not 400, because it names no resource.
- **Web:** Edit/Delete per playlist. The form keeps an ordered selection with up/down/remove, and missing files show as "(missing file)" instead of disappearing.

**Review / refactor:**
- `update_playlists` became `change_playlists`, taking a fallible closure. Create, update and delete all share the copy → save → commit path, and nothing is written when the change itself fails.
- Adding `EngineError::PlaylistNotFound` failed to compile until `ApiError` mapped it to 404. This is exactly the exhaustiveness guarantee we wanted, and it also caught an edit that had silently failed to apply to the engine's `match`.
- **Split `api.rs` (≈200 lines, 3 concerns)** into `api/{library, playlists, error}.rs`. Each resource module owns its handlers and DTOs, and `api/mod.rs` only composes routers. Player endpoints in iteration 4 become a new module, with no edits to the existing ones (open/closed).
- The web form's selection became an ordered array, which removed the previous "merge old order with library order" logic.

## Iteration 4 — Start a playlist from the dashboard

- **Core:** `Queue` (private to core) cannot be empty: `Queue::new` returns `Option`, and `advance(self) -> Option<Queue>` *consumes* the queue, so "past the end" is unrepresentable. The queue order comes from `PlaybackMode` through an exhaustive match (shuffle via `rand`, fresh on each play). Unplayable tracks are filtered out up front, and tracks that have since left the library are skipped while playing.
- **Port:** `AudioOutput { play(path, token), stop() }`. Calls are fire-and-forget. Outcomes come back as `AudioEvent::{Finished, Failed}` through an `AudioEventSender` injected into the adapter's constructor, so the adapter never has a "not connected yet" state.
- **`PlaybackToken`:** every `play` carries a token that the adapter echoes back, and the engine ignores events whose token isn't current. Without this, a late "finished" event from a replaced track would skip the *new* track. Only core can mint tokens; adapter tests use an opt-in `test-util` feature (the pattern tokio uses).
- **Engine:** `run` `select!`s over commands and audio events. State is `enum Playback { Stopped, Playing(Session) }`, and transitions use `mem::replace` + a guarded match.
- **Infra:** `RodioAudioOutput`. rodio's device handle is `!Send`, so it is created *on* a dedicated thread and never leaves it, which the compiler enforces. There is one `rodio::Player` per track (dropping it stops the track), and an `EmptyCallback` appended after the track reports `Finished` with no polling. `NullAudioOutput` is for tests and `--no-audio`.
- **Server:** `POST /api/v1/player/play {playlist_id}` (204; 404 for an unknown playlist; 409 when it has no playable tracks). `main` dispatches to a generic `run<A: AudioOutput>`, so choosing rodio or null at runtime still compiles to statically dispatched engines.
- **Web:** the Dashboard is the default view, with one large tile per playlist.

**Review / refactor:**
- *Removed `Session.token`.* While playing it always equalled the engine's last issued token, so the engine keeps a single `token` field. The first version of the event handler matched twice with an `unreachable!()`; it is now a single `mem::replace` with a guard arm.
- The scanner's extension list was aligned with what the decoder supports (`.opus` dropped). Indexing files we can't play would only produce skip warnings.
- `parse_id` is shared from `api::playlists` with `pub(super)`, rather than moved into a new module, until a third user appears.
- **Verification:** an ignored test drives the real audio device (`cargo test -p bards-infra -- --ignored`). End to end, the real binary played a sequential playlist of [corrupt mp3, wav, wav]: it skipped the corrupt file, played both WAVs, and logged "playlist finished".
- Deferred: with no status endpoint, the dashboard highlights only what *this* tab started. Iteration 6 fixes this.

## Iteration 5 — Transport controls

- **Core:** a `Transport` enum (Pause, Resume, Next, Previous, Stop) and a `Volume` newtype (0–100 %, validated). `Queue::back` saturates at the first track. Playback state is `Stopped | Playing(Session) | Paused(Session)`.
- **Port:** `AudioOutput` gains `pause`, `resume`, `set_volume`. It still has one cohesive role ("drive one output device"), so it isn't split (ISP).
- **Controls are idempotent:** inapplicable ones (pause while paused, next while stopped) are no-ops, not errors. Several remote controls may press buttons at the same moment, and "already done" isn't a failure the user can act on.
- **Infra:** the rodio thread keeps a `gain`, applied to each new `Player`. A squared volume curve (perceptual loudness) lives in the adapter, because how percent maps to amplitude is a device concern.
- **Server:** `POST /api/v1/player/{pause,resume,next,previous,stop}` are generated from a `CONTROLS` table, plus `PUT /api/v1/player/volume {volume}`. **Web:** a transport bar with a debounced volume slider.

**Review / refactor:**
- **Extracted `Player<A>` from `Engine`** (crate-private, `player.rs`). The engine had two reasons to change: playlist management/dispatch, and playback behaviour. The engine now only dispatches commands and manages playlists. `Player` owns the adapter, state, token and volume. Each transition is **one `match` on `(state, action)` returning the next state** (`self.state = match (mem::replace(..), action) {..}`), so no transition mutates state as a hidden side effect, and the compiler checks the combinations.
- `start()` now *returns* the next `State` instead of assigning it, which makes every caller a plain `state = ...`.
- Engine-level tests still cover playback end to end through the public handle (the fake adapter reports calls over a channel, so no locks are needed even in tests).
- Lesson: editing Rust by anchoring on text broke twice after `rustfmt` reflowed code, and the compiler caught both times (missing match arms, missing trait methods). From now on, Rust edits are made against freshly read, formatted source.
- **Verification:** with real audio, play → next → next → previous → pause → resume → volume → stop logged one → two → three → two as expected.

## Iteration 6 — Live now-playing on every controller

- **Core:** a `PlayerStatus { volume, now_playing: Option<NowPlaying> }` snapshot. Being stopped is `None`, so "playing without a track" can't be represented. `Session` keeps the resolved `Track` (set only in `start`), so publishing needs no library lookup.
- **Publishing:** `Player` owns a `tokio::sync::watch::Sender<PlayerStatus>`. Every state change goes through one `transition(|player, state| next)` helper, which swaps the state out, applies the change and publishes with `send_if_modified`. No transition can forget to notify, and no-op controls don't wake subscribers (tested).
- **Handle:** `EngineHandle::status()` (a synchronous read of the latest value) and `watch_status()` (subscribe). Command replies are sent after publishing, so `status()` is current as soon as any command returns.
- **Shutdown:** `EngineHandle::shutdown()` makes `run` return and drops the watch sender, so every subscription ends. `main` calls it from the graceful-shutdown future. Without this, open SSE connections would keep `axum::serve` waiting forever, and `tokio-util` wasn't needed to fix it.
- **Server:** `GET /api/v1/player` and `GET /api/v1/events` (SSE, `event: status`, same JSON as `GET /player`, current value first, keep-alives). **Web:** the dashboard subscribes with `EventSource`, highlights the playing tile, shows the track and its position, uses one play/pause toggle, and syncs the volume slider except while you drag it. Views register `onLeave` teardowns, so streams close on navigation.

**Review / refactor:**
- **One deliberate runtime-synchronised primitive.** `watch` uses an internal lock. Here a value is genuinely *shared* by many readers on different tasks, and the alternative (a command round-trip per read plus a hand-made broadcast registry inside the actor) adds complexity without adding compile-time guarantees. The lock is encapsulated in tokio; our code never takes one, and the engine stays the single writer.
- **SSE rather than WebSocket.** Commands already have REST endpoints, so the push channel only needs to be one-directional. SSE is plain HTTP, browsers reconnect it natively, mobile clients have libraries for it, and it needed no new axum feature.
- Fixed a racy test: it read the status right after the adapter call but before publishing. Asynchronous changes (track ends) are now awaited with `watch::Receiver::wait_for`, and command-driven ones rely on reply-after-publish ordering.
- `transportBar` returns `{element, update}` instead of reaching into globals. `reportingTo(target, fn)` replaced repeated try/catch blocks.
- **Verification:** with the real binary, a curl SSE client received stopped → playing → paused while another client sent commands. Ctrl-C with the stream open exited in 0.1 s.
- **Gap found (candidate for later):** playlist *edits* aren't pushed yet, so a second controller's dashboard keeps showing an edited playlist's old name until reload. The `/events` stream can carry an `event: playlists` message later without breaking clients.

## Iteration 7 — Rescan library

- **Port (introduced now, as planned in iteration 1):** `MediaScanner: Send + Sync { scan() -> Result<Vec<Track>, ScanError> }`. The Engine owns the rescan use case, so every controller triggers the same behaviour. `FsScanner` implements the port directly; its inherent `scan` and public error type were removed, leaving one way to scan.
- **Responsive engine:** scanning is slow blocking IO, so `Scans<S>` (crate-private, `scan.rs`) runs it on a `std::thread`, which keeps core runtime-agnostic. The result arrives as a third `select!` input. The scanner is shared with the scan thread through `Arc<S>`, and `S: Sync` is checked at compile time.
- **Coalescing:** rescans requested while one is running wait for it (`waiting: Option<Vec<Reply>>`, where `Some` means a scan is running), and all get the same `LibrarySummary { tracks, added, removed }`. Because `EngineError` isn't `Clone`, each waiter gets its own `ScanFailed(String)` built from the shared message.
- **Failure is safe:** a failed scan keeps the previous library. **Removed files:** playlists keep them (so nothing is lost if a drive was temporarily unplugged), and playback skips them (this already worked since iteration 4).
- **Server:** `POST /api/v1/library/rescan` returns the summary (500 if the folder is unreadable). `main` still scans once *before* serving, so a wrong `--music-dir` fails fast. **Web:** a Rescan button with a summary, and "N missing" on tiles and playlists, computed client-side from `/tracks` with no API change.

**Review / refactor:**
- **`Adapters { playlists, scanner, audio, audio_events }`** replaces positional constructor arguments. Each field has its own generic type, so mixing them up can't compile, and the composition root reads as a list of named wirings.
- Scan orchestration went into its own component rather than growing `Engine`: `Engine` decides *what a scan result means* (replace library, compute summary), and `Scans` decides *how scans run* (thread, coalescing).
- HTTP tests now use the real `FsScanner` over a temp music folder, alongside the real JSON store, so only audio is faked at the HTTP level.
- The Library view refreshes only its own table after a rescan, instead of re-rendering the page and looking elements up by id.
- **Verification:** with the real binary, after adding one file and removing another, rescan returned `{"tracks":3,"added":1,"removed":1}`.

## Iteration 8 — Second-controller readiness

- **OpenAPI:** `utoipa` + `utoipa-axum`. Every route is registered with `routes!(handler)`, which records the handler's `#[utoipa::path]` documentation as it registers the route. An undocumented route can't be added through this API, so the published spec can't drift from what is served. It is served at `GET /api/v1/openapi.json`, with the version taken from `Cargo.toml`.
- **Discovery:** `--advertise` announces `_bards-song._tcp` via mDNS (`mdns-sd`), with TXT records `api=/api/v1`, `spec=/api/v1/openapi.json` and `version`. It is withdrawn on drop (RAII). Failure only produces a warning, and it is skipped on loopback binds.
- **Errors:** the error body is now a typed `ErrorBody` struct (documented *and* serialized), replacing an ad-hoc `json!`.

**Review / refactor:**
- **Transport routes simplified:** the `CONTROLS` table of closure routes became one handler, `POST /player/{action}`, with a `Control` enum parameter. That's one handler instead of five closures, it's self-documenting in the spec, and serde rejects unknown actions (400). The UI's URLs didn't change.
- **Dropped CORS from the plan.** Native mobile apps aren't subject to it, and the only browser controller is served from the same origin. Adding config for a hypothetical client is YAGNI. LAN access is just `--bind 0.0.0.0:8080`.
- **Bug caught by a test:** the first spec referenced `#/components/schemas/Control` without defining it, because enums used only as path parameters aren't registered. Dangling references break OpenAPI client generators, which is exactly what a mobile team would run. Fixed with `inline(..)`. The test now checks that **every `$ref` resolves** rather than listing schemas by hand, so this class of bug can't come back.
- `clippy.toml` whitelists "OpenAPI" and "mDNS" for `doc_markdown`, rather than backticking prose.
- **Not verified live:** mDNS announcement on a real network. It needs a LAN bind, and on macOS that can trigger a firewall prompt. The code path is small and uses the library's documented API. Verify with `cargo run -- --music-dir … --bind 0.0.0.0:8080 --advertise` and `dns-sd -B _bards-song._tcp`.

## Whole-project review (after iteration 8)

- **Dependency direction holds:** `bards-core` has no IO, HTTP, audio or serde dependencies. Only `bards-server/src/main.rs` knows every concrete type.
- **No locks in our code.** All mutable state is owned by the `Engine` actor (plus `Player` and `Scans` inside it). The audio device is owned by its thread. The only internally synchronised primitives are tokio channels and `watch` (for the multi-reader status), both encapsulated. `Arc` appears once, for immutable sharing of the scanner with scan threads.
- **Compile-time guarantees used:** validated newtypes (`LibraryPath`, `PlaylistName`, `Volume`, `TrackId`, `PlaylistId`); a non-empty, consuming `Queue`; unforgeable `PlaybackToken`s; exhaustive matches from `EngineError` → HTTP status and over `(State, Transport)`; `!Send` audio confined to its thread; static dispatch over every port; typed replies on every command.
- **SOLID check:** each module has one reason to change (`Engine` dispatch/playlists, `Player` playback, `Scans` scan execution, one API module per resource). Ports are small and cohesive. New controls, modes or errors fail to compile until every affected mapping is handled.
- **Candidates for next iterations:** push playlist changes over `/events` (a gap found in iteration 6); loop/repeat mode for ambient scenes (a new `PlaybackMode` variant, and the compiler will list every place to update); crossfade between playlists; persisting volume.

## Iteration 9 — Import playlists from Apple Music

- **Format:** Apple Music's own library database is proprietary, but *File → Library → Export Library…* writes the long-standing iTunes Library XML (an Apple plist): `Tracks` (id → name, artist, `file://` `Location`) and `Playlists` (ordered track ids). Single-playlist XML exports have the same shape, so both work.
- **Core stays format-agnostic** (`import.rs`). Adapters produce `PlaylistImport { name, tracks: Vec<ImportedTrack> }`, where each track's `source` is `Result<LibraryPath, MissingReason>`, so "where is it, or why can't we tell" is one type. `plan()` is a **pure function** that matches against the library and existing names and decides create or skip; the Engine applies the plan in **one `change_playlists` save**, so a storage failure imports nothing.
- **Rules:** a playlist whose name already exists is skipped, which makes importing idempotent (an earlier import or a duplicate name in the same file). Playlists with no track in the library, or with an invalid name, are skipped. Missing tracks are reported per playlist with a reason: `NotLocal` (streamed or cloud), `OutsideMusicFolder`, or `NotInLibrary` (unsupported format, or a rescan is needed). New playlists are sequential, because Apple doesn't store a reliable per-playlist shuffle.
- **Infra:** `AppleMusicImporter` (serde + `plist`). It percent-decodes `file://` URLs with `url::Url::to_file_path`, strips the music folder, and accepts either the configured or the canonical root, because macOS paths may appear via symlinks (`/var` → `/private/var`). It ignores built-in playlists (`Master`, `Distinguished Kind`), folders, and hidden lists.
- **Unicode:** macOS file names and exports can disagree on composed vs decomposed accents ("é" vs "e" + combining accent), which are different bytes and therefore different `TrackId`s. `Library::find` uses an NFC-normalised path index. Ids themselves are unchanged, so playback paths stay byte-exact on case- and normalisation-sensitive filesystems.
- **Server:** `POST /api/v1/playlists/import/apple-music` takes the raw XML body. **The upload doesn't need the server to have access to the Music app's files**, and a phone controller can use the same endpoint. The 256 MiB body limit applies to this route only (axum's default of 2 MB is too small for library exports). Parsing runs in `spawn_blocking`. **Web:** an "Import from Apple Music" panel with instructions and a report; missing tracks are grouped by reason in collapsible lists.

**Review / refactor:**
- **`AppState` + `FromRef`:** the importer (which knows the music folder) needed to reach a handler. Handlers still extract `State<EngineHandle>` exactly as before; only the router type parameter changed. The alternatives (a global, or pushing the music root into core) were worse.
- **No new port.** Parsing is a pure function on uploaded bytes at the boundary, like DTO parsing, so a trait in core would have had one implementation and no core caller. The format-neutral `PlaylistImport` is the seam: another source (M3U, Rekordbox, …) means a new adapter with no core changes.
- `api.js`: `send` (any body) was split from `request` (JSON) to support the raw file upload. `Map.groupBy` was replaced with a loop, because a GM's tablet may run an older browser.
- The spec-coverage test failed until the new route was added to the expected list, which is the intended tripwire.
- **Verification:** with the real binary and a realistic export (DOCTYPE, built-in playlists, a decomposed percent-encoded "Bärd Folk/Café Jig", a streamed track, a track on another disk), the import created the playlist in order and reported both unavailable tracks with the right reasons. A 15 MB / 40,000-track export uploaded and was processed in 1.2 s (debug build).
- **Not verified:** an export from a real Apple Music library (none exists on this machine; one would have to be exported from the Music app). Clicking through the import panel in a browser.

## Iteration 10 — Browse the library by artist and album in the playlist editor

- **Core:** `Track` now holds its `TrackInfo` (title, artist, album, album artist, disc, track number, duration) behind `info()`, rather than growing one getter per tag. `title()` stays a method because it applies the file-name fallback.
- **Infra:** `FsScanner` reads album, album artist (`ItemKey::AlbumArtist`, which has no `Accessor` method), disc and track number. A test writes a real ID3v2 tag into a generated WAV and reads it back.
- **API:** `TrackDto` gains `album`, `album_artist`, `disc_number` and `track_number`. They are additive and nullable, so existing clients are unaffected. The album-artist → artist fallback is left to clients, because it is presentation and the raw tag is more useful to them.
- **Web:** the editor's library list became a `trackBrowser` component. It has three filters (title; artist, which matches artist *or* album artist; album), each with `<datalist>` suggestions from the indexed library. The album suggestions narrow to the chosen artist. Columns are Title / Album artist / Album; the path moved to a row tooltip. Sortable headers toggle ascending/descending. The default is album artist → album, with disc → track → title as tiebreakers in every order, so albums read in their natural order. Matching ignores case and accents (`normalize("NFD")`), and sorting uses `Intl.Collator` (numeric-aware, untagged values last).

**Review / refactor:**
- Extracting `trackBrowser` out of `playlistForm` gives the form one job (name, mode, ordered selection). The browser talks to it only through `isSelected` / `onToggle`, so it could later replace the read-only Library view's table too.
- Sorting and filtering stay client-side. The whole library is already sent to the editor, and a few thousand rows sort instantly. Server-side query parameters would add API surface that no client needs yet.
- **Not verified:** clicking through the editor in a browser (JS syntax-checked only). An existing library picks up album tags after a restart or **Rescan**.

## Small change — Playlists listed by name

- `GET /playlists` returns playlists sorted by name, ignoring case. Ties fall back to the exact name and then the id, so the order is deterministic. The sorting happens in core (`Playlists::sorted_by_name`), so every controller shows the same order without re-implementing it. Storage stays ordered by id, which id allocation and the binary-search lookups rely on.

## Small change — Playlist covers

- **Core (`cover.rs`):** `CoverImage` can only be built from bytes in a format every browser displays (PNG, JPEG, GIF, WebP), **detected from the content**, never from the client's `Content-Type`, and at most 10 MiB. SVG is rejected on purpose because it can carry scripts. Its `CoverId` is a content hash (the FNV-1a that `TrackId` uses, now shared in `hash.rs`), so identical uploads share one file and a changed image always gets a new id.
- **The cover lives on `Playlist`, not in `PlaylistSpec`.** The spec is what `PUT /playlists/{id}` replaces, so editing a playlist's name or tracks keeps its cover, and existing clients that don't know about covers can't wipe one by accident.
- **Port:** `CoverStore { save, load, remove }`, keyed by `Cover` (id + format). The engine stores the new image *before* saving the playlists, so a saved playlist never points at a missing file. Afterwards it removes whichever image ended up unused (the old one on success, the new one on failure), but only if **no other playlist shows it**. Deleting a playlist cleans up the same way. A failed delete only leaves a stray file behind, so it is logged, not reported. `EngineError::NoCover` maps to 404; the exhaustive `ApiError` match required that mapping.
- **Infra:** `FsCoverStore` writes `data/covers/<id>.<ext>` (temp file + rename). `playlists.json` gains an optional `"cover": "<id>.<ext>"`. It is additive and defaults to none, so version-1 files still load and the format version stays 1 (tested).
- **API:** `GET/PUT/DELETE /api/v1/playlists/{id}/cover`. The upload is the raw image body, like the Apple Music import, with a 10 MiB route-local body limit (larger bodies get 413). `GET` sends the detected media type, `nosniff`, an `ETag` and `Cache-Control: no-cache`, and answers `If-None-Match` with 304. `PlaylistDto.cover_url` is `null` or `/api/v1/playlists/{id}/cover?v=<cover id>`, so a new image gets a new URL and the browser's in-page image cache can't show a stale one. Image bodies are documented as `type: string, format: binary` through a hand-written `ImageFile` schema, because `Vec<u8>` would be documented as an array of integers, which client generators would get wrong.
- **Web:** dashboard tiles show the cover as a full-width square (`aspect-ratio: 1; object-fit: cover`, so any image is centre-cropped) with the name and details below. Playlists without a cover get a square placeholder with the name's initial, so the grid stays even. The editor has a Cover field with a preview, a file picker and "Remove cover". The upload happens after the playlist is saved; if it fails, the form is not left up (submitting again would create a duplicate), and an alert says the playlist was saved without the change. The playlist list shows small thumbnails.

**Review / refactor:**
- No server-side resizing: it would need an image-decoding dependency, and LAN bandwidth for a handful of tiles is not a problem. Revisit if phones on slow Wi-Fi struggle with large photos.
- **Verification:** the live binary stored and served uploaded PNGs, and the JSON and `covers/` contents were as expected. Headless Firefox rendered the dashboard (a 3:1 image cropped to a square, placeholders for playlists without covers) and the playlists view with thumbnails and the cover field.
- **Not verified:** picking a file in the editor and saving, clicked through by hand (the headless browser can't drive a file dialog). The API calls it makes are covered by the HTTP tests.
- **Candidate:** offer the embedded artwork of a playlist's tracks as cover suggestions (`lofty` can read it during the scan).
