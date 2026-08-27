# Quark Flow architecture

English | [中文](architecture.zh.md)

Quark Flow is a local, single-user web application for browsing a Quark share and opening selected files as browser-playable streams. The browser talks only to the local FastAPI service; Quark credentials and signed URLs remain server-side.

## Runtime composition

`app/main.py` owns the HTTP surface and the current share context. `app/quark.py` owns Quark login, share listing, signed download URL acquisition, personal-drive fallback, and Cookie refresh. [`app/streaming.py`](subsystems/streaming.md) turns a share file into a seekable HTTP response. `app/downloads.py` owns ordinary background downloads. `app/static/` contains the file-manager UI.

The current share context stores `pwd_id`, `passcode`, `stoken`, and metadata for files that have been listed. A stream request must reference a file already present in that context; this prevents arbitrary file IDs from being used through the local endpoint.

## Browser playback path

1. The browser opens a share and receives the first directory listing.
2. Directory navigation adds file metadata to the in-memory context.
3. Clicking a file opens `/api/share/stream/{fid}` in a new browser tab; clicking a directory navigates the manager in the current tab.
4. The file manager sorts directories before files by name and lets the user toggle ascending or descending order; search and selection use the same order.
5. Chrome sends `HEAD` and single-byte-range `GET` requests in the new tab.
6. `StreamManager` obtains a fresh Quark signed URL with the current Cookie snapshot and forwards the requested bytes.
7. A `401`/`403` from the upstream causes a Cookie refresh and one new signed URL attempt. A share size-limit response uses the existing temporary personal-drive fallback.
8. The response exposes `Accept-Ranges`, `Content-Length`, `Content-Range`, `Content-Type`, and an inline disposition. Quark credentials never enter the response headers.

## Extension points

- Add persistent share sessions when multiple browser tabs or multiple users need independent shares. The current context is intentionally process-local.
- Add a disk LRU cache in `app/streaming.py` when repeated seeks or multiple viewers make upstream traffic expensive. The current implementation is a relay, not a full-file cache.
- Add a transcoding worker around `ffmpeg` when Chrome cannot decode a source container or codec such as MKV/H.265. The Range proxy does not change browser codec support.
- Add a WebDAV or Dokan/WinFsp adapter only after HTTP playback is stable. A drive mount has stricter metadata and random-access behavior than the browser path.

## Boundary and failure rules

Quark `stoken` and `share_fid_token` are share-scoped metadata, while `__puus` is a short-lived download-session Cookie. A signed URL is bound to the Cookie snapshot used to obtain it. The proxy therefore refreshes the session before re-signing rather than reusing a URL after an upstream authorization failure.

Some Quark/OSS responses may return a larger upstream range than the browser requested. `StreamManager` uses `Content-Range` and a bounded iterator to expose only the requested bytes; it refuses ambiguous upstream offsets instead of returning corrupted media data. Because the local service keeps one current share context, an already-open stream tab should finish before a different share replaces that context.
