"""
Resource Dashboard — Windows System Tray Entry Point
====================================================
Launch silently (no console window):  pythonw tray.py
Launch & open browser immediately:    pythonw tray.py --open
"""
import argparse

from app.win_tray import run_tray


def main() -> None:
    parser = argparse.ArgumentParser(description="Resource Dashboard Windows system tray launcher")
    parser.add_argument(
        "--open",
        action="store_true",
        help="Open the dashboard in the default browser once the server is ready.",
    )
    args = parser.parse_args()
    raise SystemExit(run_tray(open_browser=args.open))


if __name__ == "__main__":
    main()
