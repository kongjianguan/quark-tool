# Agent Note: embedded Rust backend and single-app packaging

Status: implemented

English | [中文](2026-08-28-rust-backend-single-app.zh.md)

## Problem

The desktop product should start as one application instead of launching a Python FastAPI sidecar. The backend still needs to keep Quark credentials private, expose seekable local HTTP streams for external mpv, and preserve login, share browsing, history, downloads, and consent-based drive cleanup behavior.

## Decision

The Tauri 2 process embeds an Axum HTTP server in `src-tauri/src/backend.rs`. Its JSON routes retain the existing frontend contract, while `reqwest` owns Quark API calls, Cookie persistence, signed URL acquisition, login refresh, share listing, download fallback, and Range streaming. `src-tauri/src/lib.rs` owns the server lifecycle and starts it on `127.0.0.1:8321`; it rejects an occupied port unless `/api/runtime` identifies the Rust backend. Development uses `QUARK_TOOL_ROOT` to keep `data/cookies.json` and other state in the repository; packaged builds use the platform app-data directory.

The application bundle is enabled through Tauri, but mpv remains an external executable. The Rust command passes only local `/api/share/stream/{fid}` URLs and subtitle URLs to mpv; Cookie headers and Quark signed URLs remain inside the backend. `./run.sh` delegates to `pnpm tauri dev`. The migration-era Python service and its tests were removed once the Rust path reached behavioral parity; the repository has no Python runtime.

The Rust stream keeps the existing 128 KiB part and 64-worker defaults, validates upstream `206` responses, retries transient failures, refreshes `__puus` after authorization failures, and uses temporary personal-drive storage when Quark rejects a share download for size. Temporary fallback files are deleted when their local stream is dropped or completed.

## Alternatives considered

**Keep FastAPI as a Tauri-launched sidecar.** Rejected because every installation would need a Python runtime and dependency environment, and the product would still have two independently managed processes.

**Move all backend operations into Tauri commands without a local HTTP server.** Rejected because mpv needs a standard seekable HTTP source; a local Range endpoint keeps the decoder boundary simple and leaves room for other compatible clients.

**Bundle mpv with the application.** Rejected for the current release because mpv is already installed on the target machines and its licensing, platform binaries, updates, and signing would expand the package surface. The app reports a clear missing-executable error and supports `QUARK_MPV_PATH`.

## Consequences

The shipped desktop path has one application process and no Python runtime prerequisite. Rust dependencies increase the native binary size and require platform-specific release builds. The local HTTP port remains part of the process contract, so an unrelated service on 8321 blocks startup instead of being silently reused. The migration-era Python service has been removed together with its tests and `requirements.txt`.

## Testing

`cargo check` and `cargo test` cover the Rust compilation and server startup smoke path. The release binary is built with `cargo build --release`; the running backend reports `{"backend":"rust"}` from `/api/runtime`. Existing JavaScript, documentation, and diff checks remain required.

## Related

- [Architecture reference](../../../../docs/architecture.md)
- [Streaming subsystem reference](../../../../docs/subsystems/streaming.md)
- [mpv desktop playback decision](2026-08-27-mpv-native-playback.md)
- [Browser streaming decision](2026-08-27-streaming-proxy-and-miuix-file-manager.md)
