# Quark Flow architecture

English | [中文](architecture.zh.md)

Quark Flow is a local, single-user desktop application for browsing a Quark share and handing selected media files to mpv. The Tauri WebView talks only to the local Rust HTTP service; Quark credentials and signed URLs remain server-side.

## Runtime composition

[`src-tauri/src/backend.rs`](../src-tauri/src/backend.rs) owns the Axum HTTP surface, Quark client, current share context, Range streaming, background downloads, drive cleanup, settings, and local watch-history store. `app/static/` contains the file-manager UI, and `src-tauri/src/lib.rs` contains the Tauri desktop shell and mpv process manager. The Python service under `app/` remains only as migration-era compatibility code and is not started by the desktop app.

The current share context stores `pwd_id`, `passcode`, `stoken`, and metadata for files that have been listed. A stream request must reference a file already present in that context; this prevents arbitrary file IDs from being used through the local endpoint.

## mpv playback path

1. The Tauri WebView opens a share and receives the first directory listing.
2. Directory navigation adds file metadata to the in-memory context.
3. Clicking a media file invokes the Rust `mpv_play` command; clicking a directory navigates the manager in the current window.
4. The file manager sorts directories before files; clicking a column header (name, size, modification date, last watch time) sorts by that column and clicking it again flips the direction, with name order breaking ties. Search and selection use the same order. Each row shows name, size, modification date, and the last watch time for the current share item; an unwatched item displays `-`.
5. Rust starts one local mpv process with the local `/api/share/stream/{fid}` URL. Matching `.ass`, `.ssa`, `.srt`, and `.vtt` files in the current directory are passed as external subtitle URLs.
6. mpv sends `HEAD` and single-byte-range `GET` requests to the local proxy and renders embedded or external subtitles itself.
7. The Rust backend obtains a fresh Quark signed URL with the current Cookie snapshot. Large requested ranges are split into bounded concurrent upstream ranges, retried on transient failures, and reassembled in order before being forwarded to mpv; small ranges use one upstream request.
8. A `401`/`403` from the upstream causes a Cookie refresh and one new signed URL attempt. A share size-limit response uses the existing temporary personal-drive fallback.
9. The response exposes `Accept-Ranges`, `Content-Range`, `Content-Type`, and an inline disposition; streamed `206` responses omit `Content-Length` so a seek-cancelled stream never contradicts a declared length. `HEAD` probes with a one-byte range and reports the upstream-declared total, falling back to the listed file size. Quark credentials never enter the response headers.
10. Rust gives mpv a private local IPC socket. The WebView polls `time-pos` and `duration`, writes bounded metadata to `data/watch_history.json`, and passes the saved position back as `--start` when the user resumes a matching share item.

## Extension points

- Add persistent share sessions when multiple desktop playback sessions or multiple users need independent shares. The current context is intentionally process-local.
- Add a disk LRU cache in `src-tauri/src/backend.rs` when repeated seeks or multiple viewers make upstream traffic expensive. The current implementation is a relay, not a full-file cache.
- Add a transcoding worker only if a future playback target cannot decode a source container or codec. The current mpv path does not transcode.
- Add a WebDAV or Dokan/WinFsp adapter only after HTTP playback is stable. A drive mount has stricter metadata and random-access behavior than the browser path.

## Boundary and failure rules

Quark `stoken` and `share_fid_token` are share-scoped metadata, while `__puus` is a short-lived download-session Cookie. A signed URL is bound to the Cookie snapshot used to obtain it. The proxy therefore refreshes the session before re-signing rather than reusing a URL after an upstream authorization failure.

Some Quark/OSS responses may return a larger upstream range than mpv requested. The Rust backend uses `Content-Range` and bounded response bodies to expose only the requested bytes; it refuses ambiguous upstream offsets instead of returning corrupted media data. Because the local service keeps one current share context, an active mpv session should finish before a different share replaces that context.

Watch history stores only file metadata, share ID, folder path, position, duration, and a local update timestamp. It does not store the login Cookie, share passcode, or signed URL; entries are keyed by `(pwd_id, fid)` and capped at 100 records.
