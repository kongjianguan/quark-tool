# Quark Flow architecture

English | [中文](architecture.zh.md)

Quark Flow is a local, single-user desktop application for browsing a Quark share and handing selected media files to mpv. The Tauri WebView talks only to the local FastAPI service; Quark credentials and signed URLs remain server-side.

## Runtime composition

`app/main.py` owns the HTTP surface, the current share context, and the local watch-history store. `app/quark.py` owns Quark login, share listing, signed download URL acquisition, personal-drive fallback, and Cookie refresh. [`app/streaming.py`](subsystems/streaming.md) turns a share file into a seekable HTTP response. `app/downloads.py` owns ordinary background downloads. `app/static/` contains the file-manager UI, and `src-tauri/` contains the Rust desktop shell.

The current share context stores `pwd_id`, `passcode`, `stoken`, and metadata for files that have been listed. A stream request must reference a file already present in that context; this prevents arbitrary file IDs from being used through the local endpoint.

## mpv playback path

1. The Tauri WebView opens a share and receives the first directory listing.
2. Directory navigation adds file metadata to the in-memory context.
3. Clicking a media file invokes the Rust `mpv_play` command; clicking a directory navigates the manager in the current window.
4. The file manager sorts directories before files by name and lets the user toggle ascending or descending order; search and selection use the same order.
5. Rust starts one local mpv process with the local `/api/share/stream/{fid}` URL. Matching `.ass`, `.ssa`, `.srt`, and `.vtt` files in the current directory are passed as external subtitle URLs.
6. mpv sends `HEAD` and single-byte-range `GET` requests to the local proxy and renders embedded or external subtitles itself.
7. `StreamManager` obtains a fresh Quark signed URL with the current Cookie snapshot. Large requested ranges are split into bounded concurrent upstream ranges, retried on transient failures, and reassembled in order before being forwarded to mpv; small ranges use one upstream request. A newer request for the same file cancels the older parallel window.
8. A `401`/`403` from the upstream causes a Cookie refresh and one new signed URL attempt. A share size-limit response uses the existing temporary personal-drive fallback.
9. The response exposes `Accept-Ranges`, `Content-Range`, `Content-Type`, and an inline disposition; `HEAD` also exposes the exact `Content-Length`, while GET uses chunked transfer. Quark credentials never enter the response headers.
10. Rust gives mpv a private local IPC socket. The WebView polls `time-pos` and `duration`, writes bounded metadata to `data/watch_history.json`, and passes the saved position back as `--start` when the user resumes a matching share item.

## Extension points

- Add persistent share sessions when multiple desktop playback sessions or multiple users need independent shares. The current context is intentionally process-local.
- Add a disk LRU cache in `app/streaming.py` when repeated seeks or multiple viewers make upstream traffic expensive. The current implementation is a relay, not a full-file cache.
- Add a transcoding worker only if a future playback target cannot decode a source container or codec. The current mpv path does not transcode.
- Add a WebDAV or Dokan/WinFsp adapter only after HTTP playback is stable. A drive mount has stricter metadata and random-access behavior than the browser path.

## Boundary and failure rules

Quark `stoken` and `share_fid_token` are share-scoped metadata, while `__puus` is a short-lived download-session Cookie. A signed URL is bound to the Cookie snapshot used to obtain it. The proxy therefore refreshes the session before re-signing rather than reusing a URL after an upstream authorization failure.

Some Quark/OSS responses may return a larger upstream range than mpv requested. `StreamManager` uses `Content-Range` and a bounded iterator to expose only the requested bytes; it refuses ambiguous upstream offsets instead of returning corrupted media data. Because the local service keeps one current share context, an active mpv session should finish before a different share replaces that context.

Watch history stores only file metadata, share ID, folder path, position, duration, and a local update timestamp. It does not store the login Cookie, share passcode, or signed URL; entries are keyed by `(pwd_id, fid)` and capped at 100 records.
