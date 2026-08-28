# Agent Note: mpv-native desktop playback

Status: implemented

English | [中文](2026-08-27-mpv-native-playback.zh.md)

## Problem

The browser path can transport Quark media bytes, but browser playback is not the desired product surface. The application needs standard handling for containers, codecs, embedded subtitles, and ASS/SRT/VTT rendering without adding a custom subtitle renderer or an unnecessary transcoding pipeline.

## Decision

Quark Flow uses a Tauri 2 desktop shell with Rust commands and a local FastAPI service. The file manager remains the existing static HTML/CSS/JavaScript surface inside the Tauri WebView. A media-file click invokes `mpv_play`; Rust starts one local mpv process with the local `/api/share/stream/{fid}` URL and replaces the previous process. Matching subtitle files from the current directory are passed as `--sub-file` URLs. mpv handles demuxing, decoding, playback controls, and subtitle rendering; the current path does not transcode.

The shared `app/static/index.html` entrypoint references its CSS and JavaScript with relative URLs, so the same asset tree loads through Tauri's asset protocol and the FastAPI development server.

Rust gives each mpv session a private local IPC socket and exposes a progress command to the WebView. The frontend persists the current file's position and duration through the local history API, and resumes a matching entry with mpv's `--start` option. History is capped at 100 `(pwd_id, fid)` entries and does not contain Cookies, passcodes, or signed URLs.

The Rust shell starts the FastAPI service on `127.0.0.1:8321` when the port is unused, and reuses an already-running service otherwise. It reports a child-process exit immediately and includes the selected Python path and project root in startup errors; development output is inherited by the Tauri process. The frontend receives that local base URL through the `backend_url_command` command, waits for the local root endpoint before sending API requests, and falls back to the fixed local address when the command bridge is unavailable, so startup clicks cannot target the Tauri document origin; a failed startup can be retried. The backend allows only `tauri.localhost`, `localhost`, and `127.0.0.1` origins, including their local development ports, for this WebView-to-local-service request. The streaming proxy uses bounded concurrent Range fetches for large mpv requests, retries transient upstream failures, cancels stale same-file windows, and uses `QUARK_STREAM_CHUNK_BYTES`, `QUARK_STREAM_WORKERS`, and `QUARK_STREAM_RETRIES` to control the upstream fan-out.

The Rust command accepts file identifiers rather than arbitrary URLs. It validates identifiers before building local stream URLs, resolves mpv from `QUARK_MPV_PATH`, the executable directory, or the standard macOS Homebrew paths, and keeps process arguments out of a shell.

## Alternatives considered

**Keep Chrome as the product player.** Rejected as the default because the product now wants mpv's established media and subtitle behavior. The HTTP proxy remains useful as mpv's input boundary and for future clients.

**Render mpv frames and re-encode them for a browser.** Rejected because it adds per-session decoding, subtitle burn-in, encoding, latency, and seek complexity without providing a benefit when mpv can own the playback window directly.

**Embed libmpv into the Tauri WebView.** Deferred because it requires platform-specific native surface integration. A separate mpv window gives the same decoder and subtitle behavior with a smaller first implementation.

## Consequences

The desktop app needs Rust, a Python runtime with the existing dependencies, and mpv during local development. The current Tauri configuration is a development shell; a distributable app still needs platform-specific Python and mpv sidecars, resource lookup, signing, and installer testing. The FastAPI service remains Python and keeps Quark credentials server-side.

Only video, audio, and image rows invoke mpv. Text and unknown files are not opened in a browser fallback. Subtitle auto-attachment is intentionally limited to `.ass`, `.ssa`, `.srt`, and `.vtt` files visible in the current directory whose basename matches the media basename or a basename prefix.

## Testing

`cargo check --manifest-path src-tauri/Cargo.toml` and the Rust unit tests pass on the local macOS host. `mpv` is present at `/opt/homebrew/bin/mpv` and reports version `0.41.0`. `tests/test_streaming.py` verifies ordered parallel Range reassembly, transient retries, stale-window cancellation, and serial fallbacks; `tests/test_history.py` verifies scoped deduplication, numeric bounds, corrupt-entry handling, and clearing. The existing JavaScript, Python, documentation, and diff checks remain required after frontend or backend changes.

## Related

- [Architecture reference](../../../../docs/architecture.md)
- [Streaming subsystem reference](../../../../docs/subsystems/streaming.md)
- [mpv playback guide](../../../../docs/user/guide/streaming.md)
- [Browser playback decision](2026-08-27-streaming-proxy-and-miuix-file-manager.md)
