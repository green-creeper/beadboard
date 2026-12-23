# Beadboard — UI/UX Scenarios, User Flows & Design Recommendations

> Based on review of `docs/prd/technical-prd.md` and the reference screenshot (`SLAM — Beads`). Designed for native macOS/cross-platform GPUI density, keyboard-first speed, and visual calm across 1–20+ active Beads repositories.

---

## 1. Core User Scenarios & End-to-End Flows

### Flow A: First-Run Onboarding & Multi-Project Discovery
*Goal: Go from 0 configured repos to a live, populated multi-project workspace in under 15 seconds.*

- **Entry Point**: First launch with empty `~/.config/beadboard/config.toml` (no projects registered).
- **Step-by-Step Interactions**:
  1. **Zero-State Welcome Canvas** renders in the center pane (sidebar collapsed or showing a muted "No projects" rail):
     - Header: *"Connect your Beads repositories"* + subtle `bd v1.4.x detected` green pill (or missing-`bd` recovery card — see Section 4).
     - Primary CTA: **Scan Folder for Repos** (opens native OS folder picker; defaults to `~/`, `~/Personal`, `~/Projects`, or `~/code` quick-chips).
     - Secondary CTA: **Add Single Repository** (picks a directory containing `.beads/`).
  2. **Discovery Sheet**: After picking a root folder (e.g., `~/Personal`), Beadboard runs an async bounded directory walk (depth ≤ 4, skipping `node_modules`, `target`, `.git`) and displays a checklist of discovered `.beads/` repos showing repo name, relative path, detected prefix (e.g. `SLAM`, `BB`), and an auto-assigned deterministic color dot.
  3. User toggles desired repos (all checked by default) and clicks **Add N Projects** (or presses `Enter`).
- **Visual Feedback**:
  - Sidebar smoothly expands to 220px showing **All Projects** at top + added repos below.
  - Each repo row shows a subtle indeterminate pulse dot while `RepoActor` runs initial `list_all` + `statuses` in parallel across repos; dots transition individually to solid emerald (`Live`) or muted slate (`Polling`) as each repo completes.
  - Main Tree View populates progressively with skeleton shimmer rows (never a blank white flash) and settles into **All Projects** scope.
- **Exit / Success State**:
  - User lands in **All Projects** Tree View with all selected repos live-streaming, a clear scope pill (`All Projects · N repos`) in the top bar, and `scan_roots` saved so future new repos can be re-discovered via one-click **Scan Folders** in the sidebar footer.

---

### Flow B: Daily AI-Agent Supervision & "Needs You" Triage (`bd human`)
*Goal: Unblock autonomous agents in seconds with full context and zero terminal switching.*

- **Entry Point**:
  - Persistent **Needs You** counter pill (`● 3` in rose) in the sidebar (both on **All Projects** and on individual repo rows) and as a badge on the `3 Focus` view tab.
  - User clicks the rose badge or presses `3` to enter **Focus & Needs You**.
- **Step-by-Step Interactions**:
  1. **Needs You Queue** sits at the top of the Focus view (auto-expanded when count > 0, collapsed to a quiet *"All clear — no agents waiting"* chip when 0).
  2. Each card shows: project color dot + ID, agent origin badge (`🤖`), question/title, **downstream blast radius pill** (e.g. `Blocks 4 beads`), and relative wait time (`14m`).
  3. Clicking a card opens it in the **Right Detail Inspector** (preserving the queue on the left) so the user can read the full Markdown context, Design notes, and comment thread.
  4. At the top of the Detail Inspector (and inline on the card via quick-expand), a **Rose Action Banner** provides:
     - Multi-line response textarea (focused automatically if user hits `r`).
     - **Respond & Close** (primary button, `⌘Enter`) — posts comment + closes the human gate.
     - **Respond** (secondary button) — posts comment, keeps issue open for follow-up.
     - **Dismiss** (ghost button) — dismisses the `bd human` flag without closing.
- **Visual Feedback**:
  - Submitting triggers an optimistic state transition: the card slides out of the Needs You queue, the rose badge decrements immediately, and a non-blocking bottom-right toast confirms *"Responded & closed SLAM-886.18 — 4 downstream beads unblocked"*.
  - Within ~1s, `EventsWatcher` receives the journal event; previously blocked (`⊘` amber) downstream beads in the Focus/Tree/Board views smoothly transition to Ready (`○` teal) with a brief 600ms subtle teal row highlight.
