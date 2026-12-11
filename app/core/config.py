"""
app/core/config.py
==================
Central configuration — environment variables, path constants.
"""
from dataclasses import dataclass
import os
from pathlib import Path
from dotenv import load_dotenv

# ── Paths ─────────────────────────────────────────────────────────────────────
# Two levels up from app/core/ → project root
BASE_DIR: Path = Path(__file__).resolve().parent.parent.parent
FRONTEND_DIST: Path = BASE_DIR / "frontend" / "dist"

# Load .env from project root so Windows Services / Task Scheduler (whose CWD is
# often C:\Windows\System32) still find it. Existing env vars take precedence.
load_dotenv(BASE_DIR / ".env")


def _resolve_db_path(raw: str) -> str:
    p = Path(raw)
    return str(p if p.is_absolute() else (BASE_DIR / p))


def _default_disk_path() -> str:
    if os.name == "nt":
        drive = os.environ.get("SystemDrive", "C:").rstrip("\\/")
        return f"{drive}\\"
    return "/"


# ── Server ────────────────────────────────────────────────────────────────────
HOST: str = os.getenv("HOST", "127.0.0.1")
PORT: int = int(os.getenv("PORT", 8202))

# ── API ───────────────────────────────────────────────────────────────────────
API_V1_PREFIX: str = "/api/v1"

# ── Node & Profile ────────────────────────────────────────────────────────────
DEFAULT_NODE_ID: str = "local"
NODE_ID: str = os.getenv("NODE_ID", DEFAULT_NODE_ID).strip() or DEFAULT_NODE_ID

VALID_PROFILES: tuple[str, ...] = ("standalone", "desktop", "agent", "hub")
APP_PROFILE: str = os.getenv("APP_PROFILE", "standalone").strip().lower() or "standalone"


def _optional_bool_env(name: str) -> bool | None:
    raw = os.getenv(name)
    if raw is None:
        return None
    val = raw.strip().lower()
    if val in ("true", "1", "yes"):
        return True
    if val in ("false", "0", "no"):
        return False
    return None


@dataclass(frozen=True)
class AppFeatures:
    profile: str
    enable_auth: bool
    enable_ui: bool
    enable_history: bool
    enable_desktop: bool
    enable_nodes_api: bool


_PROFILE_PRESETS: dict[str, AppFeatures] = {
    "standalone": AppFeatures(
        profile="standalone",
        enable_auth=True,
        enable_ui=True,
        enable_history=True,
        enable_desktop=False,
        enable_nodes_api=True,
    ),
    "desktop": AppFeatures(
        profile="desktop",
        enable_auth=True,
        enable_ui=True,
        enable_history=True,
        enable_desktop=True,
        enable_nodes_api=True,
    ),
    "agent": AppFeatures(
        profile="agent",
        enable_auth=True,
        enable_ui=False,
        enable_history=False,
        enable_desktop=False,
        enable_nodes_api=True,
    ),
    "hub": AppFeatures(
        profile="hub",
        enable_auth=True,
        enable_ui=True,
        enable_history=True,
        enable_desktop=False,
        enable_nodes_api=True,
    ),
}


def resolve_features(
    profile: str | None = None,
    *,
    enable_history: bool | None = None,
    enable_ui: bool | None = None,
) -> AppFeatures:
    prof = (profile if profile is not None else APP_PROFILE).strip().lower() or "standalone"
    if prof not in VALID_PROFILES:
        raise ValueError(f"Unknown APP_PROFILE {prof!r}; expected one of {VALID_PROFILES}")

    base = _PROFILE_PRESETS[prof]
    env_history = _optional_bool_env("ENABLE_HISTORY")
    env_ui = _optional_bool_env("ENABLE_UI")

    resolved_history = (
        enable_history
        if enable_history is not None
        else (env_history if env_history is not None else base.enable_history)
    )
    resolved_ui = (
        enable_ui
        if enable_ui is not None
        else (env_ui if env_ui is not None else base.enable_ui)
    )

    return AppFeatures(
        profile=prof,
        enable_auth=base.enable_auth,
        enable_ui=resolved_ui,
        enable_history=resolved_history,
        enable_desktop=base.enable_desktop,
        enable_nodes_api=base.enable_nodes_api,
    )

# ── Auth ──────────────────────────────────────────────────────────────────────
# The single dashboard user. Seeded into SQLite by seed.py / on startup.
ADMIN_USERNAME: str = os.getenv("ADMIN_USERNAME", "")
ADMIN_PASSWORD: str = os.getenv("ADMIN_PASSWORD", "")

DB_PATH: str = _resolve_db_path(os.getenv("DB_PATH", "data/dashboard.db"))
SESSION_TTL_SECONDS: int = int(os.getenv("SESSION_TTL_SECONDS", 7 * 24 * 3600))

# Cost of turning the password into a verifier. This is also exactly what an
# eavesdropper must pay per password guess, so raise it if login feels fast.
# The browser computes it too, so it is a UX/security trade: ~1s on a laptop.
PBKDF2_ITERATIONS: int = int(os.getenv("PBKDF2_ITERATIONS", 300_000))

# How far a request timestamp may drift from server time before it is refused.
SIGNATURE_WINDOW_SECONDS: int = int(os.getenv("SIGNATURE_WINDOW_SECONDS", 120))

LOGIN_MAX_FAILURES: int = int(os.getenv("LOGIN_MAX_FAILURES", 5))
LOGIN_WINDOW_SECONDS: int = int(os.getenv("LOGIN_WINDOW_SECONDS", 300))

# Terminating host processes from a browser is the one destructive thing this
# app can do. Off by default; opt in only if you trust the network path.
ALLOW_PROCESS_KILL: bool = os.getenv("ALLOW_PROCESS_KILL", "false").lower() == "true"

# Root filesystem to report disk usage for. In Docker this is set to the
# path where the host's root filesystem is bind-mounted (see docker-compose.yml).
DISK_PATH: str = os.getenv("DISK_PATH", _default_disk_path())

# ── History ───────────────────────────────────────────────────────────────────
# How long metrics history is kept (days, >= 1). The 1-minute window is min(7, this).
HISTORY_RETENTION_DAYS: int = max(1, int(os.getenv("HISTORY_RETENTION_DAYS", "90")))

# Where Docker keeps per-container metadata (in Docker: under the /host mount).
DOCKER_CONTAINERS_DIR: str = os.getenv("DOCKER_CONTAINERS_DIR", "/var/lib/docker/containers")

# Windows process grouping mode: "app" (executable/app name, default) or "user" (user-<username>).
WINDOWS_PROCESS_GROUPING: str = os.getenv("WINDOWS_PROCESS_GROUPING", "app").strip().lower()

# Optional rotating log file path (relative paths resolve against BASE_DIR).
# When running windowless (e.g. pythonw.exe / Windows Task Scheduler), defaults to data/dashboard.log.
_raw_log_file: str = os.getenv("LOG_FILE", "").strip()
LOG_FILE: str = _resolve_db_path(_raw_log_file) if _raw_log_file else ""
DEFAULT_LOG_FILE: str = str(BASE_DIR / "data" / "dashboard.log")
