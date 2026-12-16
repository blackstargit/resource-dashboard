"""
app/core/telemetry.py
=====================
Shared telemetry hub that collects host metrics on a single background producer
thread and fans snapshots out to bounded per-subscriber queues.

When no subscribers are active the producer thread exits (zero idle CPU).
On-demand callers (`get_snapshot`) reuse the latest cached snapshot when fresh.
"""
import queue
import threading
import time
from typing import Any, Callable, Iterable
import uuid

from app.collectors.registry import CollectorRegistry, build_default_registry
from app.core import config
from app.core.logging import get_logger

logger = get_logger("core.telemetry")

MIN_INTERVAL: float = 0.25
MAX_INTERVAL: float = 10.0
DEFAULT_INTERVAL: float = 1.0

# Scheduling tolerance so OS timer jitter does not defer delivery by a full tick.
_DELIVERY_TOLERANCE: float = 0.02


class Subscription:
    """Bounded single-slot subscription handle returned by TelemetryHub.subscribe."""

    def __init__(
        self,
        sub_id: str,
        interval: float,
        callback: Callable[[dict[str, Any]], None] | None = None,
        topics: frozenset[str] | None = None,
    ) -> None:
        self.id: str = sub_id
        self.interval: float = interval
        self.topics: frozenset[str] | None = topics
        self.last_sent: float | None = None
        self._callback: Callable[[dict[str, Any]], None] | None = callback
        self._queue: queue.Queue[dict[str, Any] | None] = queue.Queue(maxsize=1)
        self._lock = threading.Lock()
        self._closed: bool = False

    @property
    def closed(self) -> bool:
        """True once the subscription has been closed or unsubscribed."""
        return self._closed

    def push(self, snapshot: dict[str, Any]) -> None:
        """Insert the latest snapshot, dropping any stale unread item."""
        with self._lock:
            if self._closed:
                return
            while True:
                try:
                    self._queue.put_nowait(snapshot)
                    return
                except queue.Full:
                    try:
                        self._queue.get_nowait()
                    except queue.Empty:
                        pass

    def get(self, timeout: float | None = None) -> dict[str, Any] | None:
        """Wait up to `timeout` seconds for the next snapshot.

        Returns None on timeout or when the subscription is closed. Callers can
        distinguish the two cases via `sub.closed`.
        """
        if self._closed:
            return None
        try:
            item = self._queue.get(timeout=timeout)
        except queue.Empty:
            return None
        if item is None:
            return None
        return item

    def close(self) -> None:
        """Mark closed and push a sentinel so any blocked `get()` wakes immediately."""
        with self._lock:
            if self._closed:
                return
            self._closed = True
            while True:
                try:
                    self._queue.put_nowait(None)
                    return
                except queue.Full:
                    try:
                        self._queue.get_nowait()
                    except queue.Empty:
                        pass