- **Exit / Success State**:
  - Needs You count reaches `0`; Focus view smoothly elevates *In Flight*, *Blocked*, and *Next Up* columns into primary viewport space.

---

### Flow C: Rapid Triage & Tree Management
*Goal: Process 40+ issues with zero mouse travel and instant in-memory filtering.*

- **Entry Point**: View `1` (Tree List), either in **All Projects** or a single project.
- **Step-by-Step Interactions**:
  1. **Search & Filter**: Press `/` to focus Search (instant in-memory filter, 0ms CLI lag). Click or tab through compact filter pills: `Status ▾`, `Priority ▾`, `Type ▾`, `Label ▾`, `Origin (👤/🤖)`, and a one-click **Hide Closed** toggle (critical for epics like `SLAM-886` where 16/25 children are closed).
  2. **Keyboard Navigation**: `j`/`k` (or `↑`/`↓`) moves the active selection cursor; `←`/`→` collapses/expands epics (pressing `←` on a child jumps focus to its parent epic); `Enter` focuses the Detail Inspector; `Space` toggles multi-select on the focused row.
  3. **Epic Drill-Down**: Clicking an epic's inline progress chip (e.g., `16/25`) or pressing `⌘Enter` on an epic scopes the tree to that epic's subtree with a breadcrumb pill (`← All Issues / SLAM-886`) for 1-click exit.
  4. **Multi-Select Bulk Updates**: `⌘`-click or `Shift`-click selects multiple rows (even across projects in All Projects mode). A floating **Bulk Action Bar** slides up at the bottom of the list pane: `N selected · Set Status ▾ · Set Priority ▾ · Copy as Markdown · Clear (Esc)`.
- **Visual Feedback**:
  - Active row uses `bg.selected` + a crisp 2px left accent bar (distinct from hover).
  - Multi-selected rows show a subtle tinted checkbox/rail; bulk mutations dispatch in parallel per-repo via `RepoActor` with an inline progress pill (`Updating 5 issues…`) and rollback toast if any individual `bd` call fails.
- **Exit / Success State**:
  - Filters remain pinned per-view (with a 1-click `Reset filters` link when active); selection persists cleanly across live journal updates without jumping scroll position.

---

### Flow D: Kanban Board Flow & Drag-and-Drop
*Goal: Visual workflow management with honest dependency feedback and zero-flicker drags.*

- **Entry Point**: Press `2` or click `Board` tab.
- **Step-by-Step Interactions**:
  1. **Column Layout**: Horizontal scrollable columns: **Backlog** (`deferred`), **Ready** (`open` & unblocked), **In Progress** (`in_progress` / `hooked`), **Blocked**, **Done** (`closed`).
     - *Custom Statuses*: When viewing a **single project** with custom statuses (`bd statuses --json`), custom columns appear in their semantic category slot (e.g., `review` between *In Progress* and *Done*) with a subtle `◈` header glyph. In **All Projects** mode, custom statuses either group into their 4 canonical category columns with a status chip on the card, or expand via a `Show custom columns` toggle to avoid 12-column horizontal sprawl.
  2. **Blocked-Card Visual Cues**: Cards in *Blocked* (or open cards with unmet `blocks` deps) display a 2px left amber accent border and a compact blocker chip (`⊘ 2 blockers` — hoverable to preview blocker IDs/titles).
  3. **Drag-and-Drop**: User drags a card across columns:
     - Source slot shows a dashed ghost placeholder.
     - Valid target column highlights with a subtle tinted border and insertion indicator line.
     - Dropping into **Ready** on a dependency-blocked card triggers a **non-destructive warning toast** (*"SLAM-886.18 is still blocked by SLAM-886.15 — remove dependency or force status?"*) rather than silently failing or lying about readiness.
     - Dropping into **In Progress** / **Done** / **Backlog** / custom status performs an **optimistic UI move** immediately and enqueues `bd update --status=...` (or `bd close` / `bd reopen`) on `RepoActor`.
