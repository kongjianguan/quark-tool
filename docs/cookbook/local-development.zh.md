# 本地开发与验证

[English](local-development.md) | 中文

## 启动

```sh
cd /Users/he/workspace/git_repo/quark-tool
./run.sh
# 依赖安装完成后按 Ctrl-C 停止服务。
npm install
npm run tauri dev
```

先运行一次 `./run.sh` 创建 `.venv` 并安装 Python 依赖，再停止该服务后启动 Tauri。Tauri 桌面壳会自动启动本地 FastAPI 服务。只调试 API 时保持 `./run.sh` 运行并使用 `http://127.0.0.1:8321`。

## 验证流媒体协议

登录并打开分享后，mpv 应向 `/api/share/stream/{fid}` 发起请求。首次请求可以是 `HEAD` 或 `GET`；拖动进度条时应出现 `206` 响应，并包含 `Content-Range` 与 `Accept-Ranges: bytes`。

小型字幕文件可用于不触发长时间媒体传输的接口冒烟测试：

```sh
curl -I http://127.0.0.1:8321/api/share/stream/<fid>
curl -H 'Range: bytes=0-99' http://127.0.0.1:8321/api/share/stream/<fid> -o /tmp/quark-range-test.bin
```

响应正文应恰好为 100 bytes，状态为 `206`。不要把真实 Cookie 或 Quark 签名 URL 放进命令历史、截图或文档。

## 文档检查

```sh
python3 /Users/he/.agents/skills/project-doc-library/scripts/verify_project_docs.py --root /Users/he/workspace/git_repo/quark-tool
python3 /Users/he/.agents/skills/project-doc-library/scripts/lint_prose.py --root /Users/he/workspace/git_repo/quark-tool
git diff --check
```
