# Agent Note: drop the drive-cleanup and settings surface

Status: proposed

English | [中文](2026-09-03-drop-drive-cleanup-and-settings-surface.zh.md)

## Problem

The backend ships a drive-cleanup and settings surface that no product code consumes. `src-tauri/src/backend.rs` registers `GET /api/config`, `GET|POST /api/settings`, `GET /api/drive/capacity`, `GET /api/drive/scan`, and `POST /api/drive/cleanup`, while `app/static/app.js` contains no call to any of them. The only production reader of the settings chain is the auto-clean branch in `download_start`, and that branch is unreachable: `Settings::default` sets `auto_clean` to `false`, `POST /api/settings` is the only writer, no `data/config.json` exists on the development machine, and no test exercises these routes. The only documentation mention is the backend ownership sentence in `docs/architecture.md`. The surface mirrors the deleted Python service and its pre-Rust cleanup UI.

The removable chain is `Settings`, `SettingsRequest`, `CleanupRequest`, `load_settings`, `save_settings`, the `settings_file` field on `BackendState`, the `config`, `settings_get`, `settings_post`, `drive_capacity`, `drive_scan`, and `drive_cleanup` handlers, `folder_size`, `drive_scan_value`, `QuarkClient::capacity`, and the auto-clean branch in `download_start`. `QuarkClient::list_files` must stay: `save_share_item` uses it to locate the saved fallback copy.

## Proposal

Delete the routes, handlers, types, settings persistence, the auto-clean branch in `download_start`, `folder_size`, `drive_scan_value`, and `QuarkClient::capacity`; update the backend ownership sentence in `docs/architecture.md` and `docs/architecture.zh.md`, plus the preserved-behavior sentence in [the embedded backend decision](../../implemented/architecture/2026-08-28-rust-backend-single-app.md). Downloads keep their current behavior: job submission, progress, and cancellation are untouched.

## Alternatives considered

**Keep the surface for a future auto-clean UI.** Rejected for now because a large download can fill the Quark drive, but keeping the backend side does not deliver that value today: the reachability gap means the scan, plan, and execute logic plus its request shapes get maintained with no product feedback. A future free-space view can restore the chain from history or rebuild it against an actual UI design.

## Acceptance criteria

- `cargo check`, `cargo test`, and `cargo clippy` pass after the removal, with no dangling references to the deleted types or handlers.
- Every route referenced by `app/static/app.js` or `src-tauri/src/lib.rs` still resolves; only the six consumer-less routes disappear.
- `docs/architecture.md` and `docs/architecture.zh.md` no longer list drive cleanup or settings as backend responsibilities.

## Risks

Removing a working capability is a product decision rather than a mechanical cleanup. A future auto-clean feature must be designed against real UI requirements instead of inheriting this chain, and a `data/config.json` written before the removal would simply be ignored.

## Related

- [Embedded Rust backend decision](../../implemented/architecture/2026-08-28-rust-backend-single-app.md)
- [Architecture reference](../../../../docs/architecture.md)
