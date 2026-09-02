# Agent Note: 下载前清理需用户确认

Status: implemented

[English](2026-09-03-cleanup-asks-before-download.md) | 中文

## Problem

backend 携带了来自 Rust 之前工具的 settings 驱动清理表面：`POST /api/settings` 持久化 `safe_dirs`、`keep_free_gb` 和 `auto_clean`，`download_start` 在 `auto_clean` 开启时无需用户交互即可删除根目录项目。没有任何产品界面调用过这些路由，`auto_clean` 默认 `false`，开发机也不存在 `data/config.json`，这条清理链成了不可达的维护负担，而静默删除距离一次未声明的 settings 写入只有一步。

## Decision

`download_start` 现在总是计算空间计划（`src-tauri/src/backend.rs` 的 `drive_cleanup_plan`）：扫描根目录占用，当剩余空间无法覆盖待下载大小加上固定的 1 GiB 余量（`CLEANUP_KEEP_FREE_BYTES`）时，响应返回 `cleanup_required` 和删除候选清单，而不启动任务。WebView 弹出确认对话框，逐项列出候选及其大小；确认后携带 `allow_cleanup: true` 重新提交，执行删除并开始下载；拒绝则中止且不删除任何文件。本工具自己产生的目录（`quark-dl-*`）永远不会成为候选。

settings 表面已删除：`GET|POST /api/settings`、`GET /api/config`、`GET /api/drive/capacity|scan|cleanup`、`Settings` 持久化以及 `safe_dirs`/`keep_free_gb`/`auto_clean` 配置不复存在。`BackendState` 保存数据目录而不是 settings 文件。

## Alternatives considered

**保留 settings 驱动的静默 auto-clean。** 不采纳：产品不可达，且对网盘目录的静默删除不应停留在一次未声明的 settings 写入之外。

**整体删除清理链。** 产品决策否决：大文件下载填满夸克网盘是真实故障模式，该能力需要在显式同意下保留。

**让对话框先调用独立的 drive 路由再启动。** 不采纳：空间计划必须在启动时按下载自身的大小计算，避免“先检查后启动”的竞态，且独立路由没有其他消费者。

## Consequences

网盘行为不再有配置文件；余量和受保护目录前缀是 `src-tauri/src/backend.rs` 中的常量。清理只会在知情确认后发生，拒绝对话框时网盘保持原样。被删除的路由也无法被其他本地进程探测。

## Testing

`cargo check`、`cargo test` 和 `cargo clippy` 通过。`node --check` 覆盖 WebView 流程，mock 浏览器运行验证了弹窗两个分支：确认后携带 `allow_cleanup: true` 重新提交、上报清理数量并进入下载视图；拒绝后只有第一次请求，无任何删除。

## Related

- [嵌入式 Rust backend 决策](../architecture/2026-08-28-rust-backend-single-app.zh.md)
- [架构参考](../../../../docs/architecture.zh.md)
- [流媒体指南，下载章节](../../../../docs/user/guide/streaming.zh.md)