class TelemetryHub:
    """Single-producer telemetry fan-out hub with cached on-demand snapshots."""

    def __init__(
        self,
        registry: CollectorRegistry | None = None,
        node_id: str | None = None,
    ) -> None:
        self.registry: CollectorRegistry = (
            registry if registry is not None else build_default_registry()
        )
        self.node_id: str = node_id if node_id else config.NODE_ID

        self._collect_lock = threading.Lock()
        self._latest_lock = threading.Lock()
        self._latest: dict[str, Any] | None = None
        self._latest_mono: float = 0.0

        self._sub_lock = threading.Lock()
        self._cond = threading.Condition(self._sub_lock)
        self._subs: dict[str, Subscription] = {}
        self._thread: threading.Thread | None = None
        self._generation: int = 0
        self._active_gen: int = 0

    def capabilities(self) -> dict[str, bool]:
        """Return host monitoring capabilities reported by the registry."""
        return self.registry.capabilities()

    def _collect_unlocked(self) -> dict[str, Any]:
        """Collect and cache one snapshot. Caller must hold `_collect_lock`."""
        snapshot: dict[str, Any] = {
            **self.registry.collect_all(),
            "node_id": self.node_id,
            "timestamp": time.time(),
        }
        now_mono = time.monotonic()
        with self._latest_lock:
            self._latest = snapshot
            self._latest_mono = now_mono
        return snapshot

    def _collect_and_store(self) -> dict[str, Any]:
        with self._collect_lock:
            return self._collect_unlocked()

    def _collect_subset_and_store(self, topics: Iterable[str]) -> dict[str, Any]:
        with self._collect_lock:
            partial: dict[str, Any] = {
                **self.registry.collect_subset(topics),
                "node_id": self.node_id,
                "timestamp": time.time(),
            }
            return partial

    def get_snapshot(self, max_age: float = 1.0) -> dict[str, Any]:
        """Return a recent cached snapshot or collect a fresh one."""
        if max_age > 0:
            with self._latest_lock:
                if (
                    self._latest is not None
                    and (time.monotonic() - self._latest_mono) <= max_age
                ):
                    return dict(self._latest)

        with self._collect_lock:
            if max_age > 0:
                with self._latest_lock:
                    if (
                        self._latest is not None
                        and (time.monotonic() - self._latest_mono) <= max_age
                    ):
                        return dict(self._latest)
            return dict(self._collect_unlocked())

    def subscribe(
        self,
        interval: float = DEFAULT_INTERVAL,
        callback: Callable[[dict[str, Any]], None] | None = None,
        topics: Iterable[str] | None = None,
    ) -> Subscription:
        """Register a subscriber, starting the producer thread if needed.

        Pass `topics` (e.g. `{"network"}` or `{"cpu", "ram"}`) to avoid polling
        unrelated collectors when only lightweight desktop widgets are active.
        """
        raw = DEFAULT_INTERVAL if interval is None else float(interval)
        clamped = max(MIN_INTERVAL, min(MAX_INTERVAL, raw))
        topic_set = frozenset(topics) if topics is not None else None
        sub = Subscription(
            sub_id=uuid.uuid4().hex,
            interval=clamped,
            callback=callback,
            topics=topic_set,
        )

        with self._cond:
            self._subs[sub.id] = sub
            needs_thread = (
                self._thread is None
                or not self._thread.is_alive()
                or self._active_gen != self._generation
            )
            if needs_thread:
                self._generation += 1
                self._active_gen = self._generation
                thread = threading.Thread(
                    target=self._run,
                    args=(self._active_gen,),
                    name="telemetry-hub",
                    daemon=True,
                )
                self._thread = thread
                thread.start()
            self._cond.notify_all()

        return sub

    def unsubscribe(self, sub: Subscription) -> None:
        """Remove and close `sub`; stop the producer thread when no subscribers remain."""
        with self._cond:
            removed = self._subs.pop(sub.id, None)
            if not self._subs:
                self._generation += 1
            self._cond.notify_all()

        if removed is not None:
            removed.close()
        else:
            sub.close()

    def subscriber_count(self) -> int:
        """Return the number of currently active subscribers."""
        with self._cond:
            return len(self._subs)

    def is_running(self) -> bool:
        """Return True when the background producer thread is alive."""
        with self._cond:
            return self._thread is not None and self._thread.is_alive()

    def stop(self, timeout: float = 5.0) -> None:
        """Close all active subscriptions and join the producer thread."""
        with self._cond:
            self._generation += 1
            subs = list(self._subs.values())
            self._subs.clear()
            thread = self._thread
            self._cond.notify_all()

        for sub in subs:
            sub.close()

        if thread is not None and thread is not threading.current_thread():
            thread.join(timeout=timeout)

    def _run(self, gen: int) -> None:
        try:
            while True:
                with self._cond:
                    if self._generation != gen or not self._subs:
                        return
                    now_mono = time.monotonic()
                    due_subs = [
                        sub
                        for sub in self._subs.values()
                        if sub.last_sent is None
                        or (now_mono - sub.last_sent) >= (sub.interval - _DELIVERY_TOLERANCE)
                    ]
                    if not due_subs:
                        next_wait = min(
                            max(0.0, sub.interval - (now_mono - sub.last_sent))
                            for sub in self._subs.values()
                            if sub.last_sent is not None
                        )
                        min_interval = min(sub.interval for sub in self._subs.values())
                        self._cond.wait(timeout=min(next_wait, min_interval))
                        continue

                # Collect outside `_sub_lock` so subscribe/unsubscribe never block.
                needs_all = any(sub.topics is None for sub in due_subs)
                wanted: set[str] = set()
                if needs_all:
                    snapshot = self._collect_and_store()
                else:
                    for sub in due_subs:
                        if sub.topics:
                            wanted.update(sub.topics)
                    snapshot = self._collect_subset_and_store(wanted)
                delivered_mono = time.monotonic()

                with self._cond:
                    if self._generation != gen or not self._subs:
                        return
                    active_due = [
                        sub
                        for sub in self._subs.values()
                        if (
                            sub.last_sent is None
                            or (delivered_mono - sub.last_sent) >= (sub.interval - _DELIVERY_TOLERANCE)
                        )
                        and (
                            needs_all
                            or (sub.topics is not None and sub.topics.issubset(wanted))
                        )
                    ]
                    for sub in active_due:
                        sub.last_sent = delivered_mono

                for sub in active_due:
                    if sub.closed:
                        continue
                    if sub.topics is None:
                        payload = dict(snapshot)
                    else:
                        payload = {
                            "node_id": snapshot["node_id"],
                            "timestamp": snapshot["timestamp"],
                        }
                        for key in sub.topics:
                            if key in snapshot:
                                payload[key] = snapshot[key]
                    if sub._callback is not None:
                        try:
                            sub._callback(payload)
                        except Exception:
                            logger.exception(
                                "Telemetry subscriber %s callback failed", sub.id
                            )
                    sub.push(payload)
        except Exception:
            logger.exception("TelemetryHub producer loop crashed unexpectedly")
        finally:
            with self._cond:
                if self._thread is threading.current_thread():
                    self._thread = None
