# AI Resource Monitoring Dashboard

A real-time system resource monitoring dashboard, tracking CPU, RAM, Disk, GPU usage, and running processes. The backend (Python/FastAPI) streams live stats over Server-Sent Events and serves the React frontend as static files, so the whole app runs as a single service.

> **Platform support: Linux and Windows.** Each environment uses its own native deployment path: **Linux** runs via Docker Compose (`pid: host` + `/host` bind mount); **Windows Desktop (GUI)** runs natively in the system tray at logon (via the compiled Windows installer or `tray.py` + `deploy/windows/install-gui.ps1`); and **Windows Server (Headless)** runs natively at boot (`main.py` + `deploy/windows/install-headless.ps1`). Docker Desktop on Windows only monitors its WSL2 Linux VM rather than the Windows host. The old Linux systemd unit is kept for reference in `archive/`.

![Dashboard screenshot](./docs/screenshot.png)

## Features

- **Live metrics** — CPU (overall + per-core, plus current/max frequency), RAM, disk usage & I/O, and multi-GPU stats (load, VRAM, temperature), all pushed over SSE at an adjustable interval.
- **Process manager** — sortable top-process list (by CPU, memory, or GPU memory) with per-process GPU VRAM attribution and host-wide search by name or PID.
- **Kill processes from the UI** — terminate a runaway process (SIGTERM on Linux, `TerminateProcess` on Windows) directly from the process table. The backend refuses to kill itself.
- **Usage history** — per-project CPU, RAM and GPU usage over time: 1 h, 24 h, 7 d, 30 d, or **All** (labelled with the retention length; ranges longer than the retention are hidden). On Linux, processes are grouped by cgroup (Docker compose project, systemd unit, `user-<uid>`, `system`); on Windows, dedicated services resolve by service name, kernel processes to `system`, and user apps by executable/app name (`WINDOWS_PROCESS_GROUPING=app`, default) or `user-<username>` (`user`). Project rules rename or merge groups. A **group** rule maps a group to a project and relabels all history, past included. A **command** rule maps processes whose command line contains its text to a project; it applies to data sampled after it is added, and the longest matching command rule wins. A process's project is: command rule, else group rule, else its group. In History, group rules apply after command rules (single hop), so a command rule's project that equals a group rule's match is relabelled. Rules are managed in **Project rules** on the History page, or from the live process table, which shows each process's project and has an **Assign** action (whole group, or command text).
- **System info** — uptime, boot time, and battery status (on laptops).
- **Self-monitoring** — the dashboard reports its own CPU/memory/thread usage, so you can see the observer's own footprint.
- **Capability-aware** — the health endpoint reports which collectors (CPU/RAM/disk/GPU) are actually available on the host, and the UI degrades gracefully (e.g. "unavailable" GPU panels) when they aren't.
- **Windows tray & native desktop widgets** — optional system-tray host with Direct2D/DirectWrite desktop overlays, ETW FPS monitoring, and an on-demand Widget Studio & Maker (see [RUN.md](./RUN.md#deployment-windows--native)).

> **Security note:** the dashboard requires a login, and the process-kill endpoint (`DELETE /api/v1/resources/processes/{pid}`) is additionally disabled unless you set `ALLOW_PROCESS_KILL=true`. If you serve this over plain HTTP, read [Serving over plain HTTP](#serving-over-plain-http) first.

## Quick Start (Linux — Docker)

The whole app — frontend build + backend — runs as a single container.

**Prerequisites:**

- [Docker](https://docs.docker.com/engine/install/) with the Compose plugin (`docker compose version`)
- An NVIDIA GPU with drivers installed on the host — **optional**. Without it the dashboard still runs fine, just with GPU panels reporting "unavailable".
- **NVIDIA Container Toolkit** — only needed if you want GPU stats. On Ubuntu/Debian:

  ```bash
  curl -fsSL https://nvidia.github.io/libnvidia-container/gpgkey | sudo gpg --dearmor -o /usr/share/keyrings/nvidia-container-toolkit-keyring.gpg
  curl -s -L https://nvidia.github.io/libnvidia-container/stable/deb/nvidia-container-toolkit.list | sed 's#deb https://#deb [signed-by=/usr/share/keyrings/nvidia-container-toolkit-keyring.gpg] https://#g' | sudo tee /etc/apt/sources.list.d/nvidia-container-toolkit.list
  sudo apt-get update && sudo apt-get install -y nvidia-container-toolkit
  sudo nvidia-ctk runtime configure --runtime=docker
  sudo systemctl restart docker
  ```

  For other distros, see [NVIDIA&#39;s install guide](https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html).

**Run it:**

```bash
git clone --recurse-submodules <this-repo-url>
cd resource-dashboard

# Set the single dashboard user — compose refuses to start without these:
cp .env.example .env    # then edit ADMIN_USERNAME / ADMIN_PASSWORD

# Without GPU stats:
docker compose up -d --build

# With GPU stats (toolkit installed above):
docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d --build
```

The dashboard will be available at `http://localhost:8202`.

The container monitors the **host** machine, not itself: it shares the host's PID namespace (process/CPU stats) and mounts the host's root filesystem read-only at `/host` (disk stats), so the numbers you see match what you'd get running the app directly on the host.

## Quick Start (Windows — Native)

Windows uses standalone native deployment paths (never Docker Desktop, which only monitors the WSL2 VM):

- **Compiled Windows Installer (`.exe`, recommended for PCs):** build via `powershell.exe -NoProfile -ExecutionPolicy Bypass -File ./deploy/windows/build-installer.ps1` and run `dist/ResourceDashboard-Setup-<version>.exe`
- **GUI PC from source (system tray at logon):** `.\deploy\windows\install-gui.ps1 -Elevated -StartNow`
- **Headless server (background at boot):** `.\deploy\windows\install-headless.ps1 -StartNow`

See [RUN.md](./RUN.md) for prerequisites, installer upgrade behavior, frontend build steps, and firewall/tunnel options.

## Project Structure

```
.
├── app/
│   ├── app.py              # FastAPI factory: feature composition, auth middleware, routers, SPA mount, shutdown event
│   ├── desktop/            # Windows GUI host: server.py, tray.py, startup.py, setup_cli.py, widgets/{base,store,host}.py, widgets/native/ (Rust rd-widgets.exe)
│   ├── collectors/         # registry, cpu, ram, disk, gpu (+ _win_gpu DXGI/PDH), network, processes, system
│   ├── core/               # config (env, profiles), auth (HMAC signing + middleware), telemetry (hub), db (SQLite), logging
│   ├── history/            # projects (pid → group, rules), store (nodes, hist_* tables, rules), sampler (thread)
│   └── routers/            # auth, resources, stream (SSE), history, nodes (/api/v1/nodes/*)
├── tests/                  # test_auth, test_history, test_windows self-checks (plain scripts)
├── frontend/               # React dashboard (git submodule)
├── docs/                   # overview, screenshot
├── RUN.md                  # deployment (Linux Docker, Windows GUI, Windows Headless) + local dev
├── deploy/                 # cloudflared.yml, windows/{build-installer.ps1,installer.iss,make_icon.py,install-{gui,headless}.ps1}
├── archive/                # superseded deployment files (systemd)
├── main.py                 # server entry point
├── tray.py                 # Windows GUI system tray entry point
└── seed.py                 # (re)seed the admin user from .env
```

## Local Development

See [RUN.md](./RUN.md) — build the frontend first (`cd frontend && pnpm install && pnpm build`), then `uv sync`, `cp .env.example .env`, `uv run python main.py`.

## Configuration

Available environment variables (see `.env.example`):

- `PORT`: Server port (default: 8202)
- `HOST`: Server host (default: 127.0.0.1)
- `DISK_PATH`: Filesystem path to report disk usage for (default: `/` on Linux, `%SystemDrive%\` on Windows). In Docker this points at the bind-mounted host root (`/host`).
- `ADMIN_USERNAME` / `ADMIN_PASSWORD`: The one dashboard user. Required (min 12 characters). Seeded into SQLite on startup.
- `DB_PATH`: SQLite file holding the user, active sessions and the metrics history (default: `data/dashboard.db`, resolved relative to the repo root; `/data/dashboard.db` on the `dashboard-data` volume in Docker).
- `SESSION_TTL_SECONDS`: Session lifetime (default: 604800 — 7 days). Sessions survive OS and server restarts; raise e.g. to `31536000` (1 year) on a personal PC to avoid routine re-logins.
- `PBKDF2_ITERATIONS`: Password-derivation cost (default: 300000). Also the cost an eavesdropper pays per password guess, so higher is safer — but the browser computes it too, so it is a UX trade (~1s on a laptop). Changing it requires re-seeding.
- `SIGNATURE_WINDOW_SECONDS`: How far a client clock may drift from the server before requests are refused (default: 120).
- `LOGIN_MAX_FAILURES` / `LOGIN_WINDOW_SECONDS`: Failed logins per IP before a lockout (default: 5 per 300s).
- `ALLOW_PROCESS_KILL`: Allow terminating host processes from the browser (default: `false`).
- `HISTORY_RETENTION_DAYS`: Days of metrics history to keep (default: 90, min 1); the `all` range covers this span. The 1-minute window stays 7 days (or the retention, if shorter). Lowering it deletes older history at the next start.
- `PROJECT_MAP` is gone; recreate those mappings as group rules in the UI.
- `DOCKER_CONTAINERS_DIR`: Where Docker container metadata is read to name containers by compose project (default: `/var/lib/docker/containers`; `/host/var/lib/docker/containers` in Docker).
- `WINDOWS_PROCESS_GROUPING`: Windows process grouping mode — `app` (normalized executable/app name, default) or `user` (`user-<username>`).
- `LOG_FILE`: Optional rotating UTF-8 log file path (relative paths resolve against the repo root; windowless Windows runs default to `data/dashboard.log`).
- `NODE_ID`: Canonical node identifier used in multi-node history and `/api/v1/nodes` (default: `local`).
- `APP_PROFILE`: Composable feature profile — `standalone` (default), `desktop`, `agent` (headless API without UI or history), or `hub`.
- `ENABLE_HISTORY`: Optional boolean override (`true`/`false`) to enable or disable the history sampler and history endpoints for the active profile.
- `ENABLE_UI`: Optional boolean override (`true`/`false`) to enable or disable serving the built React frontend for the active profile.

## Authentication

The dashboard is single-user. Credentials come from `.env` and are seeded into SQLite
on every startup; `uv run python seed.py` does the same thing on demand. Change
`ADMIN_PASSWORD` and restart (or re-run `seed.py`) to rotate the password — that also
revokes every existing session.

**The password is never transmitted, and neither is any reusable token.** The scheme is
built for plain HTTP:

1. The browser fetches a salt, an iteration count, and a one-shot challenge.
2. It derives a *verifier* from the password locally (PBKDF2-HMAC-SHA256) and returns
   only `HMAC(verifier, challenge)`. The challenge is burned on use, so a captured proof
   cannot be replayed.
3. The server returns a session **id**, which is public. The matching session **key** is
   derived independently on both sides as `HMAC(verifier, session_id)` and never sent.
4. Every later request carries `HMAC(session_key, method + path + timestamp + nonce)`.
   Signatures are bound to one method and path, are single-use, and expire in seconds.

So anyone reading the wire sees no password, and nothing they capture can be replayed or
re-aimed at a different endpoint. The one destructive route, `DELETE …/processes/{pid}`,
has its target in the signed path.

Because `EventSource` cannot set headers, the live stream passes the same four values as
query parameters (`s`, `t`, `n`, `g`) instead. They are signatures, not bearer tokens, so
appearing in a URL costs nothing.

Run `uv run python -m tests.test_auth` to exercise the whole scheme, including replay,
retargeting, and revocation; `uv run python -m tests.test_history` covers the metrics
history. Both are plain scripts, run with `-m` from the repo root.

## Serving over plain HTTP

This app is safe to serve over HTTP **against a passive eavesdropper** — someone
reading traffic on shared wifi, or an ISP logging it. They cannot recover your password
and cannot reuse anything they capture.

It is **not** safe against an *active* attacker who can modify traffic in flight. Over
HTTP such an attacker can rewrite the JavaScript before it reaches the browser, and no
client-side scheme survives that. Only TLS fixes it.

Given that:

- Leave `ALLOW_PROCESS_KILL=false` unless you specifically need it. The container shares
  the host PID namespace, so that endpoint can terminate host processes.
- If you can get TLS later, nothing here needs to change — the scheme works unmodified
  over HTTPS, and layering the two is strictly better than either alone.
- Two ways to get HTTPS without managing a certificate yourself, if the situation
  changes: a Cloudflare Tunnel (no inbound ports, no cert on the host) or Tailscale
  Funnel. Both terminate TLS for you.

## API Endpoints

All `/api/` endpoints below require a valid request signature and return `401` without one; `/auth/challenge` and `/auth/login` are the exceptions.

- `GET /`: Serves the React dashboard (index.html)
- `GET /api/v1/auth/challenge`: Public KDF parameters (`salt`, `iterations`) plus a one-shot `challenge`
- `POST /api/v1/auth/login`: `{"username", "challenge", "proof"}` → `{session_id, server_time}`. `401` on a bad proof, `429` after too many failures from one IP
- `POST /api/v1/auth/logout`: Revokes the session server-side
- `GET /api/v1/auth/me`: `200` if the signature is valid, `401` otherwise — the frontend uses this to decide between the login form and the dashboard
- `GET /api/v1/resources/stats`: Current snapshot of all resource stats — CPU, RAM, disk, GPUs, backend process, system (JSON)
- `GET /api/v1/resources/stats/stream`: Real-time resource stats stream (Server-Sent Events). Query param `interval` (seconds, clamped 0.25–10, default 1.0) sets the push rate.
- `GET /api/v1/resources/health`: Health check — reports `node_id`, active `profile`, enabled `modules` (`auth`, `ui`, `history`, `desktop`, `nodes_api`), and host collector `capabilities` (`cpu_monitoring`, `ram_monitoring`, `disk_monitoring`, `gpu_monitoring`, `network_monitoring`, `process_kill`)
- `GET /api/v1/resources/processes`: Top processes. Query params `limit` (1–100, default 25), `sort_by` (`cpu` | `memory` | `gpu_memory`), and `search` (optional, max 100 chars — filters all host processes by name or PID before slicing to `limit`, returning `total_matched`). Each row includes its `group`, effective `project` (rules applied) and `cmdline` (≤ 300 chars, likely secrets such as `--password` values, `*_TOKEN=` pairs and URL passwords masked as `***`)
- `GET /api/v1/history`: Stored host and per-project usage. Query param `range` (`1h` | `24h` | `7d` | `30d` | `all`, default `24h`); `422` otherwise. Group rules are applied; the response includes `retention_days`
- `GET /api/v1/history/processes`: Per-process usage for one project. Query params `range` (as above) and `project` (required, max 128 chars)
- `GET /api/v1/history/rules`: Project rules, as `[{id, node_id, kind, match, project}]`
- `POST /api/v1/history/rules`: `{"kind": "group" | "command", "match", "project"}` (`match` 1–200 chars, `project` 1–64, both trimmed) → the rule; re-posting an existing `kind` + `match` changes its project. `422` on invalid input
- `DELETE /api/v1/history/rules/{rule_id}`: `204`, or `404` if there's no such rule
- `DELETE /api/v1/resources/processes/{pid}`: Terminate a process by PID (SIGTERM). Returns 404 if the PID doesn't exist, 403 if permission is denied or the PID is the backend's own process
- `GET /api/v1/nodes`: List the local node first, followed by any remote nodes registered in history (`{"nodes": [...]}`)
- `GET /api/v1/nodes/{node_id}`: Metadata and online status for a single node (`404` if unknown)
- Node-scoped telemetry & history (`/api/v1/resources/*` and `/api/v1/history/*` above remain backwards-compatible aliases for the local node):
  - `GET /api/v1/nodes/{node_id}/stats` and `GET /api/v1/nodes/{node_id}/stats/stream` (`interval` 0.25–10, default 1.0)
  - `GET /api/v1/nodes/{node_id}/processes` (`limit`, `sort_by`, `search`) and `DELETE /api/v1/nodes/{node_id}/processes/{pid}`
  - `GET /api/v1/nodes/{node_id}/history` (`range`) and `GET /api/v1/nodes/{node_id}/history/processes` (`range`, `project`)
  - `GET /api/v1/nodes/{node_id}/history/rules` (effective rules: node-specific override global `'*'`), `POST /api/v1/nodes/{node_id}/history/rules`, and `DELETE /api/v1/nodes/{node_id}/history/rules/{rule_id}`

## Frontend

The React dashboard is included as a git submodule. To work with it:

```bash
# Update the submodule
git submodule update --init --recursive

# Rebuild frontend after changes
cd frontend && pnpm build && cd ..
```

The backend automatically serves the built frontend files when available. See [frontend/README.md](https://github.com/blackstargit/resource-dashboard-frontend/blob/main/README.md) for frontend-specific development instructions (dev server, structure, env vars).
