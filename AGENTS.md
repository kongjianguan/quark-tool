# Quark Flow repository instructions

默认使用中文说明；技术名词、协议名、框架名、函数名和代码标识保留英文。

## 开发入口

- 使用 `./run.sh` 启动本地 Tauri 应用；Rust backend 在应用内监听 `127.0.0.1:8321`。
- 前端使用 `pnpm` 管理依赖；`requirements.txt` 仅保留给 Python 兼容代码和测试，不参与桌面应用启动。
- 登录 Cookie 只放在 `data/cookies.json`，该文件已被 `.gitignore` 排除，禁止提交。
- 流媒体协议和目录边界见 [`docs/architecture.md`](docs/architecture.md) 与 [`docs/subsystems/streaming.md`](docs/subsystems/streaming.md)。
- 文档库规则见 [`docs/AGENTS.md`](docs/AGENTS.md)；每个非机械架构或行为变更都要同步 Agent Note。

## 验证

修改后至少运行：

```sh
node --check app/static/app.js
python3 -m compileall -q app
python3 /Users/he/.agents/skills/project-doc-library/scripts/verify_project_docs.py --root .
python3 /Users/he/.agents/skills/project-doc-library/scripts/lint_prose.py --root .
git diff --check
```

不要在日志、截图、测试夹具或文档中写入真实 Cookie、`__puus` 或 Quark 签名 URL。
