"""
AI Resource Monitor - Entry Point
================================
Start the server:         python main.py
Windowless / headless:    pythonw main.py
Windows GUI tray app:     pythonw tray.py
Reload dev mode:          uvicorn main:app --reload
"""
import uvicorn

from app.core.logging import is_windowless, setup_logging

# Capture windowless state before setup_logging() replaces None stdio streams.
_WINDOWLESS = is_windowless()
setup_logging()

from app.app import create_app  # noqa: E402
from app.core.config import HOST, PORT  # noqa: E402

# Module-level app lets uvicorn --reload discover the instance directly.
app = create_app()

if __name__ == "__main__":
    # When running without a console (pythonw.exe / Task Scheduler), pass
    # log_config=None so uvicorn routes logs through the configured rotating file handler.
    run_kwargs = {"log_config": None} if _WINDOWLESS else {}
    uvicorn.run(app, host=HOST, port=PORT, reload=False, **run_kwargs)
