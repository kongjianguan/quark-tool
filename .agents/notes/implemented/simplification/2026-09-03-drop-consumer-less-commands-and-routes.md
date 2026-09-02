# Agent Note: drop commands and routes without consumers

Status: implemented

English | [中文](2026-09-03-drop-consumer-less-commands-and-routes.zh.md)

## Problem

Three exposed symbols had no production caller:

- `mpv_stop` (`src-tauri/src/lib.rs`): `app/static/app.js` invokes only `backend_url_command`, `mpv_play`, and `mpv_progress`; `MpvManager::stop` stays because `play` and `Drop` call it internally.
- `GET /api/downloads/{id}` (`download_job` in `src-tauri/src/backend.rs`): the frontend polls `GET /api/downloads` and cancels through `POST /api/downloads/cancel`.
- `iconFor`'s `open` parameter (`app/static/app.js`): both call sites passed a single argument; the second value was only used by the directory-tree renderer removed with the tree pane.

## Decision

Delete the `mpv_stop` command and its `generate_handler` entry, the `/api/downloads/{id}` route and `download_job` handler with the `DownloadManager::snapshot_one` helper only it used, and `iconFor`'s unused `open` parameter. Every command and route referenced by `app/static/app.js` or `src-tauri/src/lib.rs` is kept, and the row and history icons render exactly as before.

## Alternatives considered

**Keep `mpv_stop` as the counterpart of `mpv_play`.** Rejected: the product stops playback by starting a new session or by the user closing mpv, and a stop button would be a feature decision that can re-add the command.

**Also remove the `EmptyFallback` trait.** Investigated and retained: its `if_empty_then` method has production callers in `normalize_item`; the original survey entry was a search miss, not a dead symbol.

## Consequences

The local command and route surface now matches what the WebView actually drives, so future readers audit no phantom callers. A future script or client that wants single-job polling or an explicit stop command can restore each in a small, isolated commit; the API is private to the desktop app.

## Testing

`cargo check`, `cargo test`, and `cargo clippy` pass with the command, route, and helper removed, and `node --check` passes after the parameter removal.

## Related

- [mpv desktop playback decision](../architecture/2026-08-27-mpv-native-playback.md)
