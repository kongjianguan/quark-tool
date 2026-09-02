# Agent Note: 删除无消费者的命令与路由

Status: proposed

[English](2026-09-03-drop-consumer-less-commands-and-routes.md) | 中文

## Problem

四个对外暴露的符号没有生产调用者：

- `mpv_stop`（`src-tauri/src/lib.rs`）：`app/static/app.js` 只调用 `backend_url_command`、`mpv_play` 和 `mpv_progress`；`MpvManager::stop` 需要保留，因为 `play` 和 `Drop` 在内部调用它。
- `GET /api/downloads/{id}`（`src-tauri/src/backend.rs` 的 `download_job`）：前端轮询 `GET /api/downloads`，并通过 `POST /api/downloads/cancel` 取消任务。
- `EmptyFallback`（`src-tauri/src/backend.rs`）：一个 trait 加一个 `String` impl，零调用点，是已删除 Python service 条目归一化逻辑的遗留物。
- `iconFor` 的 `open` 参数（`app/static/app.js`）：两个调用点都只传一个参数；该参数只有已随目录树面板删除的树渲染器使用过。

## Proposal

删除 `mpv_stop` 命令及其 `generate_handler` 条目、`/api/downloads/{id}` 路由与 `download_job` 处理器、`EmptyFallback` trait，以及 `iconFor` 未使用的 `open` 参数。`app/static/app.js` 或 `src-tauri/src/lib.rs` 引用的命令和路由全部保留。

## Alternatives considered

**保留 `mpv_stop` 作为 `mpv_play` 的配对命令。** 不采纳：产品的停止方式是启动新会话或由用户关闭 mpv；未来的停止按钮属于功能决策，届时可以重新加回命令。无用的路由和 trait 只会扩大表面，让后续读者持续审计并不存在的调用者。

## Acceptance criteria

- 删除命令、路由和 trait 后 `cargo check`、`cargo test` 和 `cargo clippy` 通过。
- `app/static/app.js` 移除参数后渲染结果不变；文件行与历史图标保持原样。

## Risks

未来脚本或其他客户端可能需要单任务轮询或显式停止命令。每一项都是一个小而独立的提交即可恢复的内容，且本地 API 仅面向桌面应用自身。

## Related

- [mpv 桌面播放决策](../../implemented/architecture/2026-08-27-mpv-native-playback.zh.md)