- **Visual Feedback**:
  - Optimistically moved card shows a tiny 10px spinner in its corner until `RepoActor` confirms (typically <150ms).
  - On CLI error (e.g., Dolt lock timeout or validation error), the card smoothly snaps back to its source column and displays an actionable error toast (`Failed to move SLAM-886.24: <reason> [Retry]`).
- **Exit / Success State**:
  - Column counts update immediately; live journal echo reconciles idempotently with zero double-render flicker.

---

### Flow E: Dependency Graph Exploration & Linking
*Goal: Understand complex blocker chains and wire dependencies visually without memorizing CLI flags.*

- **Entry Point**: Press `4` or click `Graph` tab (or click *"View in Graph"* from any issue's Detail Inspector, which opens pre-focused on that issue's subgraph).
- **Step-by-Step Interactions**:
  1. **Canvas Navigation**: Drag empty canvas (or two-finger trackpad scroll) to pan; `⌘+` / `⌘-` / pinch-to-zoom; floating bottom-left HUD provides `Fit to View (0)`, `Zoom %`, `Layout: LR / TB`, and `Filter: All | Open Only | Selected Subgraph`.
  2. **Blocker Chain Highlighting**: Hovering any node dims unrelated nodes/edges to 20% opacity and illuminates:
     - **Upstream blockers** (what this node waits on) in warm amber/rose.
     - **Downstream dependents** (what this node unblocks) in teal/blue.
  3. **Inspect**: Clicking a node selects it and opens it in the Right Detail Inspector without resetting pan/zoom.
  4. **Drag-to-Connect Edge Creation**: Hovering a node reveals subtle circular connector ports on its left (blocked-by) and right (blocks) edges. Dragging from Node A's right port to Node B snaps a live Bezier preview line; releasing over Node B opens a tiny inline confirmation pill (`A blocks B [Confirm]` or auto-commits with `Undo` toast) and invokes `bd dep add`.
     - *Cycle Prevention*: Hovering an ancestor node during drag turns the preview line red with a `⊘ Would create cycle` tooltip and disables drop.
- **Visual Feedback**:
  - Nodes display compact cards: status glyph, ID, truncated 2-line title, priority dot, and project color bar (in All Projects mode).
  - Cross-project edges render as dashed Bezier curves with a subtle project-transition pill at the midpoint.
- **Exit / Success State**:
  - New edge commits via `RepoActor`, DAG layout smoothly interpolates (or updates cleanly), and affected downstream nodes update their `blocked` visual state live.

---

### Flow F: Issue Creation & Inline Detail Editing
*Goal: Frictionless authoring and zero-data-loss editing with full Markdown clarity.*

