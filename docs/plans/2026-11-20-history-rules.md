# History Retention + Project Rules Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax. The user authorized commits on branch `improvement/history` (both repos), one commit per task; never push. Delete this plan when done (CLAUDE.md).

**Goal:** Make history retention a `.env` setting, and replace `PROJECT_MAP` with project rules managed from the UI — assignable straight from the live process table or added by hand.

**Architecture:** `HISTORY_RETENTION_DAYS` drives rollup/retention and a new `all` range. One SQLite table `hist_rules` holds two rule kinds: **group** rules (cgroup group → project) are applied at *query* time, so they relabel all stored history and are reversible; **command** rules (command-line substring → project) are applied by the sampler at *sample* time, so they affect new data only. The live process list gains `group`/`project`/`cmdline` so the UI can show and assign. Three signed endpoints manage rules.

**Tech Stack:** unchanged (FastAPI, sqlite3, psutil; React 19, RTK Query). No new dependencies.

**Spec:** none by decision (CLAUDE.md); design approved in chat on 2026-11-20 and recorded under Decisions.

## Status (paused 2026-11-20)

Tasks 1–4 done and reviewed (parent `6c17cc5`, `2ebd5b3`, `80d3b55`, `561da62`, `173b2fb`; frontend `f194534`, `ecc8bb7`). **Next:** Task 5, then the final whole-branch review (parent from `61b4b94`, frontend from `2dc4a11`) and one fix wave. The parent's `frontend` submodule pointer is not bumped yet (Task 5 does it).

## Decisions (approved in chat)

- `HISTORY_RETENTION_DAYS` in `.env` (default `90`), passed through `docker-compose.yml`. The 1-minute window stays 7 days (`FINE_DAYS = min(7, retention)`).
- Ranges: `1h`, `24h`, `7d`, `30d`, `all` (replaces `90d`). `all` spans the retention period. The UI labels it `All (N d)` and hides `7d`/`30d` when they exceed retention.
- `PROJECT_MAP` is removed everywhere (config, `.env.example`, compose, docs, tests). `DOCKER_CONTAINERS_DIR` stays.
- **Rules:** `kind ∈ {group, command}`, `match` (1–200 chars), `project` (1–64 chars), unique on `(kind, match)` (adding again updates the project).
  - **group**: `match` is a cgroup-derived group name (`llama-server`, `server`, `user-1000`…). Applied at query time: the display project is `COALESCE(rule.project, stored name)`, single hop. Affects all history.
  - **command**: `match` is a substring of the process command line. Applied by the sampler before cgroup attribution; **longest matching rule wins**. Affects data from the next sample onward.
  - Order of precedence for a process: command rule → group rule → group name.
- Merged projects: averages and hours stay exact (they are additive); peaks are the max of the members' peaks (documented limitation).
- Live process table: a **Project** column plus an **Assign** action. It opens a small dialog with a project name input (datalist of known projects) and a choice of "Whole group `<group>` — includes past history" or "Command contains `[prefilled with process name, editable]` — from now on".
- History page: a **Project rules** section that lists rules (kind, match, project, delete) and has an add form.
- No per-user sessions feature (user declined).

## Global Constraints

- No new Python or npm dependencies.
- Tests are plain assert scripts: `uv run python -m tests.test_history`, `uv run python -m tests.test_auth`.
- Rule input is validated server-side (Pydantic: `kind` Literal, `match` 1–200, `project` 1–64, stripped, non-blank). All SQL is parameterized.
- The live stream's collectors keep their shared delta state untouched; the sampler keeps its own baselines.
- Local verification runs only on port 8202 with a scratch `DB_PATH` and `ADMIN_USERNAME=tester ADMIN_PASSWORD=tester-password-123`. Never read `.env`/`data/`, never touch port 8200 or Docker.

## Review Focus

