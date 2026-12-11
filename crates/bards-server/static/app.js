// Bard's Song web controller. Uses only the public /api/v1 API (see api.js).
import { api } from "./api.js";

/**
 * Replaces an element's children. Like `h`, skips `null`/`undefined` so
 * optional children can be written inline (the DOM's own `replaceChildren`
 * would insert them as the text "null").
 */
function setChildren(el, ...children) {
  el.replaceChildren(...children.flat().filter((c) => c != null));
}

/** Minimal DOM builder; text is always inserted as text, never as HTML. */
function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
    else if (key === "checked" || key === "value") el[key] = value;
    else if (value !== false && value != null) el.setAttribute(key, value === true ? "" : value);
  }
  el.append(...children.flat().filter((c) => c != null));
  return el;
}

const formatDuration = (secs) =>
  secs == null ? "" : `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;

const MODES = { sequential: "Sequential", shuffled: "Shuffled" };

/** "Shuffled · 12 tracks · 2 missing": tracks gone from the library are skipped when playing. */
function describePlaylist(playlist, libraryIds) {
  const missing = playlist.tracks.filter((id) => !libraryIds.has(id)).length;
  return `${MODES[playlist.mode]} · ${playlist.tracks.length} tracks${missing ? ` · ${missing} missing` : ""}`;
}
const BLANK = Object.freeze({ name: "", mode: "sequential", tracks: [], cover_url: null });

/** A playlist's cover as a square, or a placeholder showing its initial. Decorative: the name is always shown beside it. */
function coverArt(playlist, size) {
  const cls = `cover ${size}`;
  return playlist.cover_url
    ? h("img", { class: cls, src: playlist.cover_url, alt: "", loading: "lazy", decoding: "async" })
    : h("span", { class: `${cls} placeholder`, "aria-hidden": "true" }, [...playlist.name.trim()][0]?.toUpperCase() ?? "♪");
}

const COVER_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const MAX_COVER_BYTES = 10 * 1024 * 1024;

/**
 * Chooses, previews or clears a playlist's cover. Nothing is uploaded here:
 * `change()` is `undefined` (keep), a `File` (upload) or `null` (remove).
 */
function coverPicker(initial, nameOf, error) {
  let change;
  let previewUrl;
  const preview = h("div", { class: "cover-preview" });
  const input = h("input", {
    type: "file", accept: COVER_TYPES.join(","),
    onchange: () => {
      const [file] = input.files;
      if (!file) return;
      // The server checks the content too; this only gives a quicker, clearer message.
      const problem = file.type && !COVER_TYPES.includes(file.type) ? "The cover must be a PNG, JPEG, GIF or WebP image."
        : file.size > MAX_COVER_BYTES ? "The cover image must be at most 10 MiB." : "";
      error.textContent = problem;
      if (problem) { input.value = ""; return; }
      change = file;
      show();
    },
  });
  const remove = h("button", { type: "button", class: "secondary", onclick: () => { change = null; input.value = ""; show(); } }, "Remove cover");

  function show() {
    if (previewUrl) URL.revokeObjectURL(previewUrl);
    previewUrl = change ? URL.createObjectURL(change) : null;
    const url = change === undefined ? initial.cover_url : previewUrl;
    preview.replaceChildren(coverArt({ name: nameOf(), cover_url: url }, "preview"));
    remove.hidden = !url;
  }
  show();
  return {
    element: h("fieldset", { class: "cover-picker" }, h("legend", {}, "Cover"), preview,
      h("div", { class: "cover-actions" }, input, remove,
        h("span", { class: "muted small" }, "PNG, JPEG, GIF or WebP, up to 10 MiB. Shown as a square."))),
    change: () => change,
    refresh: show,
  };
}

/**
 * Form for a playlist's name, mode, cover and ordered tracks.
 * `initial` is an existing playlist (or a blank one); `onSubmit` receives the
 * request body and the cover change (see `coverPicker`).
 */
function playlistForm(tracks, initial, onSubmit, submitLabel) {
  const byId = new Map(tracks.map((t) => [t.id, t]));
  const selected = [...initial.tracks]; // ordered; may contain ids missing from the library
  const error = h("p", { class: "error" });
  const name = h("input", {
    name: "name", required: true, maxlength: 100, value: initial.name, placeholder: "e.g. Tavern",
    // The placeholder cover shows the name's initial.
    oninput: () => { if (cover.change() === undefined && !initial.cover_url) cover.refresh(); },
  });
  const cover = coverPicker(initial, () => name.value, error);
  const modeRadios = Object.entries(MODES).map(([value, label]) =>
    h("label", {}, h("input", { type: "radio", name: "mode", value, checked: initial.mode === value }), ` ${label}`));
  const selection = h("ol", { class: "selection" });
  const browser = trackBrowser(tracks, {
    isSelected: (id) => selected.includes(id),
    onToggle: (id, checked) => {
      if (checked) selected.push(id);
      else selected.splice(selected.indexOf(id), 1);
      renderSelection();
    },
  });

  const move = (index, delta) => {
    const target = index + delta;
    if (target < 0 || target >= selected.length) return;
    [selected[index], selected[target]] = [selected[target], selected[index]];
    renderSelection();
  };

  function renderSelection() {
    selection.replaceChildren(...selected.map((id, i) =>
      h("li", {},
        h("span", { class: byId.has(id) ? "" : "muted" }, byId.get(id)?.title ?? "(missing file)"),
        h("span", { class: "actions" },
          h("button", { type: "button", class: "icon", title: "Move up", onclick: () => move(i, -1) }, "↑"),
          h("button", { type: "button", class: "icon", title: "Move down", onclick: () => move(i, 1) }, "↓"),
          h("button", { type: "button", class: "icon", title: "Remove", onclick: () => { selected.splice(i, 1); renderSelection(); browser.refresh(); } }, "✕")))));
    if (selected.length === 0) selection.replaceChildren(h("li", { class: "muted" }, "No tracks selected."));
  }
  renderSelection();

  return h("form", {
    class: "playlist-form",
    onsubmit: async (e) => {
      e.preventDefault();
      try {
        await onSubmit({ name: name.value, mode: new FormData(e.target).get("mode"), tracks: selected }, cover.change());
      } catch (err) {
        error.textContent = err.message;
      }
    },
  },
  h("label", {}, "Name ", name),
  h("fieldset", {}, h("legend", {}, "Playback"), modeRadios),
  cover.element,
  h("div", { class: "columns" },
    h("div", {}, h("h3", {}, "Library"), browser.element),
    h("div", {}, h("h3", {}, "Playlist order"), h("div", { class: "scroll" }, selection))),
  error,
  h("button", { type: "submit" }, submitLabel));
}

/** Lower-case and without accents, so "cafe" matches "Café". */
const fold = (text) => (text ?? "").normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

/** The album artist, falling back to the track artist (as music apps do). */
const albumArtistOf = (track) => track.album_artist ?? track.artist ?? "";

const collator = new Intl.Collator(undefined, { sensitivity: "base", numeric: true });
/** Compares text with empty values last, so untagged files sort after tagged ones. */
const compareText = (a, b) => (!a - !b) || collator.compare(a ?? "", b ?? "");
const compareNumber = (a, b) => (a ?? Infinity) - (b ?? Infinity);

/** Sort orders: each key falls back to album order (disc, track) and title. */
const TRACK_SORTS = {
  album_artist: { label: "Album artist", keys: [(a, b) => compareText(albumArtistOf(a), albumArtistOf(b)), (a, b) => compareText(a.album, b.album)] },
  album: { label: "Album", keys: [(a, b) => compareText(a.album, b.album), (a, b) => compareText(albumArtistOf(a), albumArtistOf(b))] },
  title: { label: "Title", keys: [(a, b) => compareText(a.title, b.title), (a, b) => compareText(albumArtistOf(a), albumArtistOf(b))] },
};
const ALBUM_ORDER = [
  (a, b) => compareNumber(a.disc_number, b.disc_number),
  (a, b) => compareNumber(a.track_number, b.track_number),
  (a, b) => compareText(a.title, b.title),
];

/** Distinct non-empty values, sorted for display in a suggestion list. */
const distinct = (values) => [...new Set(values.filter(Boolean))].sort(collator.compare);

/**
 * Filterable, sortable track table with a checkbox per track.
 * Filters: title text, artist (matches artist or album artist) and album,
 * the latter two with suggestions from the library.
 */
function trackBrowser(tracks, { isSelected, onToggle }) {
  let sort = { key: "album_artist", descending: false };
  const suggestions = (id, values) => h("datalist", { id }, values.map((value) => h("option", { value })));
  // Unique ids: the editor may be re-created while an old one is still in the DOM.
  const uid = Math.random().toString(36).slice(2);
  const artistList = suggestions(`artists-${uid}`, distinct(tracks.flatMap((t) => [t.artist, t.album_artist])));
  const albumList = suggestions(`albums-${uid}`, []);
  const field = (placeholder, list) => h("input", {
    type: "search", placeholder, list, autocomplete: "off", oninput: () => { updateAlbumSuggestions(); refresh(); },
  });
  const title = field("Title…");
  const artist = field("Artist…", artistList.id);
  const album = field("Album…", albumList.id);
  const counter = h("span", { class: "muted small" });
  const head = h("tr");
  const rows = h("tbody");

  const matchesArtist = (t) => {
    const needle = fold(artist.value);
    return !needle || fold(t.artist).includes(needle) || fold(t.album_artist).includes(needle);
  };

  /** Album suggestions follow the artist filter: only that artist's albums. */
  function updateAlbumSuggestions() {
    const albums = distinct(tracks.filter(matchesArtist).map((t) => t.album));
    albumList.replaceChildren(...albums.map((value) => h("option", { value })));
  }

  function renderHead() {
    const sortable = (key) => {
      const active = sort.key === key;
      return h("th", {
        class: `sortable${active ? " active" : ""}`,
        title: `Sort by ${TRACK_SORTS[key].label.toLowerCase()}`,
        onclick: () => {
          sort = { key, descending: active && !sort.descending };
          renderHead();
          refresh();
        },
      }, TRACK_SORTS[key].label, active ? (sort.descending ? " ▼" : " ▲") : "");
    };
    head.replaceChildren(h("th"), sortable("title"), sortable("album_artist"), sortable("album"));
  }

  function refresh() {
    const [needleTitle, needleAlbum] = [fold(title.value), fold(album.value)];
    const comparators = [...TRACK_SORTS[sort.key].keys, ...ALBUM_ORDER];
    const direction = sort.descending ? -1 : 1;
    const visible = tracks
      .filter((t) => fold(t.title).includes(needleTitle) && matchesArtist(t) && fold(t.album).includes(needleAlbum))
      .sort((a, b) => direction * comparators.reduce((result, compare) => result || compare(a, b), 0));
    counter.textContent = visible.length === tracks.length ? `${tracks.length} tracks` : `${visible.length} of ${tracks.length} tracks`;
    rows.replaceChildren(...visible.map((t) => h("tr", { title: t.path },
      h("td", {}, h("input", { type: "checkbox", checked: isSelected(t.id), onchange: (e) => onToggle(t.id, e.target.checked) })),
      h("td", {}, t.title),
      h("td", {}, albumArtistOf(t)),
      h("td", {}, t.album ?? ""))));
  }

  updateAlbumSuggestions();
  renderHead();
  refresh();
  return {
    element: h("div", { class: "track-browser" },
      h("div", { class: "filters" }, title, artist, album, artistList, albumList),
      counter,
      h("div", { class: "scroll" }, h("table", { class: "tracks" }, h("thead", {}, head), rows))),
    refresh,
  };
}

/** Shows `err` in `target` if `fn` fails; clears it on success. */
const reportingTo = (target, fn) => async (...args) => {
  try {
    await fn(...args);
    target.textContent = "";
  } catch (err) {
    target.textContent = err.message;
  }
};

/** Teardown callbacks for the current view; run before the next view renders. */
const teardowns = [];
const onLeave = (fn) => teardowns.push(fn);

/**
 * Subscribes to live player status. The browser reconnects automatically
 * after network hiccups; the subscription ends when the view is left.
 */
function subscribeStatus(onStatus) {
  const source = new EventSource("/api/v1/events");
  source.addEventListener("status", (e) => onStatus(JSON.parse(e.data)));
  onLeave(() => source.close());
}

/** Player controls, kept in sync with the live status by `update(status)`. */
function transportBar(errors) {
  const control = (action) => reportingTo(errors, () => api.control(action));
  const button = (label, title, onclick) => h("button", { type: "button", class: "control", title, onclick }, label);
  let paused = false;
  const toggle = button("⏸", "Pause", () => control(paused ? "resume" : "pause")());

  let volumeTimer;
  const volume = h("input", {
    type: "range", min: 0, max: 100, title: "Volume",
    // Debounce: dragging the slider would otherwise send dozens of requests.
    oninput: (e) => {
      clearTimeout(volumeTimer);
      volumeTimer = setTimeout(reportingTo(errors, () => api.setVolume(Number(e.target.value))), 120);
    },
  });
  const nowPlaying = h("div", { class: "now-playing" });

  const bar = h("div", { class: "transport" },
    button("⏮", "Previous track", control("previous")),
    toggle,
    button("⏭", "Next track", control("next")),
    button("⏹", "Stop", control("stop")),
    nowPlaying,
    h("label", { class: "volume" }, "🔊 ", volume));

  function update(status) {
    const now = status.now_playing;
    paused = now?.paused ?? false;
    toggle.textContent = paused ? "▶" : "⏸";
    toggle.title = paused ? "Resume" : "Pause";
    bar.classList.toggle("idle", !now);
    nowPlaying.replaceChildren(now
      ? h("span", {}, h("strong", {}, now.track.title),
        h("span", { class: "muted" }, ` · ${now.position + 1}/${now.length}${now.paused ? " · paused" : ""}`))
      : h("span", { class: "muted" }, "Nothing playing"));
    // Do not fight the user while they drag the slider.
    if (document.activeElement !== volume) volume.value = status.volume;
  }
  return { element: bar, update };
}

const MISSING_REASONS = {
  not_local: "not downloaded / streaming only",
  outside_music_folder: "outside the music folder",
  not_in_library: "not in the library (unsupported format, or rescan needed)",
};
const SKIP_REASONS = {
  already_exists: "a playlist with this name already exists",
  no_playable_tracks: "none of its tracks are in the library",
  invalid_name: "the name is empty or too long",
};

/** Upload an Apple Music export and show what was imported. */
function appleMusicImport() {
  const result = h("div", { class: "import-result" });
  const input = h("input", {
    type: "file", accept: ".xml,application/xml,text/xml",
    onchange: async () => {
      const [file] = input.files;
      if (!file) return;
      input.disabled = true;
      result.replaceChildren(h("p", { class: "muted" }, `Importing ${file.name}…`));
      try {
        const report = await api.importAppleMusic(file);
        result.replaceChildren(importReport(report),
          h("button", { type: "button", class: "secondary", onclick: render }, "Done"));
      } catch (err) {
        result.replaceChildren(h("p", { class: "error" }, err.message));
      } finally {
        input.disabled = false;
        input.value = "";
      }
    },
  });
  return h("details", { class: "import" },
    h("summary", {}, "Import from Apple Music"),
    h("p", { class: "muted small" },
      "In the Music app choose File → Library → Export Library… and select the saved XML file here. ",
      "Tracks are matched by file location, so the music folder must be Apple Music's media folder. ",
      "Playlists with a name that already exists are skipped."),
    input, result);
}

function importReport({ playlists }) {
  const created = playlists.filter((p) => p.status === "created");
  const skipped = playlists.filter((p) => p.status === "skipped");
  const missingList = (missing) => {
    const byReason = new Map();
    for (const m of missing) byReason.set(m.reason, [...(byReason.get(m.reason) ?? []), m]);
    return h("details", {},
      h("summary", { class: "muted" }, `${missing.length} tracks not included`),
      [...byReason].map(([reason, tracks]) => h("div", { class: "small" },
        h("strong", {}, `${MISSING_REASONS[reason] ?? reason} (${tracks.length})`),
        h("ul", {}, tracks.map((t) => h("li", {}, t.track))))));
  };
  return h("div", {},
    h("p", {}, `Imported ${created.length} playlist${created.length === 1 ? "" : "s"}` +
      (skipped.length ? `, skipped ${skipped.length}.` : ".")),
    h("ul", { class: "report" },
      created.map((p) => h("li", {}, "✓ ", h("strong", {}, p.name), ` · ${p.tracks} tracks`,
        p.missing.length ? missingList(p.missing) : null)),
      skipped.map((p) => h("li", { class: "muted" }, `– ${p.name}: ${SKIP_REASONS[p.reason] ?? p.reason}`))));
}

const views = {
  async dashboard() {
    const [playlists, tracks] = await Promise.all([api.listPlaylists(), api.listTracks()]);
    const libraryIds = new Set(tracks.map((t) => t.id));
    if (playlists.length === 0) {
      return h("p", {}, "No playlists yet. ", h("a", { href: "#playlists" }, "Create one"), " to get started.");
    }
    const errors = h("p", { class: "error" });
    const transport = transportBar(errors);
    const tiles = new Map(playlists.map((p) => [p.id, h("button", {
      type: "button", class: "tile",
      onclick: reportingTo(errors, () => api.play(p.id)),
    }, coverArt(p, "large"),
    h("span", { class: "tile-name" }, p.name),
    h("span", { class: "tile-meta" }, describePlaylist(p, libraryIds)))]));

    subscribeStatus((status) => {
      transport.update(status);
      const active = status.now_playing?.playlist_id;
      tiles.forEach((tile, id) => tile.classList.toggle("playing", id === active));
    });
    return h("div", {}, transport.element, errors, h("div", { class: "tiles" }, [...tiles.values()]));
  },

  async playlists() {
    const [playlists, tracks] = await Promise.all([api.listPlaylists(), api.listTracks()]);
    const editor = h("section");
    const showForm = (playlist) => {
      const editing = playlist.id !== undefined;
      setChildren(editor,
        h("h2", {}, editing ? `Edit “${playlist.name}”` : "New playlist"),
        playlistForm(tracks, playlist, async (body, coverChange) => {
          const saved = await (editing ? api.updatePlaylist(playlist.id, body) : api.createPlaylist(body));
          // The playlist is saved by now: report a cover failure without
          // leaving the form up, or submitting again would create a duplicate.
          try {
            if (coverChange) await api.setCover(saved.id, coverChange);
            else if (coverChange === null && saved.cover_url) await api.removeCover(saved.id);
          } catch (err) {
            alert(`“${saved.name}” was saved, but its cover could not be changed: ${err.message}`);
          }
          render();
        }, editing ? "Save changes" : "Create playlist"),
        editing ? h("button", { type: "button", class: "secondary", onclick: () => showForm(BLANK) }, "Cancel") : null);
      editor.scrollIntoView({ behavior: "smooth" });
    };
    const remove = async (playlist) => {
      if (!confirm(`Delete playlist “${playlist.name}”?`)) return;
      await api.deletePlaylist(playlist.id);
      render();
    };

    const list = playlists.length === 0
      ? h("p", { class: "muted" }, "No playlists yet.")
      : h("ul", { class: "playlists" }, playlists.map((p) =>
        h("li", {},
          h("div", { class: "playlist-summary" }, coverArt(p, "small"),
            h("div", {}, h("strong", {}, p.name), " ",
              h("span", { class: "muted" }, describePlaylist(p, new Set(tracks.map((t) => t.id)))))),
          h("span", { class: "actions" },
            h("button", { type: "button", class: "secondary", onclick: () => showForm(p) }, "Edit"),
            h("button", { type: "button", class: "danger", onclick: () => remove(p) }, "Delete")))));
    showForm(BLANK);
    return h("div", {}, h("h2", {}, "Playlists"), list, appleMusicImport(), editor);
  },

  async library() {
    const message = h("span", { class: "muted" });
    const table = h("div");
    const showTracks = async () => table.replaceChildren(trackTable(await api.listTracks()));
    const rescan = h("button", {
      type: "button", class: "secondary",
      onclick: async () => {
        rescan.disabled = true;
        message.textContent = "Scanning…";
        try {
          const { tracks, added, removed } = await api.rescan();
          await showTracks();
          message.textContent = `Rescanned: ${tracks} tracks (${added} added, ${removed} removed).`;
        } catch (err) {
          message.textContent = err.message;
        } finally {
          rescan.disabled = false;
        }
      },
    }, "Rescan music folder");
    await showTracks();
    return h("div", {}, h("div", { class: "row toolbar" }, rescan, message), table);
  },
};

function trackTable(tracks) {
  if (tracks.length === 0) return h("p", {}, "No music found in the library folder.");
  return h("table", { class: "tracks" },
    h("thead", {}, h("tr", {}, h("th", {}, "Title"), h("th", {}, "Artist"), h("th", {}, "Path"), h("th", {}, "Length"))),
    h("tbody", {}, tracks.map((t) =>
      h("tr", {}, h("td", {}, t.title), h("td", {}, t.artist ?? ""), h("td", { class: "muted" }, t.path),
        h("td", {}, formatDuration(t.duration_secs))))));
}

async function render() {
  teardowns.splice(0).forEach((fn) => fn());
  const name = location.hash.slice(1) || "dashboard";
  const view = views[name] ?? views.dashboard;
  document.querySelectorAll("nav a").forEach((a) => a.classList.toggle("active", a.hash === `#${name}`));
  const main = document.getElementById("app");
  try {
    main.replaceChildren(await view());
  } catch (err) {
    main.replaceChildren(h("p", { class: "error" }, err.message));
  }
}

window.addEventListener("hashchange", render);
render();
