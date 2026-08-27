# 本地开发与验证

[English](local-development.md) | 中文

## 启动

```sh
cd /Users/he/workspace/git_repo/quark-tool
./run.sh
```

打开 `http://127.0.0.1:8321`。`run.sh` 会创建本地 `.venv` 并安装 `requirements.txt` 中的依赖。

## 验证流媒体协议

登录并打开分享后，浏览器开发者工具的 Network 面板应能看到对 `/api/share/stream/{fid}` 的请求。首次请求可以是 `HEAD` 或 `GET`；拖动进度条时应出现 `206` 响应，并包含 `Content-Range` 与 `Accept-Ranges: bytes`。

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
