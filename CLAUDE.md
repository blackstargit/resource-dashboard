# Resource Dashboard — Agent Reference

Single-user, real-time host resource monitor: FastAPI backend streams CPU/RAM/disk/GPU/network/process stats over SSE and serves the React frontend from the same origin. A personal tool for checking up on a server — no multi-tenant or public-signup considerations apply anywhere.

---

## IMPORTANT: Agent Rules

General rules — dictated prompts, explain before acting, no `sudo`, no
build/commit on your own, dependency checks, incremental compilation, where
lessons get written — are in [RULES.md](RULES.md), imported here and always
loaded:

@RULES.md

Project-specific rules:

- **This file is the memory.** Auto-memory is off via `.claude/settings.json` (which also pins the model, effort and plugin set every PC shares). Durable lessons go into the file that owns the topic (see "Where the detail lives"), never `~/.claude`.
- **Design flow:** brainstorm in chat (explore, ask, present the design, get approval), then implement directly. Don't write or commit a separate spec/design doc — the in-chat approval is the sign-off.
- **"Build/deploy/restart" here means** `docker compose … up -d --build` on a host (see Deployment). Recreating the container drops open SSE streams; logins survive (sessions are in the `dashboard-data` volume).
- **Secrets:** `.env` and `data/` (SQLite with the password verifier, which is login-equivalent) — don't read them; both are denied in `.claude/settings.json`. `data/` must never be committed again.
- **`frontend/` is a separate repo** (submodule, `github.com/blackstargit/resource-dashboard-frontend`). Commit and push frontend changes there first, then commit the bumped pointer here.
- **The doc layout is deliberate.** Open work lives in [TODO.md](TODO.md) (finished items are deleted, not logged). `archive/` holds superseded files (the systemd unit) — current docs win.

---

## Repository Structure

```
resource-dashboard/
├── app/
│   ├── app.py                 # create_app(): feature composition, auth middleware, routers, SPA mount, shutdown event
│   ├── desktop/               # Windows GUI host: server.py, tray.py, startup.py, setup_cli.py, widgets/{base,store,host}.py
├── desktop-widgets/           # Native Rust Direct2D/DirectWrite widgets + ETW FPS + egui Widget Studio (`rd-widgets.exe`)
│   ├── win_tray.py            # Compatibility shim re-exporting app.desktop.{server,tray}
│   ├── collectors/            # registry.py (CollectorRegistry), cpu, ram, disk, gpu (+ _win_gpu DXGI/PDH), network, processes, system
│   ├── core/                  # config.py (env, AppFeatures), auth.py (signing + middleware), telemetry.py (TelemetryHub), db.py, logging.py
│   ├── history/               # projects.py (pid → group, rules), store.py (schema v1: nodes, hist_*, hist_rules), sampler.py (thread)
│   └── routers/               # auth.py, resources.py, stream.py (SSE), history.py, nodes.py (/api/v1/nodes/*)
├── tests/                     # test_auth.py, test_history.py, test_windows.py — plain scripts, no pytest
├── frontend/                  # React/Vite dashboard (submodule, own repo)
├── docs/                      # overview.md, screenshot.png
├── RUN.md                     # how to run: Docker (Linux), native Windows (headless + GUI), local dev
├── deploy/                    # cloudflared.yml, windows/{build-installer.ps1,installer.iss,make_icon.py,install-{headless,gui}.ps1}
├── archive/                   # superseded: resource-dash.service (systemd)
├── Dockerfile                 # 2 stages: pnpm build → python:3.12-slim + uv
├── docker-compose.yml         # pid/cgroup: host, network_mode: host, / → /host:ro
├── docker-compose.gpu.yml     # NVIDIA overlay
├── main.py / tray.py / seed.py # server entry point / Windows GUI tray / reseed admin from .env
├── CLAUDE.md                  # this file: project rules, architecture, deployment, index
├── RULES.md                   # general, project-independent rules (imported)
├── .claude/settings.json      # auto-memory off, model/effort, plugins, permissions
└── TODO.md                    # open work
```

Git remotes: `origin` (GitHub) and `official` (self-hosted Gitea on the LAN).

---

## Commands

Backend (uv-managed, Python 3.12+):

```bash
uv sync                          # install deps into .venv
cp .env.example .env             # then set ADMIN_USERNAME / ADMIN_PASSWORD (min 12 chars) — server exits without them
uv run python main.py            # serves API + built frontend on one port
uv run python seed.py            # (re)seed the single admin user; rotating the password revokes all sessions
uv run python -m tests.test_auth    # login/replay/retargeting/revocation (plain scripts: must be -m, run from repo root)
uv run python -m tests.test_history # DB helper, project attribution, store rollup/queries, sampler
uv run python -m tests.test_windows # Windows collectors, grouping, SSE shutdown, tray lifecycle
```

