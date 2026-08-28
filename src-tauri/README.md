# Quark Flow desktop shell

Tauri 2 桌面壳内嵌 Rust/Axum HTTP backend，并把当前分享中的媒体文件交给系统安装的 mpv。前端仍复用仓库根目录的 `app/static/`，不引入第二套 UI。

## 本地开发

前置条件：Rust、Node.js、pnpm 和 mpv。桌面应用不需要 Python 运行时。

```sh
pnpm install
pnpm tauri dev
```

`./run.sh` 是上面命令的快捷入口。Rust backend 在 `127.0.0.1:8321` 提供与现有前端兼容的接口，读取开发环境中的 `data/cookies.json`。打包应用默认将数据保存到系统 app data 目录；开发时可用 `QUARK_TOOL_ROOT` 指定仓库根目录。Cookie 不复制到 Tauri WebView 或 mpv。可用 `QUARK_MPV_PATH` 指定 mpv 可执行文件。

## 播放边界

Rust 只接受当前分享文件的 `fid`，并把本地 `/api/share/stream/{fid}` URL 作为 mpv 输入。视频同目录中与主文件同名或带语言后缀的 `.ass`、`.ssa`、`.srt`、`.vtt` 会作为外部字幕传给 mpv；不做转码，也不把 Quark Cookie 或签名 URL 交给 mpv。

## 构建与打包

```sh
pnpm tauri build
```

`bundle.active` 已启用，当前目标是 macOS `.app`。应用图标使用仓库内的 PNG 资源。mpv 是外部依赖，不会被复制进安装包；用户需要自行安装 mpv，并保证它在 `PATH`、标准 Homebrew 路径或 `QUARK_MPV_PATH` 中可找到。Rust backend、登录会话、分享上下文、观看历史和下载任务均由单个桌面进程管理。

## 兼容代码

`app/` 中的 Python HTTP 服务和 `requirements.txt` 暂时保留，用于迁移期间的行为对照与 Python 测试；桌面应用启动、登录、分享、流媒体、历史和下载路径不再启动或依赖 FastAPI。
