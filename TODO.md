# TODO

Open work only. Finished items are deleted (git history keeps them). Tags:
`[next]` up next · `[later]` agreed but not scheduled · `[optional]` ·
`[decision]` blocked on a user decision.

---

## Features

### Process lifecycle tracking `[next]`

Pick a specific process and track it from start to end (CPU/RAM/GPU over its
whole lifetime, exit time/code), not just the live top-N snapshot that
`app/collectors/processes.py` gives today.

### Non-NVIDIA GPU live telemetry `[later]`

Expand GPU monitoring beyond `pynvml` (NVIDIA):
- **Linux:** add AMD (`sysfs` / `amdgpu` / ROCm) and Intel (`drm` / `i915` / `xe`) live load, VRAM, temperature, power, and clock metrics.
- **Windows:** add richer non-NVIDIA (AMD/Intel) live telemetry (temperature, power, clocks, and a fallback when Windows PDH GPU counters are disabled or unavailable so adapters don't degrade to static VRAM-only `N/A`).

---

## Cleanup

### Frontend dead files `[later]`

In the `frontend/` submodule (separate repo — commit and push there, then bump
the submodule pointer here):

- `src/assets/react.svg` is not imported anywhere — delete.
- `src/styles/index.css` and `src/styles/style.css` are one line each (the
  Tailwind import and the Google Fonts import); fold both into `styles.css` and
  drop the two extra imports in `src/main.tsx`.

### Live process table clipped at phone width `[later]`

At 390 px the live process table's filter tabs and CPU% column are clipped
inside the card (pre-existing, not from the history work).

### Pin the uv image in the Dockerfile `[optional]`

`COPY --from=ghcr.io/astral-sh/uv:latest` makes builds non-reproducible; pin a
version tag.

### Old DB still in git history `[optional]`

`data/dashboard.db` was committed in `d42154d` and pushed, then untracked. It
holds the PBKDF2 verifier, which is login-equivalent. Decided: untrack only, no
history rewrite. Rotating `ADMIN_PASSWORD` makes the leaked verifier useless.
