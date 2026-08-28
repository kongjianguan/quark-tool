# Agent Note: browser streaming proxy and Miuix file manager

Status: implemented

English | [中文](2026-08-27-streaming-proxy-and-miuix-file-manager.zh.md)

## Problem

The tool needs to browse a hierarchical Quark share and play media in Chrome without exposing Quark credentials or requiring a complete local download. Quark download URLs are temporary and the download-session Cookie used to sign them matters to the upstream request.

## Decision

The application keeps the existing local FastAPI service and exposes `/api/share/stream/{fid}` as a local HTTP Range proxy. The server stores the current share metadata, obtains signed URLs with `QuarkClient`, refreshes `__puus` and the share token when necessary, and keeps the Cookie snapshot server-side. The proxy emits `HEAD`, `206`, `Content-Range`, and `Accept-Ranges` responses for mpv and other compatible clients; GET streams use chunked transfer so an upstream disconnect can end without a protocol-length error, while `HEAD` reports the exact `Content-Length`. Large client ranges use bounded concurrent upstream ranges, ordered reassembly, transient-part retries, and cancellation when a newer request for the same file arrives. The default playback window uses `128 KiB` parts and up to `64` workers; the chunk, worker, and retry defaults are configurable with `QUARK_STREAM_CHUNK_BYTES`, `QUARK_STREAM_WORKERS`, and `QUARK_STREAM_RETRIES`.

The file-manager UI remains a Miuix-inspired full-width static HTML/CSS/JavaScript surface. The directory tree and embedded player cards are intentionally omitted to give the filename column the available width. Directories are sorted before files by name, and the “名称排序” control toggles ascending or descending order for the current view, search results, and selection. In the Tauri desktop shell, clicking a directory navigates in the current window and clicking a media file invokes the Rust mpv session; the browser-only debug page does not open a media tab. Every visible file field has independent hover feedback, and long names retain a native full-name tooltip. The visual system uses MiSans-first typography, restrained surfaces, orange action color, rounded cards, light/dark themes, keyboard focus states, and reduced-motion support. No runtime UI framework is required for the current single-page surface.

The manager also renders a compact watch-history strip backed by the local `/api/history` endpoints. Each entry is keyed by share and file ID, shows the position/duration progress bar, and can resume a matching open share through mpv; history metadata is capped at 100 entries and excludes credentials.

## Alternatives considered

**Direct Quark URL in the `<video>` element.** Rejected because the signed URL and its Cookie snapshot are short-lived credentials that would be exposed to the browser and would not provide a reliable refresh boundary.

**WebDAV or a virtual drive as the first implementation.** Rejected for the initial playback path because WebDAV and filesystem adapters add metadata and random-access behavior before the browser Range contract has been validated. They remain an extension after HTTP playback is stable.

**Immediate Rust rewrite.** Rejected for this increment because the existing Python client already owns login, share listing, and URL signing. Rust remains a suitable later proxy implementation if concurrent viewers or sustained throughput justify the migration.

## Consequences

mpv can play or seek files without first downloading the complete file. The proxy can fall back to a temporary personal-drive copy when Quark rejects direct share downloads for size reasons, which consumes temporary Quark storage and may add startup latency. The current share context and temporary-folder state are process-local and intended for one local user.

The file-manager UI currently loads directory metadata as the user navigates with rows and breadcrumbs; it does not persist a full share index. Watch history persists only bounded playback metadata in `data/watch_history.json`, while the share tree and current share token remain process-local. Desktop playback delegates container, codec, and subtitle handling to mpv without a transcoding layer.

## Testing

The stream endpoint is verified with a logged-in share context, a `HEAD` request, and a `Range: bytes=...` request that returns an exact-length `206` body and `Content-Range`. `tests/test_streaming.py` covers ordered parallel reassembly, non-Range fallback, small ranges, nonzero offsets, transient retries, cancellation of a stale same-file window, and the first-request authentication refresh. The file manager is checked for the absence of the tree/player cards, the mpv desktop action, the name-sort toggle with directory-first ordering, and the history persistence tests. JavaScript syntax is checked with `node --check`, and Python modules are parsed with `ast.parse`.

## Related

- [Architecture reference](../../../../docs/architecture.md)
- [Streaming subsystem reference](../../../../docs/subsystems/streaming.md)
- [Browser playback guide](../../../../docs/user/guide/streaming.md)
- [mpv desktop playback decision](2026-08-27-mpv-native-playback.md)
