use std::path::Path;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use bards_core::{Adapters, Engine, Library, LibraryPath, Track, TrackInfo, audio_events};
use bards_infra::{
    AppleMusicImporter, FsCoverStore, FsScanner, JsonPlaylistRepository, NullAudioOutput,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn fixture_library() -> Library {
    let track = |path: &str, info| Track::new(LibraryPath::new(Path::new(path)).unwrap(), info);
    Library::new([
        track(
            "tavern/jig.mp3",
            TrackInfo {
                title: Some("Merry Jig".into()),
                artist: Some("Fiddler".into()),
                album: Some("Tavern Tunes".into()),
                album_artist: Some("The Bards".into()),
                disc_number: Some(1),
                track_number: Some(3),
                ..TrackInfo::default()
            },
        ),
        track("combat/drums.ogg", TrackInfo::default()),
    ])
}

/// The real application (JSON storage and a music folder in temp dirs, no
/// audio), driven in-process. Starts with `fixture_library()`; a rescan
/// reads the (initially empty) music folder.
struct TestApp {
    router: axum::Router,
    data_dir: tempfile::TempDir,
    music_dir: tempfile::TempDir,
}

impl TestApp {
    fn new() -> Self {
        Self::with_dirs(tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
    }

    fn with_dirs(data_dir: tempfile::TempDir, music_dir: tempfile::TempDir) -> Self {
        let adapters = Adapters {
            playlists: JsonPlaylistRepository::new(data_dir.path().join("playlists.json")),
            covers: FsCoverStore::new(data_dir.path().join("covers")),
            scanner: FsScanner::new(music_dir.path()),
            audio: NullAudioOutput,
            audio_events: audio_events().1,
        };
        let (engine, handle) = Engine::new(fixture_library(), adapters).unwrap();
        tokio::spawn(engine.run());
        Self {
            router: bards_server::app(handle, AppleMusicImporter::new(music_dir.path())),
            data_dir,
            music_dir,
        }
    }

    /// Simulates a restart: a fresh engine over the same data directory.
    fn restart(self) -> Self {
        Self::with_dirs(self.data_dir, self.music_dir)
    }

    async fn send(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, String) {
        let request = Request::builder().method(method).uri(uri);
        let request = match body {
            Some(json) => request
                .header("content-type", "application/json")
                .body(Body::from(json.to_string())),
            None => request.body(Body::empty()),
        };
        let response = self.router.clone().oneshot(request.unwrap()).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    async fn json(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, body) = self.send(method, uri, body).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    async fn track_ids(&self) -> Vec<String> {
        let (_, tracks) = self.json(Method::GET, "/api/v1/tracks", None).await;
        tracks
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[tokio::test]
async fn health_is_ok() {
    assert_eq!(
        TestApp::new().send(Method::GET, "/health", None).await,
        (StatusCode::OK, "ok".into())
    );
}

#[tokio::test]
async fn serves_web_ui() {
    let (status, body) = TestApp::new().send(Method::GET, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Bard's Song"));
}

#[tokio::test]
async fn lists_tracks_sorted_by_path() {
    let (status, body) = TestApp::new()
        .json(Method::GET, "/api/v1/tracks", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let summary: Vec<_> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|t| json!([t["path"], t["title"]]))
        .collect();
    assert_eq!(
        summary,
        [
            json!(["combat/drums.ogg", "drums"]),
            json!(["tavern/jig.mp3", "Merry Jig"])
        ]
    );
    assert_eq!(body[0]["id"].as_str().unwrap().len(), 16);
    let jig = &body[1];
    assert_eq!(
        [
            &jig["artist"],
            &jig["album"],
            &jig["album_artist"],
            &jig["disc_number"],
            &jig["track_number"]
        ],
        [
            &json!("Fiddler"),
            &json!("Tavern Tunes"),
            &json!("The Bards"),
            &json!(1),
            &json!(3)
        ]
    );
    assert!(body[0]["album"].is_null(), "untagged fields are null");
}

#[tokio::test]
async fn creates_playlists_that_survive_a_restart() {
    let app = TestApp::new();
    let tracks = app.track_ids().await;

    let (status, created) = app
        .json(
            Method::POST,
            "/api/v1/playlists",
            Some(json!({"name": " Tavern ", "mode": "shuffled", "tracks": tracks})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        created,
        json!({"id": "1", "name": "Tavern", "mode": "shuffled", "tracks": tracks, "cover_url": null})
    );

    let app = app.restart();
    let (status, listed) = app.json(Method::GET, "/api/v1/playlists", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed, json!([created]));
}

#[tokio::test]
async fn lists_playlists_by_name() {
    let app = TestApp::new();
    for name in ["tavern", "Combat", "ambush"] {
        let body = json!({"name": name, "mode": "sequential", "tracks": []});
        app.json(Method::POST, "/api/v1/playlists", Some(body))
            .await;
    }
    let (_, listed) = app.json(Method::GET, "/api/v1/playlists", None).await;
    let names: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["name"])
        .collect();
    assert_eq!(names, ["ambush", "Combat", "tavern"]);
}

#[tokio::test]
async fn rejects_invalid_playlists() {
    let app = TestApp::new();
    let cases = [
        (
            json!({"name": "  ", "mode": "sequential"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"name": "x", "mode": "sequential", "tracks": ["zz"]}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"name": "x", "mode": "sequential", "tracks": ["0000000000000001"]}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({"name": "x", "mode": "backwards"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ];
    for (body, expected) in cases {
        let (status, _) = app
            .send(Method::POST, "/api/v1/playlists", Some(body.clone()))
            .await;
        assert_eq!(status, expected, "{body}");
    }
    let (_, listed) = app.json(Method::GET, "/api/v1/playlists", None).await;
    assert_eq!(listed, json!([]));
}

#[tokio::test]
async fn edits_and_deletes_playlists() {
    let app = TestApp::new();
    let tracks = app.track_ids().await;
    let (_, created) = app
        .json(
            Method::POST,
            "/api/v1/playlists",
            Some(json!({"name": "Tavern", "mode": "sequential", "tracks": [tracks[0]]})),
        )
        .await;
    let uri = format!("/api/v1/playlists/{}", created["id"].as_str().unwrap());

    let edit = json!({"name": "Inn", "mode": "shuffled", "tracks": [tracks[1], tracks[0]]});
    let (status, updated) = app.json(Method::PUT, &uri, Some(edit)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        updated,
        json!({"id": created["id"], "name": "Inn", "mode": "shuffled", "tracks": [tracks[1], tracks[0]], "cover_url": null})
    );

    let (status, _) = app.send(Method::DELETE, &uri, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, listed) = app.json(Method::GET, "/api/v1/playlists", None).await;
    assert_eq!(listed, json!([]));
}

/// Sends raw bytes (an image upload) and returns status, headers and body.
async fn send_bytes(
    app: &TestApp,
    request: axum::http::request::Builder,
    body: &[u8],
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let request = request.body(Body::from(body.to_vec())).unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes().to_vec();
    (parts.status, parts.headers, body)
}

#[tokio::test]
async fn sets_serves_and_removes_playlist_covers() {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really pixels";
    let app = TestApp::new();
    let body = json!({"name": "Tavern", "mode": "sequential"});
    let (_, created) = app
        .json(Method::POST, "/api/v1/playlists", Some(body.clone()))
        .await;
    let uri = "/api/v1/playlists/1/cover";
    assert_eq!(
        app.send(Method::GET, uri, None).await.0,
        StatusCode::NOT_FOUND
    );

    // The declared content type is ignored; the format is detected.
    let upload = Request::put(uri).header("content-type", "application/octet-stream");
    let (status, _, updated) = send_bytes(&app, upload, PNG).await;
    assert_eq!(status, StatusCode::OK);
    let updated: Value = serde_json::from_slice(&updated).unwrap();
    let cover_url = updated["cover_url"].as_str().unwrap().to_owned();
    assert!(
        cover_url.starts_with("/api/v1/playlists/1/cover?v="),
        "{cover_url}"
    );
    assert_eq!(updated["name"], created["name"]);

    // Survives a restart, and an edit of the playlist's content.
    let app = app.restart();
    app.json(Method::PUT, "/api/v1/playlists/1", Some(body))
        .await;
    let (_, listed) = app.json(Method::GET, "/api/v1/playlists", None).await;
    assert_eq!(listed[0]["cover_url"], cover_url.as_str());

    let (status, headers, image) = send_bytes(&app, Request::get(&cover_url), &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(image, PNG);
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    let etag = headers["etag"].clone();
    let revalidate = Request::get(uri).header("if-none-match", etag);
    assert_eq!(
        send_bytes(&app, revalidate, &[]).await.0,
        StatusCode::NOT_MODIFIED
    );

    let (status, removed) = app.json(Method::DELETE, uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["cover_url"], Value::Null);
    assert_eq!(
        app.send(Method::GET, uri, None).await.0,
        StatusCode::NOT_FOUND
    );
    let covers = std::fs::read_dir(app.data_dir.path().join("covers")).unwrap();
    assert_eq!(covers.count(), 0, "the unused image file was deleted");
}

#[tokio::test]
async fn rejects_invalid_covers() {
    let app = TestApp::new();
    let body = json!({"name": "Tavern", "mode": "sequential"});
    app.json(Method::POST, "/api/v1/playlists", Some(body))
        .await;
    let put = |uri: &str| Request::put(uri).header("content-type", "image/svg+xml");

    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>";
    let (status, _, error) = send_bytes(&app, put("/api/v1/playlists/1/cover"), svg).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        String::from_utf8(error)
            .unwrap()
            .contains("PNG, JPEG, GIF or WebP")
    );

    let huge = vec![0xFF; 10 * 1024 * 1024 + 1];
    let (status, _, _) = send_bytes(&app, put("/api/v1/playlists/1/cover"), &huge).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let (status, _, _) = send_bytes(&app, put("/api/v1/playlists/9/cover"), b"GIF89a").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn missing_playlists_are_not_found() {
    let app = TestApp::new();
    let body = json!({"name": "x", "mode": "sequential"});
    for uri in ["/api/v1/playlists/42", "/api/v1/playlists/not-a-number"] {
        assert_eq!(
            app.send(Method::PUT, uri, Some(body.clone())).await.0,
            StatusCode::NOT_FOUND,
            "PUT {uri}"
        );
        assert_eq!(
            app.send(Method::DELETE, uri, None).await.0,
            StatusCode::NOT_FOUND,
            "DELETE {uri}"
        );
    }
}

#[tokio::test]
async fn plays_playlists() {
    let app = TestApp::new();
    let tracks = app.track_ids().await;
    let (_, playlist) = app
        .json(
            Method::POST,
            "/api/v1/playlists",
            Some(json!({"name": "Tavern", "mode": "shuffled", "tracks": tracks})),
        )
        .await;
    let (_, empty) = app
        .json(
            Method::POST,
            "/api/v1/playlists",
            Some(json!({"name": "Empty", "mode": "sequential"})),
        )
        .await;

    let play = |id: &Value| Some(json!({"playlist_id": id}));
    assert_eq!(
        app.send(Method::POST, "/api/v1/player/play", play(&playlist["id"]))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.send(Method::POST, "/api/v1/player/play", play(&empty["id"]))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.send(Method::POST, "/api/v1/player/play", play(&json!("404")))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn transport_controls_and_volume() {
    let app = TestApp::new();
    for action in ["pause", "resume", "next", "previous", "stop"] {
        let (status, _) = app
            .send(Method::POST, &format!("/api/v1/player/{action}"), None)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{action}");
    }
    assert_eq!(
        app.send(Method::POST, "/api/v1/player/rewind", None)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );

    let volume = |v: Value| {
        app.send(
            Method::PUT,
            "/api/v1/player/volume",
            Some(json!({"volume": v})),
        )
    };
    assert_eq!(volume(json!(40)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(volume(json!(101)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(volume(json!(-1)).await.0, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn reports_player_status() {
    let app = TestApp::new();
    let tracks = app.track_ids().await;
    let (_, playlist) = app
        .json(
            Method::POST,
            "/api/v1/playlists",
            Some(json!({"name": "P", "mode": "sequential", "tracks": tracks})),
        )
        .await;
    assert_eq!(
        app.json(Method::GET, "/api/v1/player", None).await.1,
        json!({"volume": 80, "now_playing": null})
    );

    app.send(
        Method::POST,
        "/api/v1/player/play",
        Some(json!({"playlist_id": playlist["id"]})),
    )
    .await;
    app.send(Method::POST, "/api/v1/player/pause", None).await;

    let (status, body) = app.json(Method::GET, "/api/v1/player", None).await;
    assert_eq!(status, StatusCode::OK);
    let now = &body["now_playing"];
    assert_eq!(
        json!([
            now["playlist_id"],
            now["track"]["id"],
            now["paused"],
            now["position"],
            now["length"]
        ]),
        json!([playlist["id"], tracks[0], true, 0, 2])
    );
}

#[tokio::test]
async fn streams_status_events() {
    let app = TestApp::new();
    let response = app
        .router
        .clone()
        .oneshot(Request::get("/api/v1/events").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let mut body = response.into_body();

    let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert_eq!(
        String::from_utf8(first.to_vec()).unwrap(),
        "event: status\ndata: {\"volume\":80,\"now_playing\":null}\n\n"
    );

    app.send(
        Method::PUT,
        "/api/v1/player/volume",
        Some(json!({"volume": 55})),
    )
    .await;
    let next = body.frame().await.unwrap().unwrap().into_data().unwrap();
    assert!(
        String::from_utf8(next.to_vec())
            .unwrap()
            .contains("\"volume\":55")
    );
}

#[tokio::test]
async fn rescans_the_music_folder() {
    let app = TestApp::new();
    let music = app.music_dir.path();
    std::fs::create_dir(music.join("tavern")).unwrap();
    std::fs::write(music.join("tavern/jig.mp3"), b"kept").unwrap();
    std::fs::write(music.join("rain.ogg"), b"added").unwrap();

    let (status, summary) = app.json(Method::POST, "/api/v1/library/rescan", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary, json!({"tracks": 2, "added": 1, "removed": 1}));
    let (_, tracks) = app.json(Method::GET, "/api/v1/tracks", None).await;
    let paths: Vec<_> = tracks
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["path"].clone())
        .collect();
    assert_eq!(paths, [json!("rain.ogg"), json!("tavern/jig.mp3")]);
}

#[tokio::test]
async fn failed_rescan_is_a_server_error() {
    let app = TestApp::new();
    std::fs::remove_dir(app.music_dir.path()).unwrap();

    let (status, body) = app.json(Method::POST, "/api/v1/library/rescan", None).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("cannot read music directory")
    );
    let (_, tracks) = app.json(Method::GET, "/api/v1/tracks", None).await;
    assert_eq!(tracks.as_array().unwrap().len(), 2, "old library is kept");
}

#[tokio::test]
async fn publishes_an_openapi_spec_covering_every_route() {
    let (status, spec) = TestApp::new()
        .json(Method::GET, "/api/v1/openapi.json", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(spec["info"]["title"], "Bard's Song API");
    assert_eq!(spec["info"]["version"], env!("CARGO_PKG_VERSION"));

    let mut documented: Vec<String> = spec["paths"]
        .as_object()
        .unwrap()
        .iter()
        .flat_map(|(path, item)| {
            item.as_object()
                .unwrap()
                .keys()
                .map(move |method| format!("{} {path}", method.to_uppercase()))
        })
        .collect();
    documented.sort();
    assert_eq!(
        documented,
        [
            "DELETE /api/v1/playlists/{id}",
            "DELETE /api/v1/playlists/{id}/cover",
            "GET /api/v1/events",
            "GET /api/v1/player",
            "GET /api/v1/playlists",
            "GET /api/v1/playlists/{id}/cover",
            "GET /api/v1/tracks",
            "POST /api/v1/library/rescan",
            "POST /api/v1/player/play",
            "POST /api/v1/player/{action}",
            "POST /api/v1/playlists",
            "POST /api/v1/playlists/import/apple-music",
            "PUT /api/v1/player/volume",
            "PUT /api/v1/playlists/{id}",
            "PUT /api/v1/playlists/{id}/cover",
        ]
    );
    // Client generators fail on dangling references.
    let mut refs = Vec::new();
    collect_refs(&spec, &mut refs);
    assert_ne!(refs.len(), 0, "the spec should share schemas via $ref");
    for reference in refs {
        let name = reference.strip_prefix("#/components/schemas/").unwrap();
        assert!(
            spec["components"]["schemas"][name].is_object(),
            "dangling $ref {reference}"
        );
    }
}

fn collect_refs(value: &Value, refs: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get("$ref") {
                refs.push(reference.clone());
            }
            map.values().for_each(|v| collect_refs(v, refs));
        }
        Value::Array(items) => items.iter().for_each(|v| collect_refs(v, refs)),
        _ => {}
    }
}

/// A minimal Apple Music library export. `tracks` are (id, name, location).
fn apple_music_export(
    tracks: &[(u32, &str, Option<String>)],
    playlists: &[(&str, &str, &[u32])],
) -> String {
    let tracks: String = tracks
        .iter()
        .map(|(id, name, location)| {
            let location = location
                .as_ref()
                .map_or(String::new(), |l| format!("<key>Location</key><string>{l}</string>"));
            format!("<key>{id}</key><dict><key>Track ID</key><integer>{id}</integer><key>Name</key><string>{name}</string>{location}</dict>")
        })
        .collect::<Vec<_>>()
        .concat();
    let playlists: String = playlists
        .iter()
        .map(|(name, extra, ids)| {
            let items = ids
                .iter()
                .map(|id| format!("<dict><key>Track ID</key><integer>{id}</integer></dict>"))
                .collect::<Vec<_>>()
                .concat();
            format!("<dict><key>Name</key><string>{name}</string>{extra}<key>Playlist Items</key><array>{items}</array></dict>")
        })
        .collect::<Vec<_>>()
        .concat();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
         <key>Tracks</key><dict>{tracks}</dict><key>Playlists</key><array>{playlists}</array></dict></plist>"
    )
}

#[tokio::test]
async fn imports_apple_music_playlists() {
    let app = TestApp::new();
    let music = app.music_dir.path();
    std::fs::create_dir(music.join("Tavern Songs")).unwrap();
    std::fs::write(music.join("Tavern Songs/jig.mp3"), b"x").unwrap();
    app.send(Method::POST, "/api/v1/library/rescan", None).await;
    let jig = format!("file://{}/Tavern%20Songs/jig.mp3", music.display());
    let xml = apple_music_export(
        &[(1, "Jig", Some(jig)), (2, "Cloud", None)],
        &[
            ("Library", "<key>Master</key><true/>", &[1, 2]),
            ("Tavern", "", &[1, 2]),
            ("Streams", "", &[2]),
        ],
    );
    let import = |xml: String| {
        let request = Request::post("/api/v1/playlists/import/apple-music")
            .header("content-type", "application/xml")
            .body(Body::from(xml))
            .unwrap();
        let router = app.router.clone();
        async move {
            let response = router.oneshot(request).await.unwrap();
            let status = response.status();
            let body = response.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&body).unwrap())
        }
    };

    let (status, report) = import(xml.clone()).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        report,
        json!({"playlists": [
            {"status": "created", "name": "Tavern", "id": "1", "tracks": 1,
             "missing": [{"track": "Cloud", "reason": "not_local"}]},
            {"status": "skipped", "name": "Streams", "reason": "no_playable_tracks"},
        ]})
    );
    let (_, playlists) = app.json(Method::GET, "/api/v1/playlists", None).await;
    assert_eq!(playlists[0]["name"], "Tavern");
    assert_eq!(playlists[0]["mode"], "sequential");

    // Importing again changes nothing.
    let (_, again) = import(xml).await;
    assert_eq!(
        again["playlists"][0],
        json!({"status": "skipped", "name": "Tavern", "reason": "already_exists"})
    );

    let (status, error) = import("hello".into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("not an Apple Music library export")
    );
}
