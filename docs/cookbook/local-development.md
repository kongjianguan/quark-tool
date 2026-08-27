# Local development and verification

English | [中文](local-development.zh.md)

## Start

```sh
cd /Users/he/workspace/git_repo/quark-tool
./run.sh
# Stop the server with Ctrl-C after dependencies are installed.
npm install
npm run tauri dev
```

Run `./run.sh` once to create `.venv` and install Python dependencies, then stop that server before starting Tauri. The Tauri shell starts the local FastAPI service. For API-only debugging, keep `./run.sh` running and use `http://127.0.0.1:8321`.

## Verify the streaming protocol

After logging in and opening a share, mpv should request `/api/share/stream/{fid}`. The first request may be `HEAD` or `GET`; seeking should produce a `206` response containing `Content-Range` and `Accept-Ranges: bytes`.

A small subtitle file is useful for an API smoke test without a long media transfer:

```sh
curl -I http://127.0.0.1:8321/api/share/stream/<fid>
curl -H 'Range: bytes=0-99' http://127.0.0.1:8321/api/share/stream/<fid> -o /tmp/quark-range-test.bin
```

The response body should be exactly 100 bytes with status `206`. Never put a real Cookie or Quark signed URL in shell history, screenshots, or documentation.

## Documentation checks

```sh
python3 /Users/he/.agents/skills/project-doc-library/scripts/verify_project_docs.py --root /Users/he/workspace/git_repo/quark-tool
python3 /Users/he/.agents/skills/project-doc-library/scripts/lint_prose.py --root /Users/he/workspace/git_repo/quark-tool
git diff --check
```
