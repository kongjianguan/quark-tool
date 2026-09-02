# Agent Note: 删除网盘清理与设置表面

Status: proposed

[English](2026-09-03-drop-drive-cleanup-and-settings-surface.md) | 中文

## Problem

backend 提供了一套没有任何产品代码消费的网盘清理与设置表面。`src-tauri/src/backend.rs` 注册了 `GET /api/config`、`GET|POST /api/settings`、`GET /api/drive/capacity`、`GET /api/drive/scan` 和 `POST /api/drive/cleanup`，而 `app/static/app.js` 对它们没有任何调用。settings 链路唯一的生产读取点是 `download_start` 里的 auto-clean 分支，且该分支不可达：`Settings::default` 将 `auto_clean` 置为 `false`，`POST /api/settings` 是唯一写入者，开发机上不存在 `data/config.json`，也没有测试覆盖这些路由。唯一的文档提及是 `docs/architecture.md` 里 backend 职责清单的一句话。该表面复刻自已删除的 Python service 及其更早的清理界面。

可删除的链条是 `Settings`、`SettingsRequest`、`CleanupRequest`、`load_settings`、`save_settings`、`BackendState` 上的 `settings_file` 字段、`config`、`settings_get`、`settings_post`、`drive_capacity`、`drive_scan`、`drive_cleanup` 处理器、`folder_size`、`drive_scan_value`、`QuarkClient::capacity`，以及 `download_start` 的 auto-clean 分支。`QuarkClient::list_files` 必须保留：`save_share_item` 用它定位已保存的兜底副本。

## Proposal

删除上述路由、处理器、类型、settings 持久化、`download_start` 的 auto-clean 分支、`folder_size`、`drive_scan_value` 和 `QuarkClient::capacity`；同步更新 `docs/architecture.md` 与 `docs/architecture.zh.md` 中 backend 职责一句话，以及[嵌入式 backend 决策](../../implemented/architecture/2026-08-28-rust-backend-single-app.zh.md)里保留行为清单的表述。下载路径行为不变：任务提交、进度与取消均不受影响。

## Alternatives considered

**保留这套表面给未来的 auto-clean 界面。** 暂不采纳：大文件下载确实可能填满夸克网盘，但保留 backend 侧在今天并不产生价值，可达性缺口意味着 scan/plan/execute 逻辑及其请求形态在没有产品反馈的情况下持续被维护。未来的空间管理界面可以从历史恢复这条链，或按真实设计重建。

## Acceptance criteria

- 删除后 `cargo check`、`cargo test` 和 `cargo clippy` 通过，且没有指向已删类型或处理器的悬挂引用。
- `app/static/app.js` 和 `src-tauri/src/lib.rs` 引用的每一条路由仍然存在；消失的只有六条无消费者路由。
- `docs/architecture.md` 与 `docs/architecture.zh.md` 不再把网盘清理和设置列为 backend 职责。

## Risks

删除一个可用能力是产品决策而非机械清理。未来的 auto-clean 功能需要按真实 UI 需求设计而不是继承这条链；删除前写入的 `data/config.json` 会被直接忽略。

## Related

- [嵌入式 Rust backend 决策](../../implemented/architecture/2026-08-28-rust-backend-single-app.zh.md)
- [架构参考](../../../../docs/architecture.zh.md)
