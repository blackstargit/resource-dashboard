"""
Resource Dashboard — Windows System Tray Entry Point
====================================================
Launch silently (no console window):  pythonw tray.py
Launch & open browser immediately:    pythonw tray.py --open
Installer / updater helpers:          --seed [--port N], --check-user, --quit
"""
import argparse
import os


def main() -> None:
    parser = argparse.ArgumentParser(description="Resource Dashboard Windows system tray launcher")
    parser.add_argument(
        "--open",
        action="store_true",
        help="Open the dashboard in the default browser once the server is ready.",
    )
    parser.add_argument(
        "--data-dir",
        default=None,
        help="Override the writable data directory (config.env, SQLite DB, logs).",
    )
    parser.add_argument(
        "--seed",
        action="store_true",
        help="Seed admin user from ADMIN_USERNAME/ADMIN_PASSWORD env vars and update config.env, then exit.",
    )
    parser.add_argument(
        "--port",
        type=int,
        default=None,
        help="Optional port to write to config.env when used with --seed.",
    )
    parser.add_argument(
        "--seed-file",
        default=None,
        help="Optional temporary JSON file with {username, password, port} for --seed (deleted after read).",
    )
    parser.add_argument(
        "--check-user",
        action="store_true",
        help="Exit 0 if an admin user is already seeded in SQLite, 1 otherwise.",
    )
    parser.add_argument(
        "--quit",
        action="store_true",
        help="Gracefully stop any running Resource Dashboard tray instance and wait for exit.",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=8.0,
        help="Maximum seconds for --quit to wait for graceful shutdown (default: 8.0).",
    )
    parser.add_argument(
        "--version",
        action="store_true",
        help="Print the application version and exit.",
    )
    args = parser.parse_args()

    # Apply --data-dir before importing app.core.config so DATA_DIR/CONFIG_FILE resolve against it.
    if args.data_dir:
        os.environ["RESOURCE_DASHBOARD_DATA_DIR"] = args.data_dir

    if args.version:
        from app.core.config import APP_VERSION
        print(APP_VERSION)
        raise SystemExit(0)

    if args.quit:
        from app.desktop.tray import quit_running_tray
        raise SystemExit(0 if quit_running_tray(timeout=args.timeout) else 1)

    if args.check_user:
        from app.desktop.setup_cli import has_seeded_user
        raise SystemExit(0 if has_seeded_user() else 1)

    if args.seed:
        from pathlib import Path
        from app.desktop.setup_cli import run_seed_cli
        seed_path = Path(args.seed_file) if args.seed_file else None
        raise SystemExit(run_seed_cli(port=args.port, seed_file=seed_path))

    from app.desktop.tray import run_tray
    raise SystemExit(run_tray(open_browser=args.open))


if __name__ == "__main__":
    main()
