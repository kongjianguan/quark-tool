# Quark Flow desktop shell

Tauri 2 桌面壳负责启动本地 FastAPI 服务，并把当前分享中的媒体文件交给本机 mpv。前端仍复用仓库根目录的 `app/static/`，不引入第二套 UI。

## 本地开发

前置条件：Rust、Node.js、pnpm、Python 依赖和 mpv。

```sh
pnpm install
pnpm tauri dev
```

启动时 Rust 会优先复用 `127.0.0.1:8321` 上已有的服务；端口空闲时使用仓库 `.venv` 启动 `uvicorn app.main:app`。FastAPI 会直接读取仓库 `data/cookies.json` 中的已有会话，Cookie 不复制到 Tauri WebView 或 mpv；会话有效时前端跳过扫码，失效后才需要重新登录。可用 `QUARK_TOOL_ROOT` 指定仓库路径，用 `QUARK_MPV_PATH` 指定 mpv 可执行文件。

## 播放边界

Rust 只接受当前分享文件的 `fid`，并把本地 `/api/share/stream/{fid}` URL 作为 mpv 输入。视频同目录中与主文件同名或带语言后缀的 `.ass`、`.ssa`、`.srt`、`.vtt` 会作为外部字幕传给 mpv；不做转码，也不把 Quark Cookie 或签名 URL 交给 mpv。

## 当前限制

当前配置用于本地开发，`bundle.active` 保持关闭。安装包还需要把 Python FastAPI 服务和 mpv 按目标平台制作成 sidecar，并补充各平台的签名、升级和资源路径处理。