Frontend (`frontend/`):

```bash
git submodule update --init --recursive   # first checkout
cd frontend && pnpm install
pnpm dev                        # :8003, proxies /api to the backend at :8202 (vite.config.ts)
pnpm build                      # → frontend/dist, served directly by the backend
pnpm lint
```

Docker (frontend build + backend as one container):

```bash
docker compose up -d --build                                                 # no GPU stats
docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d --build # with NVIDIA GPU stats
docker compose logs -f
```

Full guide: [RUN.md](RUN.md). Linux deployment is Docker; Windows deployment is native (`main.py` headless at startup or `tray.py` GUI system tray at logon) and needs `pnpm build` in `frontend/` first.

---

## Architecture

**Single origin & composable profiles.** `app/app.py: create_app()` (called from `main.py` and `app/desktop/server.py`) resolves an `AppFeatures` profile via `config.resolve_features()` (`APP_PROFILE`: `standalone`, `desktop`, `agent`, `hub`, plus optional `ENABLE_HISTORY`/`ENABLE_UI` overrides) and sets `NODE_ID` (default `"local"`). It wires the active API routers — `/api/v1/nodes/*` (`app/routers/nodes.py`) alongside backwards-compatible `/api/v1/resources/*` and `/api/v1/history/*` local-node aliases — then conditionally mounts `frontend/dist` at `/` when `enable_ui` is true. No CORS, because the frontend is always same-origin.

**Auth is per-request HMAC signing, not bearer tokens.** `auth.install_auth_middleware(app)` (extracted in `app/core/auth.py`, attached by `app/app.py`) covers everything under `/api/` except `/api/v1/auth/{challenge,login}`. Scheme (`app/core/auth.py`, consumed by `app/routers/auth.py`):

1. Client fetches `salt` + `iterations` + a one-shot `challenge` from `/auth/challenge`.
2. Client derives a PBKDF2 verifier locally and proves it via `HMAC(verifier, challenge)` — the password never crosses the wire; the challenge is burned on use.
3. Server returns a public `session_id`; both sides derive the session key as `HMAC(verifier, session_id)`, never transmitted.
4. Every request signs `method + path + timestamp + nonce`. Signatures are single-use (nonce cache), time-boxed (`SIGNATURE_WINDOW_SECONDS`), and bound to one method+path, so they can't be replayed or retargeted.

`EventSource` can't set headers, so the same four values are accepted as query params (`s`, `t`, `n`, `g`) — safe only _because_ they're single-use signatures. Designed to hold against a passive eavesdropper over plain HTTP (not an active MITM); see the `app/core/auth.py` docstring and README "Serving over plain HTTP". Single-user by design: exactly one `users` row (`id = 1` enforced by a `CHECK`), seeded from `.env` on every startup. The frontend mirror of the client side is `frontend/src/lib/authCrypto.ts`.

**Collectors & shared telemetry.** `CollectorRegistry` (`app/collectors/registry.py`) owns host collector registration and independent capability checks; `GET /api/v1/resources/health` reports `node_id`, `profile`, enabled `modules`, and `capabilities` so the frontend degrades unavailable panels rather than erroring (e.g. no NVIDIA GPU). `TelemetryHub` (`app/core/telemetry.py`) runs a single zero-idle background producer thread (exiting when no subscribers remain) that fans out immutable snapshot copies to SSE streams, cached `GET /stats`, and desktop widgets — using non-blocking CPU/self-process deltas (`interval=None`) and an isolated per-registry `NetworkSampler` (`app/collectors/network.py`). GPU uses `pynvml`; on Windows `_win_gpu.py` discovers non-NVIDIA GPUs via DXGI (`winreg` fallback) and reads optional PDH counters for real-time utilization and WDDM per-process VRAM. GPUs without live telemetry (`has_gpu_telemetry()`) still appear on the live GPU card (`N/A`) but are excluded from `hist_gpu` and `_gpu_count()`. RAM falls back to Win32 `GlobalMemoryStatusEx` if Windows PDH swap counters fail. Network reports raw bytes/sec RX/TX. On Windows, PID 0 (`System Idle Process`) is excluded in both live processes and history, and `projects.py` resolves dedicated Windows services by name, kernel processes as `system`, and other processes by normalized app name (`WINDOWS_PROCESS_GROUPING=app`, default) or `user-<username>` (`user`). The live process list (`GET /api/v1/resources/processes` / `/api/v1/nodes/{node_id}/processes`) defaults to 25 rows (UI "See All" toggle up to 75, server cap 100), filters all live host processes by optional `search` (name/PID) before slicing `[:limit]`, and caches immutable per-PID metadata (`_meta_cache`: raw/redacted cmdline + group, evicted on PID exit/reuse or grouping-mode change) in `app/collectors/processes.py`. `app/core/logging.py` (`install_access_log_filter()`, re-applied in `lifespan()`) suppresses routine `200 OK` access logs for that polling endpoint.

