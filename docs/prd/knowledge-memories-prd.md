# Beadboard M8 — Knowledge & Persistent Memories PRD

> Synthesized from Neon Technical Spike (`M8.S1` / `beadboard-c1j.1`) and Neon UI/UX Design (`M8.D1` / `beadboard-c1j.2`).

## 1. Beads (`bd` 1.4.0) Technical Ground Truth (`M8.S1`)

- **Storage Model**: Persistent memories live inside the Beads KV store under the reserved `memory.` prefix. A single `bd -C <repo> --readonly kv list --json` (with `BD_JSON_ENVELOPE=1`) returns **both** all memories (`memory.*` stripped) and all non-memory KV entries in one embedded-Dolt open.
- **Schema**: Strictly `key: String -> value: String` (sorted lexicographically; no tags, timestamps, or authors in `bd 1.4.0`). Optional per-repo `memories.budget-chars` config (`bd --readonly config get memories.budget-chars --json`) enforces a byte ceiling (`sum(len(key) + len(value))`), warning at ≥80% and refusing at ≥100% unless `--force` is passed.
- **CLI Edge Cases**:
  - `BD_JSON_ENVELOPE=1` is mandatory (bare mode injects `schema_version` directly into the flat KV map and clobbers a memory named `schema_version`).
  - Non-zero errors on `remember`, `forget`, `kv set`, `kv clear` are written to **stdout** as `{"data": {"error": "...", "hint": "..."}, "schema_version": 1}` with empty stderr (no `"ok": false`). `BdClient::run_json` must extract `data.error` + `data.hint` cleanly and classify budget refusals (`"use --force to override"`) as `BdError::MemoryBudgetExceeded`.
  - Leading-dash and space keys are valid; always pass `--key=<key>` via flag and `--` before positional arguments (`remember`, `recall`, `forget`, `kv get`, `kv set`, `kv clear`).
  - `forget` emits `"deleted": "true"` / `"found": "false"` as strings (unlike `recall`'s boolean `found`).
  - Single-word content without `--key` is rejected by `bd remember`.
- **Concurrency & Freshness**:
  - Memory/KV mutations are **not** emitted to `bd events tail`, and all commands open embedded Dolt — every call MUST serialize through `RepoActor`.
  - Refresh strategy: piggyback `list_knowledge` (+ `config_get("memories.budget-chars")`) on `refresh_project` (startup, `⌘R`, 180s periodic sync, 15s polling), update `UnifiedStore` immediately on in-app `remember`/`forget`, and trigger lightweight `refresh_project_memories` when switching to View 6 if stale (`> 15s`).

---

## 2. UX & Information Architecture (`M8.D1`)

- **Top Chrome Row 1 (`44px`)**: Add `6 Knowledge` to segmented view switcher (tighten tab padding `px_2`/`gap_1` so all 6 tabs fit cleanly at `1440×900` with sidebar + inspector). No count badge on Row 1 (preserve Focus's rose `Needs You` pill as the sole Row 1 attention badge). On View 6, `+ Create` adapts to `+ Remember` and the Issue Inspector toggle hides cleanly.
- **Contextual Row 2 (`38px`, zero 3rd chrome row)**: On View 6, Row 2 swaps in-place to: `Memories [N] | KV Store [M]` sub-tabs, instant search (`/`), `Grouped | Flat` toggle (All Projects with ≥2 repos), corpus size / budget readout (amber ≥80%, crimson ≥100%), and honest freshness indicator (`○ Synced 12s ago · Refresh` — never false `● Live`).
- **2-Column Resizable Split**: Auto-hide Issue Detail Inspector on View 6 (`effective_inspector_visible = inspector_visible && active_view != ActiveView::Knowledge`), giving `1220px` split via `h_resizable`:
  - **Left Pane (`340px` default, `260–480px`)**: Scrollable list with `ScrollHandle`, `.flex_none()` rows (`~56px`), prefix-styled monospace key + byte size, 2-line preview, `Grouped` (collapsible per-project headers with color dots & hover `+`) or `Flat` in All Projects.
  - **Right Pane (`flex_1`, `max_w(760px)` editorial measure)**: Sticky header (project pill, monospace key, char/byte count, `Copy`, `Copy CLI`, `Edit`, `Forget`), shared native Markdown renderer (`src/ui/markdown.rs`) with `Rendered | Raw` toggle.
- **Flows**:
  - **Inline Create/Edit**: Right pane switches to Editor mode (target project picker in All Projects, optional key with live auto-slug preview + single-word & overwrite hints, `Textarea` with `⌘Enter` save, live size/budget footer, ≥80% warning toast, inline **Save Anyway (`--force`)** recovery banner preserving editor text, dirty-state guard).
  - **Safe Forget**: In-place header confirmation (`Forget this memory? [Confirm Forget] [Cancel]`) + toast with **`Undo`** button.
  - **Read-Only `KV Store` Sub-Tab**: Displays non-`memory.*` keys with `Read-only` badge, `Copy Key`/`Copy Value`, and JSON pretty-printing (`Pretty | Raw`).
  - **`⌘K` Command Palette**: Adds `Go to Knowledge`, `Remember New Memory`, and `PaletteSection::Memories` fuzzy-searching across all enabled repos.

---

## 3. Phased Beads Tasks (`M8` / `beadboard-c1j`)

1. **`M8.1`** (Helium): `BdClient` + `RepoActor` KV/Memory support & real-`bd` integration tests.
2. **`M8.2`** (Helium): `UnifiedStore` knowledge cache, pure query/grouping/auto-slug/budget helpers & refresh lifecycle.
3. **`M8.3`** (Helium): Extract `src/ui/markdown.rs`, add `ActiveView::Knowledge` (`6`), contextual Row 2, 2-column Master-Detail reader, `KV Store` tab & empty states.
4. **`M8.4`** (Helium): Inline Create/Edit editor, `--force` budget recovery, inline Forget + Undo toast, `⌘K` Memories section, `?` Shortcut Help & keyboard/focus discipline.
5. **`M8.V`** (Helium): Headless Metal GPU visual verification (`1440×900` Light & Dark PNGs).
6. **`M8.R`** (Neon): Final Neon Review Gate before closing `M8`.
