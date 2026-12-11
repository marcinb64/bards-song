// Thin client for the Bard's Song /api/v1 API. Any controller could mirror this.
const BASE = "/api/v1";

async function send(method, path, { body, type } = {}) {
  const response = await fetch(BASE + path, { method, headers: type ? { "Content-Type": type } : {}, body });
  if (!response.ok) {
    const detail = await response.json().catch(() => ({}));
    throw new Error(detail.error ?? `${method} ${path} failed: ${response.status} ${response.statusText}`);
  }
  return response.status === 204 ? null : response.json();
}

const request = (method, path, json) =>
  send(method, path, json === undefined ? {} : { body: JSON.stringify(json), type: "application/json" });

export const api = {
  listTracks: () => request("GET", "/tracks"),
  rescan: () => request("POST", "/library/rescan"),
  listPlaylists: () => request("GET", "/playlists"),
  createPlaylist: (playlist) => request("POST", "/playlists", playlist),
  updatePlaylist: (id, playlist) => request("PUT", `/playlists/${encodeURIComponent(id)}`, playlist),
  deletePlaylist: (id) => request("DELETE", `/playlists/${encodeURIComponent(id)}`),
  /** `file`: a PNG, JPEG, GIF or WebP image (at most 10 MiB), uploaded as-is. */
  setCover: (id, file) =>
    send("PUT", `/playlists/${encodeURIComponent(id)}/cover`, { body: file, type: file.type || "application/octet-stream" }),
  removeCover: (id) => request("DELETE", `/playlists/${encodeURIComponent(id)}/cover`),
  /** `file`: an Apple Music library export (XML), uploaded as-is. */
  importAppleMusic: (file) => send("POST", "/playlists/import/apple-music", { body: file, type: "application/xml" }),
  play: (playlistId) => request("POST", "/player/play", { playlist_id: playlistId }),
  /** action: "pause" | "resume" | "next" | "previous" | "stop" */
  control: (action) => request("POST", `/player/${action}`),
  setVolume: (percent) => request("PUT", "/player/volume", { volume: percent }),
};