**Windows deployment & future direction (decided).** Keep Linux (Docker), Windows GUI PC (native compiled `.exe` via Nuitka `--standalone` + Rust Direct2D widgets sidecar `rd-widgets.exe` + Inno Setup 6 `deploy/windows/installer.iss` / `build-installer.ps1`, or source-based `tray.py` + `install-gui.ps1`), and Windows Headless Server (`main.py` + `install-headless.ps1`) as separate standalone paths — hybrid `--attach` companion mode was declined (don't re-propose unprompted). Compiled Windows builds split read-only `APP_DIR` (`C:\Program Files\ResourceDashboard`) from per-user writable `DATA_DIR` (`%LOCALAPPDATA%\ResourceDashboard`, holding non-secret `config.env`, `widgets.json`, `data/dashboard.db`, and `data/dashboard.log`) so in-place installer upgrades preserve history, sessions, widget layouts, and accounts; Inno Setup seeds SQLite via `ResourceDashboard.exe --seed --seed-file` (no plaintext passwords on disk) and stops running trays via `--quit`. Desktop widgets run inside `desktop-widgets/` (`rd-widgets.exe`: Direct2D/DirectWrite layered overlay host + on-demand `rd-widgets.exe --studio` dark-mode `egui`/`eframe` Widget Studio & Maker, 0 MB RAM when closed) supervised lazily by `RustWidgetHost` (`app/desktop/widgets/host.py`, Windows Job Object `KILL_ON_JOB_CLOSE`, topic-scoped `TelemetryHub` over stdin/stdout JSON-lines — 0% idle overhead when no widgets are visible). `widgets.json` uses schema v2 (`blocks[]` across 11 composable metric blocks with per-block detail options, lossless v1 → v2 migration, and unlimited user-created custom widgets rendered by `composer.rs` in horizontal, vertical, or expanded layouts). Auth stays enabled on local Windows PCs (`SESSION_TTL_SECONDS=31536000` by default in desktop `config.env`). Recorded future direction: **Windows GUI** ships 11 built-in widgets plus the **Widget Studio & Maker** (create/duplicate/rename/delete custom widgets, compose any ordered combination of CPU, RAM, GPU, Network, Storage, Top Processes 1–10 rows, ETW FPS, Live Sparkline, History Summary, Top Apps History, and System Info blocks), while **Linux & headless Windows** prepare for a **Central Hub + lightweight push-agent** cluster model (built on `NODE_ID`, `APP_PROFILE`, schema v1 `nodes`, and `/api/v1/nodes/*`; remote agent ingestion and live proxy are deferred — not built yet).

**History.** A sampler thread (`app/history/sampler.py`) takes a sample every 10 s and writes 1-min rows, each metric as avg + peak, into the existing SQLite `DB_PATH` (via `app/core/db.py`); hourly, rows older than 7 d (or the retention, if shorter) roll up to 15-min per `node_id`, and everything older than `HISTORY_RETENTION_DAYS` (default 90) is dropped; the `all` range spans that retention. Schema v1 (`PRAGMA user_version = 1`, atomic v0 → v1 migration in `store.init_history()`) adds a `nodes` registry table and keys `node_id` into `hist_host`, `hist_gpu`, `hist_project`, `hist_process`, and `hist_rules` (where per-node rules override global `'*'` rules). Sampler downtime shows as a gap, not zeros. Network is host totals only (per-process needs eBPF — out of scope). Each process gets a _group_ from `/proc/<pid>/cgroup` (`app/history/projects.py`): Docker → compose project label (else container name); systemd service → unit name without `.service`; user sessions → `user-<uid>`; anything else → `system`; unreadable → `other`. `DOCKER_CONTAINERS_DIR` locates container metadata (passed through `docker-compose.yml`). Project rules — kinds, precedence and the single-hop wrinkle are user-facing, in README "Usage history". Internals: `hist_rules` (CRUD in `store.py`, cached in-process under a lock, dropped on add/delete). Group rules are a query-time join (`COALESCE(r_node.project, r_glob.project, stored name)`), so stored rows are never rewritten; for a merged project, averages and totals add exactly, but peaks (e.g. peak VRAM) are the largest member's peak, not the combined peak. Command rules are applied by the sampler at sample time; it re-reads rules each minute and re-attributes its cached pids when command rules change. `projects.describe` resolves the precedence and also adds `group`/`project`/`cmdline` to the live process list's returned rows; the cmdline sent there is `redact_cmdline`'d, while rules match the raw one. A per-user-sessions feature was proposed with the rules work and declined by the user — don't re-propose. A project or process row is stored only if CPU avg ≥ 0.1 %, RAM avg ≥ 50 MB or GPU memory > 0, with at most 3 processes per project ranked by CPU (fixed constants, not config). The sampler keeps its own psutil baselines and never calls the collectors that hold the live stream's delta state (`get_cpu_stats`, `get_network_stats`, `get_top_processes`). Per-project GPU util comes from `nvmlDeviceGetProcessUtilization` with a wall-clock `since_us`, unverified under real GPU load: if it reads 0 while GPUs are busy, suspect that (GPU memory attribution is separate and unaffected). Served by `/api/v1/nodes/{node_id}/history*` and the local-node `/api/v1/history`, `/history/processes`, and `/history/rules` (GET/POST/DELETE) aliases.

**The container monitors the host, not itself.** `docker-compose.yml` runs `pid: host`, `cgroup: host` (so the dashboard's own processes resolve to their compose project, not `system`) and `network_mode: host`, and bind-mounts host `/` read-only at `/host` (`DISK_PATH=/host`). That's why `ALLOW_PROCESS_KILL` (the one destructive endpoint, `DELETE /api/v1/resources/processes/{pid}`) defaults to `false` — enabling it lets the browser SIGTERM real host processes.

**Config** is centralized in `app/core/config.py`, read from `.env` via `python-dotenv`, defaults matching `.env.example`. No per-environment settings; Docker overrides via `docker-compose.yml`'s `environment:` block. A new env var is only tunable in Docker if it's also passed through there.

---

## Deployment

Multiple deployments, each a Docker Compose container named `resource-dashboard-resource-dashboard-1`; the port comes from that host's `.env` `PORT`.

| Host                                       | Role                | Port | Compose files                   | Exposure                         |
| ------------------------------------------ | ------------------- | ---- | ------------------------------- | -------------------------------- |
| `sadiq-ai` (`/var/www/resource-dashboard`) | **main production** | 8200 | base + `docker-compose.gpu.yml` | direct (host network), no tunnel |
| the `server.boltertech.com` server         | secondary           | 8212 | —                               | Cloudflare Tunnel + Access       |

**`server.boltertech.com`** — tunnel `whatsapp` (id `2c221404-3c22-49bb-a262-8c8a66457efe`), run by that host's systemd `cloudflared` service, which is shared with unrelated services (e.g. `whatsapp.boltertech.com`). `deploy/cloudflared.yml` is a reference copy of its ingress. On that host the source of truth is `~/.cloudflared/config.yml`; the service reads a root-owned copy, so after editing (the user runs these):

```bash
sudo cp ~/.cloudflared/config.yml /etc/cloudflared/config.yml
sudo systemctl restart cloudflared
```

It is also gated by **Cloudflare Access** (Zero Trust → Access → Applications → "Resource Dashboard"), allowing one email only. That's two logins end to end: Access (email OTP), then the app's own username/password.

---

## Where the detail lives

| File                                 | Covers                                                                                                                                                                      | Loaded                               |
| ------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------ |
| [RULES.md](RULES.md)                 | General rules for any project: dictated prompts, explain before acting, hard limits (sudo/build/commit/secrets), pre-code checks, incremental compilation, where lessons go | **always** — imported in Agent Rules |
| [TODO.md](TODO.md)                   | All open work: features, cleanup, pending decisions                                                                                                                         | on demand                            |
| [README.md](README.md)               | User-facing: features, Docker quick start, env vars, auth explainer, API endpoints                                                                                          | on demand                            |
| [RUN.md](RUN.md)                     | Linux Docker deployment, native Windows deployment (GUI tray + Headless at boot), and local dev (frontend build, dev server, checks)                                        | on demand                            |
| [docs/overview.md](docs/overview.md) | Non-technical one-page pitch                                                                                                                                                | on demand                            |

Keep each fact in exactly one of these files and link to it elsewhere.
