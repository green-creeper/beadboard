# Beadboard — Technical PRD & Implementation Plan

> See also: [`docs/prd/ux-scenarios-and-flows.md`](ux-scenarios-and-flows.md) for detailed end-to-end user flows, WCAG AA contrast audit, error recovery states, and UI/UX recommendations.

## Goal Description

**Beadboard** is a native, GPU-accelerated desktop application built in Rust using **`gpui-kit` (`gpui 0.3.0` + `gpui-component 1.1.0`)** for browsing, triaging, and managing issues across multiple [Beads (`bd`)](https://github.com/gastownhall/beads) repositories simultaneously.

It synthesizes the strongest ideas from three proven Beads UIs into one fast, native, Linear-grade desktop workspace:
- From **`cngarrison/beads-tracker`**: Instant in-memory issue tree (1,000+ issues with zero `bd` calls per keystroke), real-time `bd events tail --follow` live updates, rich detail inspector with Markdown & multi-select, and clean native density.
- From **`CodeForBreakfast/beady-eye`**: Clean Rust collector architecture, cross-project bead identity (`BeadKey { project, id }`), safe `--flag=value` `bd` invocation, and strict graph/readiness semantics.
- From **`brendan-appstart/bead-me-up-scotty`**: Full multi-view visual workflow — **Kanban Board** with drag-and-drop, **Focus & Needs You** (`bd human`), **Interactive Dependency Graph**, **Epics & Insights**, custom status support (`bd statuses --json`), human-vs-agent attribution, and per-repo serialization for embedded Dolt safety.

---

## Core Architectural Decisions

- **Storage & Dolt Concurrency Model**: Beadboard treats `bd` (v1.4.0+) as the **single source of truth** and adds zero custom database schema. Because embedded Dolt is single-writer per database (even read-only `bd` commands can trigger compaction), Beadboard serializes all `bd` invocations **per repository** while running **different repositories in parallel**.
- **Team Delivery & Review Gate Workflow**: Helium subagents implement tasks; Neon subagents gate every phase epic (`M1.R`–`M6.R`) before closure. If Neon rejects, a new Helium fix task is created blocking `M*.R` and loops back to Neon for re-review.

---

## System Architecture

```mermaid
flowchart LR
    subgraph UI["GPUI Application (gpui-kit / gpui 0.3.0)"]
        SB["Project Sidebar\n(All Projects + Per-Repo)"]
        TB["Top Bar & Filters\n(Views 1-5, Search, ⌘K)"]
        V1["Tree List"]
        V2["Kanban Board"]
        V3["Focus & Needs You"]
        V4["Dependency Graph\n(GPUI Canvas)"]
        V5["Epics & Insights"]
        DI["Detail Inspector\n(Markdown, Deps, Comments)"]
    end

    subgraph State["In-Memory State (Zero CLI calls per keystroke)"]
        REG["WorkspaceRegistry\n(~/.config/beadboard/config.toml)"]
        STORE["UnifiedStore\n(HashMap<BeadKey, Bead>, Edges, Statuses)"]
        QUERY["ViewModel / Query Engine\n(Filter, Sort, Tree, Readiness, Metrics)"]
    end

    subgraph Backend["Async Beads Engine (Per-Repo Actors)"]
        ACTOR["RepoActor (1 per repo)\nSerialized bd Queue"]
        WATCH["EventsWatcher\nbd events tail --follow --json"]
        PROC["ProcessRegistry\nClean shutdown on quit"]
    end

    BD[("Local .beads/ Repos\nvia bd 1.4.0 CLI")]

    SB --> STORE
    TB --> QUERY
    STORE --> QUERY
    QUERY --> V1 & V2 & V3 & V4 & V5
    STORE --> DI
    DI -- "Mutations\n(create/update/close/comment/dep)" --> ACTOR
    V2 -- "Drag-and-drop\nstatus change" --> ACTOR
    V3 -- "bd human\nrespond/dismiss" --> ACTOR
    ACTOR <--> BD
    WATCH <--> BD
    WATCH -- "JournalEvent\n(seq, op, issue, dep)" --> STORE
    WATCH -.-> PROC
    REG --> ACTOR & WATCH
```

---

## Visual Design System & Color Coding (Light & Dark Parity)

Designed for crisp, distraction-free density inspired by Linear, Raycast, and modern macOS native apps. Beadboard respects the macOS system appearance by default and provides a one-click **Light / Dark / System** toggle in the status bar and `⌘K` palette.

### Surface & Border Palette

| Token | Light Mode | Dark Mode | Usage |
| :--- | :--- | :--- | :--- |
| `bg.canvas` | `#FFFFFF` | `#0E1015` | Main list / board / canvas backdrop |
| `bg.sidebar` | `#F6F7F9` | `#13161D` | Collapsible left project sidebar |
| `bg.surface` | `#FFFFFF` | `#181C25` | Cards, detail inspector, modal sheets |
| `bg.surface.hover` | `#F1F3F6` | `#1F2430` | Row hover, interactive controls |
| `bg.selected` | `#EBF2FF` | `#1B2845` | Active row / selected bead highlight |
| `border.subtle` | `#E5E7EB` | `#252A36` | 1px hairline pane dividers & card borders |
| `border.strong` | `#D1D5DB` | `#343B4D` | Focused inputs, active pills |
| `text.primary` | `#111827` | `#F3F4F6` | Titles, headings, active labels |
| `text.secondary` | `#4B5563` | `#9CA3AF` | Metadata, timestamps, closed titles |
| `text.muted` | `#6B7280` | `#8B94A5` | Bead IDs, ages, placeholders (WCAG AA ≥ 4.8:1; `#9CA3AF` reserved for disabled icons) |

### Understandable Semantic Status Color Coding

Every status pairs a **distinct geometric glyph** with a **semantic color** (accessible for color-vision deficiency and instantly scannable at high density):

| Status | Glyph | Light Glyph / Pill Text / Bg | Dark Glyph / Pill Text / Bg | Meaning |
| :--- | :---: | :--- | :--- | :--- |
| **`open` (Ready)** | `○` | `#0F766E` / `#0F766E` / `#F0FDFA` | `#2DD4BF` / `#5EEAD4` / `#132F2D` | Unblocked, ready to pick up |
| **`in_progress` / `hooked`** | `◐` | `#2563EB` / `#1D4ED8` / `#EFF6FF` | `#60A5FA` / `#93C5FD` / `#172554` | Actively being worked by human or agent |
| **`blocked`** | `⊘` | `#D97706` / `#B45309` / `#FFFBEB` | `#FBBF24` / `#FCD34D` / `#3B280E` | Blocked by status or unmet `blocks` dependency |
| **`deferred` (Backlog)** | `◌` | `#6366F1` / `#4F46E5` / `#EEF2FF` | `#A5B4FC` / `#C7D2FE` / `#1E1B4B` | Parked / scheduled for later |
| **`closed` (Done)** | `✓` | `#16A34A` / `#15803D` / `#F0FDF4` | `#4ADE80` / `#86EFAC` / `#122B1D` | Completed (row title muted to `text.secondary`, priority pill ghosted) |
| **`needs_you` (`bd human`)** | `●` | `#E11D48` / `#BE123C` / `#FFF1F2` | `#FB7185` / `#FDA4AF` / `#3B121D` | Agent flagged for human decision/input |
| **Custom Statuses** | `◈` | Mapped by `bd statuses` category (`active`→Teal, `wip`→Blue, `frozen`→Indigo, `done`→Green) | Same semantic hues tuned for WCAG AA contrast | Full support for project-defined workflows |

### Priority Badges, Visual Calm & Typography

| Priority | Active Badge Style (Light) | Active Badge Style (Dark) |
| :--- | :--- | :--- |
| **`P0` Critical** | Solid `#DC2626` text `#FFFFFF` (16px height, 10px semi-bold) | Solid `#DC2626` text `#FFFFFF` (WCAG AA 4.83:1, glare-free) |
| **`P1` High** | Soft `#FFF7ED` border `#FDBA74` text `#C2410C` | Soft `#3A1E0E` border `#9A3412` text `#FB923C` |
| **`P2` Medium** | Soft `#FEFCE8` border `#FDE047` text `#A16207` | Soft `#33290B` border `#854D0E` text `#FACC15` |
| **`P3` Low** | Soft `#F1F5F9` border `#CBD5E1` text `#475569` | Soft `#1E293B` border `#334155` text `#94A3B8` |
| **`P4` Backlog** | Ghost text `#6B7280` | Ghost text `#8B94A5` |

- **Visual Calm ("No P0 Red Wall")**: Closed items automatically downgrade to `text.secondary` titles and muted ghost priority pills (`text.muted`, hairline border, no red/orange fill) so open, in-progress, and blocked work stands out immediately.
- **2-Row Consolidated Top Chrome (≤ 74px)**:
  - **Row 1 (40px)**: Sidebar rail toggle (`⌘B`), Scope Breadcrumb (`◈ All Projects (N repos)` or `● SLAM`), Segmented View Switcher (`1 Tree` `2 Board` `3 Focus` `4 Graph` `5 Epics`), `+ Create`, `⌘K`, Inspector toggle (`⌘\`).
  - **Row 2 (34px)**: Compact filter dropdowns (`Status`, `Priority`, `Type`, `Label`, `Origin`), 1-click **Hide Closed** toggle, live count summary, and view-specific quick actions.
- **UI Font**: System UI (`SF Pro` on macOS) — 13px body, 12px dense rows (28px row height), 11px pills/badges, 15px detail titles.
- **Monospace Font**: `SF Mono` / `JetBrains Mono` with tabular numerals for bead IDs (`SLAM-886.7`), counts, and relative ages (`1h ago`).
- **Multi-Project Clarity**: Deterministic 8-color project dots (user-customizable). Single-project mode hides per-row project badges for maximum density; **All Projects** mode prefixes each row/card with the project's color dot (`● SLAM-886.7`) and renders cross-project dependencies with target color dot + `↗`.
- **Collapsible Sidebar Rail (`⌘B`)**: 220px expanded sidebar ↔ 44px monogram icon rail (`SL`, `BB`) with corner health dots (solid emerald `Live`, hollow `Polling`, amber/red `⚠ Error` — shape-encoded for colorblind safety) and top-right rose `Needs You` badge.

---

## Beads (`bd` 1.4.0) Integration & Data Model

### Safe CLI Adapter (`src/beads/client.rs`)
1. **Envelope Unwrapping**: Pass `BD_JSON_ENVELOPE=1` and unwrap both `{ "ok": true, "data": ... }` envelopes and bare JSON payloads cleanly.
2. **Argument Safety**:
   - Never invoke via shell (`/bin/sh`); always use `Command::new("bd")` with explicit arg vectors.
   - Validate all bead IDs (`!id.is_empty() && !id.starts_with('-')`).
   - Pass all user-supplied text via `--flag=value` (e.g., `--title=...`, `--description=...`, `--id=...`) so text starting with `-` is never parsed as a flag.
   - Set `BEADS_ACTOR` from user settings so human writes are cleanly distinguished from AI agent writes.
3. **Read Operations** (always with `-C <repo_path> --readonly`):
   - Initial full load: `bd -C <repo> --readonly list --json --limit 0 --all` (plus `--include-gates` when toggled).
   - Metadata discovery: `bd -C <repo> --readonly statuses --json` and `bd -C <repo> --readonly types --json`.
   - Full detail + comments: `bd -C <repo> --readonly show --json --include-comments --include-dependents --id=<id>`.
   - Dependency ID normalization: Strip `blocks:` / `blocked-by:` / `related-to:` / `replies-to:` prefixes from `depends_on_id`.
4. **Live Streaming (`src/beads/watcher.rs`)**:
   - Spawn one `bd -C <repo> events tail --follow --json --since=<seq>` per active repo.
   - Parse streaming JSON lines into `JournalEvent { seq, ts, op, issue_id, issue, dep }` and patch `UnifiedStore` incrementally.
   - Detect `events_journal_truncated` → automatically trigger a full `list` reload and reset checkpoint.
   - Fallback to configurable polling (15s) if `events-journal` is disabled, with a 1-click banner to enable it (`bd config set events-journal true`).
   - Periodic background sync (every 3 minutes) to catch out-of-band `bd dolt pull` updates.
   - Global `ProcessRegistry` ensures all `bd events tail` child processes are terminated cleanly on app exit.

---

## Proposed File & Module Structure

### Crate Root (`Cargo.toml`)
```toml
[package]
name = "beadboard"
version = "0.1.0"
edition = "2024"

[dependencies]
gpui-kit = "1.1.0"          # Re-exports gpui 0.3.0 + gpui-component 1.1.0 + assets
anyhow = "1"
chrono = { version = "0.4", features = ["serde"] }
directories = "6"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
smol = "2"
toml = "0.8"
tracing = "0.1"
tracing-subscriber = "0.3"
```

### Module Layout
- `src/config/mod.rs` — `~/.config/beadboard/config.toml` persistence, folder scanner, macOS GUI `PATH` resolution & `bd` version preflight.
- `src/beads/types.rs` — `BeadKey`, `Bead`, `BeadDetail`, `BeadComment`, `BeadDep`, `StatusDef`, `JournalEvent`, `BdError`.
- `src/beads/client.rs` — Safe `BdClient` CLI adapter.
- `src/beads/actor.rs` — Per-repo serialized `RepoActor` queue with transient Dolt lock backoff.
- `src/beads/watcher.rs` — `EventsWatcher` + global `ProcessRegistry`.
- `src/store/mod.rs` & `src/store/graph.rs` — `UnifiedStore`, `GraphIndex`, `QueryFilter`.
- `src/store/layout.rs` — Cycle-safe Sugiyama DAG layout engine.
- `src/ui/theme.rs` — WCAG AA Light/Dark `Theme` + `BeadPalette`.
- `src/ui/app_shell.rs` — 3-pane `h_resizable` shell, 2-row chrome, `ActivePane` focus manager, layered `Esc`.
- `src/ui/sidebar.rs` — Collapsible 220px ↔ 44px Multi-Project Sidebar.
- `src/ui/detail.rs` — Resizable Right Detail Inspector (Markdown, inline edits, Back/Forward, Find-in-details, deps, comments, Rose Action Banner).
- `src/ui/views/tree_view.rs` — View 1: Virtualized Hierarchical Tree List.
- `src/ui/views/board_view.rs` — View 2: Kanban Board + Drag-and-Drop.
- `src/ui/views/focus_view.rs` — View 3: Focus & Needs You (`bd human`).
- `src/ui/views/graph_view.rs` — View 4: Interactive GPUI `Canvas` Dependency Graph.
- `src/ui/views/epics_insights_view.rs` — View 5: Epics Progress & Insights Dashboard.
- `src/ui/modals/create_edit.rs` & `src/ui/modals/command_palette.rs` — Create/Edit modal (with draft preservation) & `⌘K` Command Palette.

---

## Phased Delivery Milestones (Tracked in Beads)

1. **M1 (`beadboard-9nf`)**: Project Scaffold & Beads Data Engine (`M1.1`–`M1.7` + `M1.R` Neon Gate).
2. **M2 (`beadboard-iwo`)**: App Shell, Design System, Multi-Project Sidebar, Tree View & Detail Inspector (`M2.1`–`M2.7` + `M2.R` Neon Gate).
3. **M3 (`beadboard-m1l`)**: Kanban Board & Optimistic Drag-and-Drop (`M3.1`–`M3.3` + `M3.R` Neon Gate).
4. **M4 (`beadboard-31p`)**: Focus View & Needs You (`bd human`) Triage (`M4.1`–`M4.2` + `M4.R` Neon Gate).
5. **M5 (`beadboard-cw5`)**: Interactive Dependency Graph Canvas (`M5.1`–`M5.3` + `M5.R` Neon Gate).
6. **M6 (`beadboard-3su`)**: Epics, Insights, Keyboard Polish & macOS Bundle (`M6.1`–`M6.3` + `M6.R` Neon Gate).

---

## Verification Plan

- **Unit tests** (`cargo test`): `beads::client`, `store::graph`, `store::layout`, `config`.
- **Integration tests** (`cargo test --test bd_integration`): real temp `bd init` repo CRUD + concurrent `RepoActor` serialization.
- **Static & Release Gates**: `cargo clippy --all-targets -- -D warnings`, `cargo build --release`, `scripts/bundle-macos.sh`.
- **Manual Verification**: Light & Dark mode visual audit across 2+ real `.beads/` repos, `<1s` live journal updates, all 5 views, keyboard-only navigation, and zero orphaned `bd events tail` processes on quit.
