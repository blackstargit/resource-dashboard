"""
app/desktop/setup_cli.py
========================
Headless setup helpers invoked by `tray.py` CLI flags (`--seed`, `--check-user`)
during Windows installation and in-place upgrades.

Secrets (ADMIN_USERNAME, ADMIN_PASSWORD) are accepted only via environment
variables and written exclusively as a PBKDF2 verifier in SQLite — never stored
in `config.env`.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import tempfile

from app.core import auth, config
from app.core.logging import get_logger, setup_logging

logger = get_logger("desktop.setup_cli")

_FORBIDDEN_CONFIG_KEYS = frozenset({"ADMIN_USERNAME", "ADMIN_PASSWORD"})

DESKTOP_CONFIG_DEFAULTS: dict[str, str] = {
    "HOST": "127.0.0.1",
    "PORT": "8202",
    "SESSION_TTL_SECONDS": "31536000",
    "APP_PROFILE": "desktop",
}


def write_config_env(
    config_path: Path,
    updates: dict[str, str] | None = None,
    *,
    apply_defaults: bool = True,
) -> Path:
    """Atomically create or update a non-secret `config.env` file, preserving existing keys."""
    incoming = {k.strip(): str(v).strip() for k, v in (updates or {}).items() if k.strip()}
    bad = _FORBIDDEN_CONFIG_KEYS.intersection(incoming)
    if bad:
        raise ValueError(f"Refusing to persist secret keys in config.env: {sorted(bad)}")

    lines: list[str] = []
    existing_keys: dict[str, int] = {}

    if config_path.is_file():
        lines = config_path.read_text(encoding="utf-8").splitlines()
        for idx, raw in enumerate(lines):
            stripped = raw.strip()
            if not stripped or stripped.startswith("#") or "=" not in stripped:
                continue
            key = stripped.split("=", 1)[0].strip()
            if key in _FORBIDDEN_CONFIG_KEYS:
                lines[idx] = ""
                continue
            existing_keys[key] = idx
    else:
        lines = [
            "# Resource Dashboard desktop configuration (non-secret settings).",
            "# Password verifier and sessions live in data/dashboard.db.",
        ]

    merged: dict[str, str] = {}
    if apply_defaults:
        for k, v in DESKTOP_CONFIG_DEFAULTS.items():
            if k not in existing_keys:
                merged[k] = v
    merged.update(incoming)

    for key, value in merged.items():
        rendered = f"{key}={value}"
        if key in existing_keys:
            lines[existing_keys[key]] = rendered
        else:
            existing_keys[key] = len(lines)
            lines.append(rendered)

    config_path.parent.mkdir(parents=True, exist_ok=True)
    payload = "\n".join(line for line in lines if line != "") + "\n"

    fd, tmp_name = tempfile.mkstemp(prefix=".config.", suffix=".tmp", dir=str(config_path.parent))
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as fh:
            fh.write(payload)
        os.replace(tmp_name, config_path)
    except BaseException:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise

    return config_path


def has_seeded_user() -> bool:
    """Return True if SQLite already contains the seeded single admin user."""
    try:
        auth.init_db()
        return auth.get_user() is not None
    except Exception as exc:
        logger.error("Failed checking seeded user: %s", exc)
        return False


def _read_seed_file(seed_file: Path) -> tuple[str | None, str | None, int | None]:
    """Read temporary installer seed JSON and best-effort remove it immediately."""
    try:
        raw = json.loads(seed_file.read_text(encoding="utf-8"))
    finally:
        try:
            seed_file.unlink(missing_ok=True)
        except OSError:
            pass
    if not isinstance(raw, dict):
        raise ValueError("Seed file must contain a JSON object.")
    username = str(raw.get("username", "")).strip() or None
    password = str(raw.get("password", "")) or None
    raw_port = raw.get("port")
    port = int(raw_port) if raw_port is not None and str(raw_port).strip() != "" else None
    return username, password, port


def run_seed_cli(port: int | None = None, seed_file: Path | None = None) -> int:
    """
    Seed the desktop install from ADMIN_USERNAME/ADMIN_PASSWORD env vars (or a
    short-lived installer JSON `--seed-file`) and write non-secret desktop
    defaults into `DATA_DIR/config.env`.

    If credentials are omitted and a user already exists (e.g. an upgrade that
    only updates port/defaults), the existing user and sessions are preserved.
    """
    setup_logging(log_file=config.LOG_FILE or config.DEFAULT_LOG_FILE)

    username = os.getenv("ADMIN_USERNAME", "").strip() or None
    password = os.getenv("ADMIN_PASSWORD", "") or None

    if seed_file is not None:
        try:
            f_user, f_pass, f_port = _read_seed_file(seed_file)
            if f_user:
                username = f_user
            if f_pass:
                password = f_pass
            if port is None and f_port is not None:
                port = f_port
        except Exception as exc:
            logger.error("Failed reading seed file %s: %s", seed_file, exc)
            return 2

    updates: dict[str, str] = {}
    if port is not None:
        if not (1 <= port <= 65535):
            logger.error("Invalid port for --seed: %s", port)
            return 2
        updates["PORT"] = str(port)

    try:
        cfg_path = write_config_env(config.DATA_DIR / "config.env", updates, apply_defaults=True)
        logger.info("Updated desktop config at %s", cfg_path)
    except Exception as exc:
        logger.exception("Failed writing config.env: %s", exc)
        return 1

    try:
        result = auth.seed_admin(username=username, password=password)
        logger.info("Seed result: %s", result)
        return 0
    except SystemExit as exc:
        logger.error("Seed validation failed: %s", exc)
        return 2
    except Exception as exc:
        logger.exception("Unexpected error during --seed: %s", exc)
        return 1