- **Entry Point**: Press `n` / `⌘N` or click `+ Create` (Creation); click any row/card/node (Detail Inspector).
- **Step-by-Step Interactions**:
  1. **Create Modal (`n`)**:
     - If in **All Projects** mode, a compact **Project Picker** sits at the top-left (defaults to the currently selected issue's project or last-used project) so the user never creates an issue in the wrong repo.
     - Title input is auto-focused. Compact inline metadata row directly below: `Type ▾`, `Priority ▾`, `Parent Epic ▾` (searchable), `Assignee`, `Labels`, `Dependencies`, and `Start in Backlog` checkbox.
     - Collapsible/tabbed Markdown sections: `Description` (open by default), `Design`, `Acceptance Criteria`, `Notes`.
     - **Draft Preservation**: Accidentally pressing `Esc` or clicking outside when fields are dirty does *not* destroy the draft — it saves to an in-memory draft buffer and shows a subtle `Resume draft` pill next to `+ Create` (or prompts if explicitly discarding).
  2. **Detail Inspector (Right Pane)**:
     - **Header**: Back/Forward navigation arrows (`⌘[` / `⌘]`) for jumping through dependency chains, `Edit` (full modal), `Status ▾`, `Copy ID / Markdown`, `Open in Graph`, and `Refresh`.
     - **Inline Metadata Editing**: Clicking Status, Priority, Type, Assignee, or Labels directly in the inspector opens lightweight popovers that commit via `RepoActor` without opening a modal.
     - **Find in Details (`⌘F` when inspector focused)**: Compact search bar that highlights matches across Description, Design, Acceptance Criteria, Notes, and Comments with `prev/next` arrows and match count (`2/5`).
     - **Clickable Dependencies & Children**: Clicking any linked bead ID pushes the current bead onto the Back/Forward stack and navigates immediately (including across projects).
     - **Comment Thread & Composer**: Chronological comments with `👤` / `🤖` attribution badges, relative timestamps, Markdown rendering, and a sticky bottom composer (`⌘Enter` to post).
- **Visual Feedback**:
  - Inline field edits update optimistically with subtle checkmark/pulse feedback.
  - Newly created issues briefly highlight in the active view and optionally auto-select in the Detail Inspector (configurable, default on).
- **Exit / Success State**:
  - Modal closes cleanly, draft clears, and `UnifiedStore` reflects the new/updated bead immediately.

---

## 2. Multi-Project Information Architecture & Visual Hierarchy

### Making "All Projects" vs Single-Project Unmistakable (Without Clutter)
1. **Deterministic Project Color Identity**:
   - Assign each repo a distinct color from an 8-color curated palette (Indigo, Emerald, Amber, Rose, Cyan, Violet, Orange, Slate) — user-customizable via right-click on the sidebar item.
   - **In Single-Project Mode**: Hide per-row project badges to keep rows ultra-clean. Show the project's color dot + name + path tooltip in the top scope header.
   - **In All-Projects Mode**: Render a crisp **2px–3px vertical project color bar** (or 6px dot + existing bead ID prefix `● SLAM-886.7`) on each row/card without adding a redundant "Project" column.
2. **Explicit Scope Indicator**:
   - Top-left of the Center Workspace always shows the active scope breadcrumb (`◈ All Projects (4 repos)` or `● SLAM · ~/Personal/slam`).
   - Creating an issue in All Projects mode explicitly shows the target project pill (`Creating in ● SLAM ▾`).
3. **Cross-Project Dependency Badges**:
   - Render cross-repo dependency chips with the **target project's color dot** (`● BB-42 ↗`).

### Sidebar Density, Collapsible Rail & Sync States
- **Expanded Sidebar (220px default, resizable 180–300px)**: `All Projects` at top, Pinned Projects, Projects (28px row height with color dot, truncated name, rose `Needs You` pill if > 0, muted tabular open count), and footer (`+ Add`, `Scan`, Theme toggle, Settings).
- **Collapsed Rail Mode (44px, `⌘B`)**: Stacked 28×28 rounded project monogram tiles (`SL`, `BB`) tinted with each project's color, corner health dot, top-right rose badge if `needs_you > 0`, and full hover tooltip.
- **Per-Repo Health / Sync States**:
  - **Live**: Quiet solid emerald 6px dot (`#10B981`, no constant blinking).
  - **Syncing / Loading**: Subtle pulsing blue/slate ring.
  - **Polling**: Muted hollow circle `○`.
  - **Error**: Amber/red warning triangle `⚠` replacing the count; clicking surfaces recovery banner.

---

## 3. Color Coding, Light & Dark Mode Craft, and Accessibility

### Solving the "P0 Red Wall" & "Rainbow Soup"
1. **De-emphasize Closed Items**: Closed rows use `text.secondary` titles and muted ghost priority pills (`text.muted`, hairline border, no red/orange fill); status glyph `✓` stays soft green at 75% opacity.
2. **Calm Active Priority Pills**: Reserve solid crimson fill (`#DC2626`) strictly for active `P0` issues (16px height, 10px semi-bold, 4px radius); keep `P3`/`P4` neutral so urgency stands out immediately.

### WCAG AA Contrast Audit & Token Refinements

| Token / Element | Refined Value | Contrast |
| :--- | :--- | :---: |
| **Light `text.muted`** | `#6B7280` on `#FFFFFF` (`#9CA3AF` for disabled icons only) | 4.83:1 (AA) |
| **Dark `text.muted`** | `#8B94A5` on `#0E1015` / `#181C25` | 5.4:1 (AA) |
| **Dark `P0` Pill** | `#FFFFFF` on `#DC2626` | 4.83:1 (AA) |
| **Light `blocked` pill text** | `#B45309` on `#FFFBEB` (glyph `#D97706`) | 5.5:1 (AA) |
| **Light `closed` pill text** | `#15803D` on `#F0FDF4` (glyph `#16A34A`) | 4.8:1 (AA) |
| **Light `deferred` pill text** | `#4F46E5` on `#EEF2FF` (glyph `#6366F1`) | 5.6:1 (AA) |
| **Light `needs_you` pill text** | `#BE123C` on `#FFF1F2` (glyph `#E11D48`) | 6.1:1 (AA) |
| **Light/Dark `P4` Badge** | `#6B7280` (Light) / `#8B94A5` (Dark) | ≥ 4.8:1 (AA) |

### Colorblind Safety, Chrome Consolidation & Tactile Polish
- **Shape-first status encoding**: `○` open, `◐` in progress, `⊘` blocked, `◌` deferred, `✓` closed, `●` needs you, `◈` custom. Sidebar health uses solid dot (`Live`), hollow ring (`Polling`), and triangle `⚠` (`Error`).
- **2-Row Top Chrome (≤ 74px total)**: Row 1 (40px) titlebar/toolbar + Row 2 (34px) contextual filter & status strip.
- **Row Height & Focus Rings**: `28px` default Tree rows; selected row uses `bg.selected` + `2px` left accent bar; keyboard focus ring uses `2px` offset ring; Inspector Markdown uses `20px` horizontal padding and `1.5` line height.

---

## 4. Empty States, Loading States, Error Recovery & Keyboard Ergonomics

- **Missing / Old `bd` (< v1.4.0)**: Diagnostic card with copyable install/upgrade command, custom `bd` binary path picker (for macOS GUI `PATH`), and Re-check button.
- **Embedded Dolt Busy / Lock**: Non-blocking amber toast with exponential backoff retry (`500ms -> 1s -> 2s`) + `[Retry Now]` while keeping cached issues visible.
- **`events-journal` Disabled**: Slim dismissible banner `○ Polling every 15s — Enable real-time Live updates? [Enable Live Updates] [Dismiss]`.
- **0 Issues / 0 Filter Matches**: Actionable centered empty states with `Create First Issue (n)` or `Clear All Filters (Esc)`.
- **Keyboard Shortcuts & `ActivePane` Gating**: `⌘K` palette, `1`–`5` views, `n`/`⌘N` create, `/` search, `⌘F` find in details, `j`/`k`/`↑`/`↓`/`←`/`→`/`Space`/`Enter`, `⌘[`/`⌘]` inspector history, `⌘B`/`⌘\` panes, `r` quick-respond, `?` cheat sheet, layered `Esc`. Single-key shortcuts strictly deactivate whenever any text input or composer is focused.

---

## 5. Prioritized Recommendations (Mapped to Milestones 1–6)

- **M1**: `[M1-UX-1]` macOS GUI `PATH` probing & `bd` version preflight; `[M1-UX-2]` Transient Dolt lock backoff retry.
- **M2**: `[M2-UX-1]` WCAG AA tokens; `[M2-UX-2]` Closed-item de-emphasis & `Hide Closed` toggle; `[M2-UX-3]` 2-row consolidated chrome + scope breadcrumb; `[M2-UX-4]` First-run discovery sheet & `events-journal` upgrade banner; `[M2-UX-5]` Draft preservation & Back/Forward inspector trail; `[M2-UX-6]` Collapsible 44px sidebar rail (`⌘B`).
- **M3**: `[M3-UX-1]` Honest blocked-card guardrails; `[M3-UX-2]` Optimistic drag + rollback toast; `[M3-UX-3]` Smart custom-status column strategy.
- **M4**: `[M4-UX-1]` Rose Action Banner in Detail Inspector; `[M4-UX-2]` Downstream blast-radius pill & 600ms live unblock teal highlight.
- **M5**: `[M5-UX-1]` Subgraph focus ("View in Graph") & hover chain dimming (20%); `[M5-UX-2]` Cycle-safe port-to-port drag-to-connect.
- **M6**: `[M6-UX-1]` Epic subtree drill-down & inline progress; `[M6-UX-2]` `?` keyboard shortcut cheat sheet & full `ActivePane` keyboard-only pass.