1. A group rule added or removed → History totals/series/process drill-down re-label immediately, and stored data is unchanged (test).
2. Two groups merged into one project in the same bucket → their averages add, no double rows (test).
3. A command rule added while the sampler runs → processes already cached get re-resolved within a minute (test via the cache-invalidation seam).
4. Retention set below 7 → rollup still sane (`FINE_DAYS = min(7, retention)`); `all` bucket stays a multiple of 900 (test).
5. Stale `localStorage` range `90d` from the previous build → the UI falls back to the default range, no crash.

---

### Task 1: Retention setting + `all` range (backend)

**Files:** Modify `app/core/config.py`, `app/history/store.py`, `app/routers/history.py`, `.env.example`, `docker-compose.yml`, `tests/test_history.py`

**Interfaces:**
- `config.HISTORY_RETENTION_DAYS: int` (env, default 90, clamped to ≥ 1).
- `store.retention_days() -> int`; `FINE_DAYS` becomes derived as `min(7, retention)` inside `rollup`. Tests must be able to override retention (read config at call time, not import time).
- `RANGES` keys: `1h`, `24h`, `7d`, `30d`, `all`. `all` → span `retention*86400`, bucket `max(900, ceil(span / 360 / 900) * 900)` (90 days → 21600, as before).
- `query_history(...)` response adds `"retention_days"`. Router `Range = Literal["1h","24h","7d","30d","all"]`.

- [ ] Failing tests: retention override (e.g. 30) → `rollup` deletes rows older than 30 days; `RANGES`/bucket for `all` at 90 → (7776000, 21600) and at 30 → bucket multiple of 900; retention 3 → rows newer than 3 days are not rolled up into 900-s rows prematurely (fine window = 3 days); response carries `retention_days`.
- [ ] Implement; update `.env.example` (commented `HISTORY_RETENTION_DAYS=90`) and compose `HISTORY_RETENTION_DAYS: ${HISTORY_RETENTION_DAYS:-90}`.
- [ ] `history ok`, `auth ok`; commit `feat(history): configurable retention and an "all" range`.

### Task 2: Rules store + query-time group mapping; remove `PROJECT_MAP` (backend)

**Files:** Modify `app/history/store.py`, `app/history/projects.py`, `app/core/config.py`, `.env.example`, `docker-compose.yml`, `tests/test_history.py`

**Interfaces:**
- Table `hist_rules (id INTEGER PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN ('group','command')), match TEXT NOT NULL, project TEXT NOT NULL, UNIQUE (kind, match))`, created by `init_history()`.
- `store.list_rules() -> list[dict]` (`id, kind, match, project`, ordered by kind, match) — cached in-process, cache dropped by `add_rule`/`delete_rule`.
- `store.add_rule(kind: str, match: str, project: str) -> dict` (upsert on `(kind, match)`, returns the row).
- `store.delete_rule(rule_id: int) -> bool`.
- `query_history` projects/totals and `query_processes` group by the display project `COALESCE(group rule project, stored name)`; `query_processes(project=...)` matches on the display project.
- `projects.resolve_project(pid) -> str` returns the cgroup-derived group only (no mapping). `parse_project_map`, `config.PROJECT_MAP` and the `PROJECT_MAP` env/compose/.env.example entries are deleted.

