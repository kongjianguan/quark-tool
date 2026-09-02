# Agent Note: drop commands and routes without consumers

Status: proposed

English | [中文](2026-09-03-drop-consumer-less-commands-and-routes.zh.md)

## Problem

Four exposed symbols have no production caller:

- `mpv_stop` (`src-tauri/src/lib.rs`): `app/static/app.js` invokes only `backend_url_command`, `mpv_play`, and `mpv_progress`; `MpvManager::stop` stays because `play` and `Drop` call it internally.
- `GET /api/downloads/{id}` (`download_job` in `src-tauri/src/backend.rs`): the frontend polls `GET /api/downloads` and cancels through `POST /api/downloads/cancel`.
- `EmptyFallback` (`src-tauri/src/backend.rs`): a trait plus a `String` impl with zero call sites, left over from the deleted Python service's item normalization.
- `iconFor`'s `open` parameter (`app/static/app.js`): both call sites pass a single argument; the second value was only used by the directory-tree renderer removed with the tree pane.

## Proposal

Delete the `mpv_stop` command and its `generate_handler` entry, the `/api/downloads/{id}` route and `download_job` handler, the `EmptyFallback` trait, and `iconFor`'s unused `open` parameter. Keep every command and route referenced by `app/static/app.js` or `src-tauri/src/lib.rs`.

## Alternatives considered

**Keep `mpv_stop` as the counterpart of `mpv_play`.** Rejected because the product stops playback by starting a new session or by the user closing mpv, and a stop button would be a feature decision that can re-add the command. The unused route and trait only widen the surface that future readers must audit for callers that do not exist.

## Acceptance criteria

- `cargo check`, `cargo test`, and `cargo clippy` pass with the command, route, and trait removed.
- `app/static/app.js` keeps rendering identically after the parameter removal; the row and history icons are unchanged.

## Risks

A future script or client could want single-job polling or an explicit stop command. Each is a small, isolated commit to restore, and the local API is private to the desktop app.

## Related

- [mpv desktop playback decision](../../implemented/architecture/2026-08-27-mpv-native-playback.md)
