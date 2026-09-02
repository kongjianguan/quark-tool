# Agent Note: downloads ask before drive cleanup

Status: implemented

English | [中文](2026-09-03-cleanup-asks-before-download.zh.md)

## Problem

The backend carried a settings-driven drive-cleanup surface from the pre-Rust tool: `POST /api/settings` persisted `safe_dirs`, `keep_free_gb`, and `auto_clean`, and `download_start` deleted root items without user interaction when `auto_clean` was enabled. No product UI ever called those routes, `auto_clean` defaulted to `false`, and no `data/config.json` existed, so the cleanup chain was unreachable maintenance weight while silent deletion stayed one undocumented settings write away.

## Decision

`download_start` now always computes a space plan (`drive_cleanup_plan` in `src-tauri/src/backend.rs`): root-level drive usage is scanned, and when the free space cannot cover the pending download plus a fixed 1 GiB headroom (`CLEANUP_KEEP_FREE_BYTES`), the response reports `cleanup_required` with the deletion candidates instead of starting the job. The WebView shows a confirm dialog naming each candidate and its size; confirming re-posts the request with `allow_cleanup: true`, which executes the deletions and starts the download, and declining aborts without deleting anything. Folders produced by this tool (`quark-dl-*`) are never candidates.

The settings surface is gone: `GET|POST /api/settings`, `GET /api/config`, `GET /api/drive/capacity|scan|cleanup`, the `Settings` persistence, and the `safe_dirs`/`keep_free_gb`/`auto_clean` configuration no longer exist. `BackendState` stores the data directory instead of the settings file.

## Alternatives considered

**Keep the settings-driven silent auto-clean.** Rejected: it was unreachable from the product, and silent deletion of drive folders should not sit one undocumented settings write away.

**Drop the cleanup chain entirely.** Rejected by product decision: filling the Quark drive on a large download is a real failure mode, and the capability is wanted behind explicit consent.

**Let the dialog call standalone drive routes before starting.** Rejected: the plan must be computed from the download's own size at start time to avoid a check-then-start race, and the standalone routes had no other consumer.

## Consequences

Drive behavior has no configuration file anymore; the headroom and the protected-folder prefix are constants in `src-tauri/src/backend.rs`. Cleanup only ever happens after an informed confirmation, and a declined dialog leaves the drive untouched. The removed routes cannot be probed by other local processes.

## Testing

`cargo check`, `cargo test`, and `cargo clippy` pass. `node --check` covers the WebView flow, and a mocked-browser run verified both dialog branches: confirming re-posts with `allow_cleanup: true`, reports the cleaned count, and opens the downloads view; declining stops after the first request with no deletions.

## Related

- [Embedded Rust backend decision](../architecture/2026-08-28-rust-backend-single-app.md)
- [Architecture reference](../../../../docs/architecture.md)
- [Streaming guide, downloads section](../../../../docs/user/guide/streaming.md)