- [ ] Failing tests: add/list/upsert/delete rules; group rule `a → x` makes `query_history` series and totals report `x` (values = a's), removing it restores `a`; two groups `a`, `b` → `x` in the same bucket → one `x` row with summed `cpu_avg`; `query_processes("…","x")` returns processes of both `a` and `b`; stored `hist_project` rows unchanged. Replace the old `PROJECT_MAP` test.
- [ ] Implement.
- [ ] `history ok`, `auth ok`; commit `feat(history): project rules with query-time group mapping; drop PROJECT_MAP`.

### Task 3: Command rules in the sampler, live process project info, rules API, docs (backend)

**Files:** Modify `app/history/projects.py`, `app/history/sampler.py`, `app/collectors/processes.py`, `app/routers/history.py`, `README.md`, `CLAUDE.md`, `tests/test_history.py`

**Interfaces:**
- `projects.command_project(cmdline: str, rules: list[dict]) -> str | None` — longest `command` rule whose `match` is a substring of `cmdline`.
- `projects.describe(pid: int, cmdline: str, rules: list[dict]) -> dict` → `{"group": <cgroup name>, "project": <command rule → group rule → group>}`.
- Sampler: a new process's stored project = `command_project(...)` or its group. Each minute it re-reads `store.list_rules()`; if the command rules changed, it drops cached project attributions so they're re-resolved next tick. The cmdline is read once per new pid (`" ".join(proc.cmdline())`; AccessDenied → name).
- `get_top_processes` items gain `group`, `project`, `cmdline` (≤ 300 chars) for the returned top N only.
- Endpoints (signed by the existing middleware): `GET /api/v1/history/rules` → list; `POST /api/v1/history/rules` body `{kind, match, project}` → rule (422 on invalid); `DELETE /api/v1/history/rules/{rule_id}` → 204, 404 if missing.
- Docs: README (endpoints, `HISTORY_RETENTION_DAYS`, remove `PROJECT_MAP`), CLAUDE.md History paragraph (rules: kinds, precedence, query-time vs sample-time, retention setting).

- [ ] Failing tests: `command_project` longest-match and no-match; `describe` precedence (command > group rule > group); sampler re-resolves cached projects after a command rule is added (drive the collector's reload seam directly).
- [ ] Implement; verify the endpoints natively (401 unsigned; handler-level 422 for bad input; add/list/delete round trip).
- [ ] `history ok`, `auth ok`; commit `feat(history): command rules, process project info and rules API`.

### Task 4: History page — `all` range and Project rules section (frontend)

**Files (frontend repo):** Modify `src/types.ts`, `src/store/api.ts`, `src/components/history/HistoryPage.tsx`, `src/components/HistoryCard.tsx` (only if types require); Create `src/components/history/ProjectRules.tsx`

**Interfaces:**
- `HistoryRange = "1h" | "24h" | "7d" | "30d" | "all"`; `HistoryResponse.retention_days: number`; `ProjectRule {id, kind: "group" | "command", match, project}`; `TopProcess` gains `group: string`, `project: string`, `cmdline: string`.
- RTK: `getRules` (tag `Rules`), `addRule`, `deleteRule`. Both mutations invalidate `Rules`, the history queries, and the process list so the UI relabels immediately (add `History` to the history query tags).
- Range buttons: `1h 24h 7d 30d All (N d)`, hiding 7d/30d when > retention. An unknown stored range (e.g. old `90d`) falls back to `24h`.
- `ProjectRules`: table (kind, match → project, delete) and an add form (kind select, match input, project input with a datalist of known projects from `totals` + rules), with a one-line explanation of group (all history) vs command (from now on).

- [ ] Implement; `pnpm build && pnpm lint`; browser check on the scratch server (add/delete rule relabels charts and table; `all` label shows retention).
- [ ] Commit (frontend) `feat: project rules on the History page and an "all" range`.

### Task 5: Assign from the live process table (frontend)

**Files (frontend repo):** Modify `src/components/ProcessTable.tsx`; Create `src/components/AssignProject.tsx`

- Project column (shows `project`; shows `group` underneath when they differ), and an **Assign** button per row that opens `AssignProject`: a project input with a datalist of known projects (rules + projects in the current list), a radio choice — "Whole group `<group>` — includes past history" (kind `group`, match `group`) / "Command contains `[name]` — from now on" (kind `command`, editable match prefilled with the process name; the full cmdline shown as a hint), Save/Cancel, an error message on failure, and keyboard support (Esc closes, focus to the input).
- [ ] Implement; `pnpm build && pnpm lint`; browser check at desktop and 390 px (assign by group → History relabels; assign by command → rule appears in Project rules).
- [ ] Commit (frontend) `feat: assign processes to projects from the live table`; then parent repo `chore: update frontend (project rules)` staging only `frontend`.
