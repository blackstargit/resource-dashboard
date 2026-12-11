# Running the dashboard

On Linux, deployment is **Docker Compose**: one container builds the frontend and runs the backend. On Windows, deployment is **native** (Docker Desktop containers only see the WSL2 Linux VM, not the Windows host), with Task Scheduler scripts for both headless startup and GUI system-tray login.

---

## Deployment (Linux — Docker)

The image builds the frontend itself (Dockerfile stage 1, `pnpm build`), so the host needs no Node/pnpm/uv — but the `frontend/` submodule **must be checked out**, or the build has nothing to copy.

Prerequisites: Docker with the Compose plugin. For GPU stats, also an NVIDIA driver and the NVIDIA Container Toolkit (install steps in the [README](README.md#quick-start-docker)).

### First deploy

```bash
git clone --recurse-submodules <repo-url> resource-dashboard
cd resource-dashboard
cp .env.example .env    # set ADMIN_USERNAME / ADMIN_PASSWORD (min 12 chars) and PORT
```

```bash
# with GPU stats (main production, sadiq-ai)
docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d --build

# without GPU stats
docker compose up -d --build
```

The container uses host networking, so it listens directly on the host's `PORT` (`8200` on production; see CLAUDE.md "Deployment" for each host).

### Update to the latest code

```bash
git pull
git submodule update --init --recursive
docker compose -f docker-compose.yml -f docker-compose.gpu.yml up -d --build
```

Recreating the container drops open live streams; the browser reconnects. Logins survive.

### Day to day

```bash
docker compose ps
docker compose logs -f
```

- **Change the password / any `.env` value:** edit `.env`, then rerun the `up -d` command above. The container only reads `.env` when it is created, and the user is re-seeded on startup. A password change logs out every session.
- **Data:** the user, sessions and the metrics history (kept for `HISTORY_RETENTION_DAYS`, default 90) live in the `dashboard-data` volume (`/data/dashboard.db`). `docker compose down` keeps it; `down -v` deletes it — the user is re-seeded from `.env` on the next start, but the history is gone.
- **Process kill:** `ALLOW_PROCESS_KILL=true` in `.env` lets the browser SIGTERM real host processes (the container shares the host PID namespace). Leave it `false` unless needed.

---

## Deployment (Windows — Native Headless & GUI)

Requires Python 3.12+, [uv](https://docs.astral.sh/uv/getting-started/installation/), Node 22+, and pnpm (`corepack enable`).

**1. Install dependencies and build the frontend once:**

```powershell
git submodule update --init --recursive
cd frontend
pnpm install
pnpm build
cd ..
uv sync
Copy-Item .env.example .env   # set ADMIN_USERNAME / ADMIN_PASSWORD (min 12 chars) and PORT
```

**2. Choose how to run:**

- **GUI (interactive desktop PC — System Tray):**
  - Launch manually without a terminal window:
    ```powershell
    .\.venv\Scripts\pythonw.exe tray.py --open
    ```
    Double-click the tray icon to open the dashboard; right-click for status, **Restart Server**, **Open Log File**, and **Quit**.
  - Auto-start at Windows login (Task Scheduler):
    ```powershell
    .\deploy\windows\install-gui.ps1 -StartNow          # standard user
    .\deploy\windows\install-gui.ps1 -Elevated -StartNow # optional: elevated for full service/cmdline visibility
    .\deploy\windows\install-gui.ps1 -Uninstall         # remove
    ```

- **Headless (unattended PC / server — runs at boot before login):**
  - Launch manually in a terminal: `uv run python main.py` (or windowless: `.\.venv\Scripts\pythonw.exe main.py`).
  - Auto-start at boot as `SYSTEM` (run from an Administrator PowerShell):
    ```powershell
    .\deploy\windows\install-headless.ps1 -StartNow
    .\deploy\windows\install-headless.ps1 -Uninstall    # remove
    ```
  - For LAN / remote access, set `HOST=0.0.0.0` in `.env` (or keep `HOST=127.0.0.1` behind a Cloudflare Tunnel). Logs rotate at `data\dashboard.log` (override via `LOG_FILE`).

---

## Local development (no Docker)

Requires Python 3.12+, [uv](https://docs.astral.sh/uv/getting-started/installation/), Node 22+ and pnpm (`corepack enable`). Works on Linux and Windows.

**1. Build the frontend first** — the backend serves `frontend/dist`; without it `/` returns 404.

```bash
git submodule update --init --recursive
cd frontend
pnpm install
pnpm build
cd ..
```

**2. Run the backend:**

```bash
uv sync                          # creates .venv/ from uv.lock
cp .env.example .env             # Windows: Copy-Item .env.example .env — then set ADMIN_USERNAME / ADMIN_PASSWORD
uv run python main.py            # http://localhost:8202
```

Rebuild the frontend (`pnpm build`) after frontend changes, or use the dev server for hot reload instead:

```bash
cd frontend && pnpm dev          # :8003, proxies /api to the backend on :8202 (vite.config.ts)
```

### Checks

```bash
uv run python -m tests.test_auth    # auth self-check: login, replay, retargeting, revocation
uv run python -m tests.test_history # history self-check: attribution, store, sampler
uv run python -m tests.test_windows # Windows collector, grouping, SSE shutdown, tray checks
cd frontend && pnpm lint
```

### Notes

- The user is seeded into SQLite (`data/dashboard.db`) on every startup; `uv run python seed.py` does the same on demand.
- Add a Python dependency with `uv add <package>` and commit both `pyproject.toml` and `uv.lock`.
- GPU stats use `pynvml` (NVIDIA). On Windows, non-NVIDIA GPUs are discovered via DXGI (`winreg` fallback) with optional real-time PDH counters for utilization and WDDM per-process VRAM.
- On Windows, `DISK_PATH` defaults to `%SystemDrive%\` (`C:\`) when unset; `WINDOWS_PROCESS_GROUPING` defaults to `app` (executable/app name) or can be set to `user` (`user-<username>`).
