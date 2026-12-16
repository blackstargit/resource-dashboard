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

## Deployment (Windows — Native)

Windows deployment supports three standalone paths — pick the one that matches the machine (do not run multiple instances on the same port). Never use Docker Desktop on Windows for this app, since its containers only monitor the WSL2 Linux VM.

### Option A: Windows Installer (`.exe` — Recommended for PC distribution)

Builds a compiled native x64 executable via **Nuitka** (`--standalone`, no Python source code shipped) packaged inside a production **Inno Setup 6** installer (`dist\ResourceDashboard-Setup-<version>.exe`). Target PCs need **no Python, Node, uv, or git**.

**One-time build PC prerequisites:**
- Python 3.12+ with [uv](https://docs.astral.sh/uv/getting-started/installation/), Node 22+ with pnpm (`corepack enable`), and Rust (`cargo`) for the native Direct2D desktop widgets (`rd-widgets.exe`).
- [Inno Setup 6](https://jrsoftware.org/isinfo.php): `winget install JRSoftware.InnoSetup` (Nuitka uses MSVC if installed or automatically downloads portable MinGW64 on first compile).

**Build the installer (from Git Bash):**

```bash
powershell.exe -NoProfile -ExecutionPolicy Bypass -File ./deploy/windows/build-installer.ps1
# Useful flags: -SkipFrontend (reuse frontend/dist), -SkipWidgets (skip rd-widgets.exe), -SkipInstaller (binaries only), -Clean
```

**Install & Upgrade on any Windows PC:**
- **First install:** Run `ResourceDashboard-Setup-<version>.exe`. Setup asks for UAC once, installs compiled binaries to `C:\Program Files\ResourceDashboard`, walks through an **Account & Port Setup** page (seeding the PBKDF2 verifier straight into SQLite — no plaintext password is ever saved on disk), registers an elevated `ResourceDashboard-GUI` AtLogOn task (auto-starts silently in the system tray with no UAC prompt), and launches the dashboard.
- **Data & logs:** Stored privately per user in `%LOCALAPPDATA%\ResourceDashboard\` (`config.env`, `widgets.json`, `data\dashboard.db`, `data\dashboard.log`) with a 1-year session TTL (`SESSION_TTL_SECONDS=31536000`).
- **Tray menu & Desktop Widgets:** Double-click to open the dashboard; right-click for live status + version, **Widgets** submenu (11 built-in Direct2D presets plus any custom widgets you create, **Widget Studio...** — a dark-mode native **Widget Maker** supporting `+ New Widget`, Duplicate, Rename, Delete, Horizontal/Vertical/Expanded orientation switching, live preview, 11 composable metric blocks with collapsible per-block options such as Top Processes `1–10` rows & CPU/RAM/VRAM sort, custom colors, 0%–100% transparency/text-only mode, taskbar pinning, click-through, NIC/GPU/range selection, **Hide All**, **Reset Positions**), **Start with Windows** toggle, **Restart Server**, **Open Log File**, and **Quit**.
- **Upgrading:** Bump `version` in `pyproject.toml`, rebuild, and run the newer `ResourceDashboard-Setup-<new-version>.exe`. It automatically detects the existing install, gracefully shuts down the running tray (`--quit`), replaces old binaries, skips account setup (preserving history, sessions, and `config.env`), and relaunches. Supports silent upgrades via `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`.
- **Uninstalling:** Standard Windows **Installed Apps** entry stops the tray, removes the startup task and binaries, and prompts whether to keep (default) or delete `%LOCALAPPDATA%\ResourceDashboard`.

### Option B: Direct Source Setup (Developer PC / Headless Server)

Requires Python 3.12+, [uv](https://docs.astral.sh/uv/getting-started/installation/), Node 22+, and pnpm (`corepack enable`).

**1. One-time setup (both modes):**

```powershell
git submodule update --init --recursive
cd frontend
pnpm install
pnpm build
cd ..
uv sync
Copy-Item .env.example .env   # set ADMIN_USERNAME / ADMIN_PASSWORD (min 12 chars) and PORT
```

> **Long-lived local sessions:** Sessions persist in SQLite (`data/dashboard.db`) and browser `localStorage` across Windows restarts. For a personal PC, set `SESSION_TTL_SECONDS=31536000` (1 year) in `.env` so you rarely need to log in again.

**2a. Windows Desktop / GUI PC (System Tray at logon):**

- Manual launch (no terminal window):
  ```powershell
  .\.venv\Scripts\pythonw.exe tray.py --open
  ```
  Double-click the tray icon to open the dashboard; right-click for status, **Start with Windows**, **Restart Server**, **Open Log File**, and **Quit**.
- Auto-start at Windows logon (Task Scheduler):
  ```powershell
  .\deploy\windows\install-gui.ps1 -Elevated -StartNow   # recommended: highest privilege, no UAC prompt at logon
  .\deploy\windows\install-gui.ps1 -StartNow             # standard user (limited visibility on elevated processes)
  .\deploy\windows\install-gui.ps1 -Uninstall            # remove
  ```

**2b. Windows Server / Headless PC (Background at boot, before login):**

- Manual launch: `uv run python main.py` (or windowless: `.\.venv\Scripts\pythonw.exe main.py`).
- Production auto-start at system boot as `SYSTEM` (run from an Administrator PowerShell):
  ```powershell
  .\deploy\windows\install-headless.ps1 -StartNow
  .\deploy\windows\install-headless.ps1 -Uninstall       # remove
  ```
- **Exposure:** Keep `HOST=127.0.0.1` for local-only or behind a Windows `cloudflared` tunnel + Cloudflare Access; for LAN access set `HOST=0.0.0.0` and allow `PORT` inbound on the Windows Firewall **Private** profile only.
- **Logs:** Windowless runs rotate at `data\dashboard.log` (5 MB × 3, override via `LOG_FILE`). Routine `200 OK` `GET /api/v1/resources/processes` polling logs are suppressed automatically so the log file stays readable.

**3. Updating a source checkout on Windows:**

Stop the task (`Stop-ScheduledTask -TaskName ResourceDashboard-GUI` or **Quit** in tray / `ResourceDashboard-Headless`), then:
```powershell
git pull
git submodule update --init --recursive
uv sync
cd frontend; pnpm install --frozen-lockfile; pnpm build; cd ..
```
Then start the task again (`Start-ScheduledTask`).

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
