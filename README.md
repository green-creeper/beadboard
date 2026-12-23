<div align="center">
  <img src="assets/Beadboard.png" alt="Beadboard App Icon" width="112" />
  <h1>Beadboard</h1>
  <p>
    <strong>A native, GPU-accelerated multi-project desktop control plane for <a href="https://github.com/gastownhall/beads">Beads (<code>bd</code>)</a> — built in Rust with <a href="https://github.com/zed-industries/gpui">GPUI</a>.</strong>
  </p>
  <p>
    <a href="https://github.com/gastownhall/beads"><img src="https://img.shields.io/badge/Beads-bd_1.4+-14b8a6?style=flat-square" alt="Beads bd 1.4+" /></a>
    <a href="https://github.com/zed-industries/gpui"><img src="https://img.shields.io/badge/UI-GPUI_0.3-3b82f6?style=flat-square" alt="GPUI 0.3" /></a>
    <img src="https://img.shields.io/badge/Rust-Edition_2024-f97316?style=flat-square" alt="Rust Edition 2024" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-22c55e?style=flat-square" alt="MIT License" /></a>
  </p>
</div>

---

## What is Beadboard?

[**Beads (`gastownhall/beads`)**](https://github.com/gastownhall/beads) is a local-first, Git-backed graph issue tracker built to give AI coding agents persistent memory and dependency-aware task tracking via the `bd` CLI.

**Beadboard** gives humans a fast, native desktop workspace over **one or many Beads repositories at once** — without Electron, browser tabs, or per-keystroke CLI lag. Powered by [**Zed's GPUI (`zed-industries/gpui`)**](https://github.com/zed-industries/gpui) and [`gpui-kit`](https://github.com/longbridge/gpui-component), Beadboard renders directly on the GPU (Metal on macOS) with crisp Light and Dark themes, WCAG AA contrast, and real-time live updates as you and your AI agents work.

<p align="center">
  <img src="docs/images/tree-dark.png" alt="Beadboard Tree View and Detail Inspector (Dark Mode)" width="100%" />
</p>
<p align="center">
  <sub>Hierarchical Tree View + Markdown Detail Inspector in Dark Mode</sub>
</p>

<p align="center">
  <img src="docs/images/tree-light.png" alt="Beadboard Tree View and Detail Inspector (Light Mode)" width="100%" />
</p>
<p align="center">
  <sub>Full Light Mode parity with WCAG AA semantic status & priority color coding</sub>
</p>

---

## Views & Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/images/board-dark.png" alt="Kanban Board" />
      <br /><sub><b>Kanban Board (<code>2</code>)</b> — Drag-and-drop transitions, custom statuses &amp; honest blocked-card guardrails</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/images/focus-light.png" alt="Focus and Needs You View" />
      <br /><sub><b>Focus &amp; Needs You (<code>3</code>)</b> — <code>bd human</code> triage queue, blast-radius pills, In Flight / Blocked / Next Up &amp; Assignee lanes</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/images/graph-dark.png" alt="Interactive Dependency Graph" />
      <br /><sub><b>Dependency Graph (<code>4</code>)</b> — GPU-painted Bezier DAG, pan/zoom HUD, hover chain dimming &amp; cycle-safe linking</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/images/epics-dark.png" alt="Epics Progress View" />
      <br /><sub><b>Epics Progress (<code>5</code>)</b> — Expandable epic cards, live completion bars, blocked-child warnings &amp; inline child creation</sub>
    </td>
  </tr>
  <tr>
    <td colspan="2" align="center">
      <img src="docs/images/insights-light.png" alt="Insights Metrics Dashboard" width="82%" />
      <br /><sub><b>Insights Dashboard (<code>5</code>)</b> — Status distribution, priority breakdown, 14d/30d created-vs-closed velocity, human-vs-agent split &amp; stale issues</sub>
    </td>
  </tr>
</table>

---

## Key Features

- **Multi-Project Control Plane**
  - Collapsible left sidebar (`220px` expanded ↔ `44px` monogram icon rail via `⌘B`) with **All Projects** unified view and single-project switching.
  - Bounded folder scanner to auto-discover `.beads/` repositories, deterministic project color dots, pinning, and cross-project dependency resolution (`● BB-42 ↗`).
- **Instant In-Memory Performance & Real-Time Live Sync**
  - Each repository is loaded once into an in-memory graph index — searching, filtering, sorting, and tree expansion happen in microseconds with zero `bd` calls per keystroke.
  - Streams live mutations via `bd events tail --follow --json` with automatic truncation recovery, graceful 15s polling fallback (plus a 1-click *Enable Live Updates* banner), and clean child-process shutdown on exit.
  - **Embedded-Dolt Safe**: Serializes `bd` invocations per repository via dedicated async actors while executing across different repositories in parallel, with automatic transient lock backoff.
- **Readable Light & Dark Design System**
  - Syncs live with macOS system appearance or switches manually between Light, Dark, and System.
  - Colorblind-safe, shape-first status encoding (`○` Open, `◐` In Progress, `⊘` Blocked, `◌` Deferred, `✓` Closed, `●` Needs You, `◈` Custom) with unit-tested WCAG AA contrast (`≥ 4.5:1`).
  - Calm closed-item styling (muted titles and ghost priority pills) so active and blocked work stands out immediately.
- **Full Detail Inspector & Authoring**
  - Rendered Markdown for Description, Design, Acceptance Criteria, and Notes, plus `⌘F` Find-in-Details with match highlighting.
  - Inline status/priority edits, chronological comment thread with `👤 Human` / `🤖 Agent` attribution and `⌘Enter` composer, clickable dependency navigation with `⌘[` / `⌘]` Back/Forward history, and inline `+ Link` / unlink dependencies.
  - Create & Edit modal with dirty-draft preservation (`Resume draft` pill) and `⌘K` fuzzy Command Palette.
- **Keyboard-First Ergonomics**
  - `1`–`5` switch views · `⌘K` Command Palette · `n` / `⌘N` Create · `/` Search · `j`/`k`/`←`/`→`/`Space`/`Enter` Tree navigation · `⌘B` Sidebar rail · `⌘\` Inspector · `⌘F` Find in details · `?` Shortcut cheat sheet · layered `Esc`.

---

## Prerequisites

- **Rust** toolchain (`rustc` / `cargo`, Edition 2024)
- **[Beads (`bd`)](https://github.com/gastownhall/beads) `v1.4.0+`** installed on your `PATH` (or select a custom `bd` binary path inside Beadboard's onboarding screen)
- macOS 13+ (Metal GPU) — GPUI also supports Linux/Windows targets

---

## Quick Start

### Install via Homebrew (macOS Apple Silicon)

```bash
brew install --cask green-creeper/tap/beadboard
```

*(Until Apple notarization is added, if macOS Gatekeeper warns on first launch, run `xattr -dr com.apple.quarantine /Applications/Beadboard.app`.)*

### Build from Source

```bash
git clone https://github.com/green-creeper/beadboard.git
cd beadboard

# Build and run the optimized release binary
cargo run --release
```

### Package as a Standalone macOS `.app`

```bash
./scripts/bundle-macos.sh
open dist/Beadboard.app
```

To install into `/Applications`:

```bash
cp -rf dist/Beadboard.app /Applications/
```

On first launch, click **Scan Folder for Repos** (or **Add Single Repository**) to connect any local project containing a `.beads/` directory.

---

## Architecture & Development

Beadboard treats the local `bd` CLI as the **single source of truth** and adds zero custom database schema:

```text
src/
├── config/   # ~/.config/beadboard/config.toml, bounded .beads/ scanner, bd PATH & version preflight
├── beads/    # Flag-safe BdClient, per-repo serialized RepoActor, live EventsWatcher & ProcessRegistry
├── store/    # UnifiedStore, cross-project GraphIndex, QueryFilter & cycle-safe Sugiyama DAG layout
└── ui/       # WCAG AA Light/Dark BeadPalette, 3-pane AppShell, Sidebar, Detail Inspector, 5 Views & Modals
```

### Quality Gates & Tests

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --lib
cargo test --test bd_integration
```

### Headless Metal GPU Visual Driver

Beadboard enables `gpui-kit`'s in-process `driver` feature for headless Metal screenshot & interaction verification:

```bash
printf 'wait 1200\nscreenshot /tmp/beadboard.png\n' \
  | GPUI_KIT_DRIVER=stdin GPUI_KIT_DRIVER_SIZE=1440x900 cargo run --features driver
```

---

## Acknowledgments & Inspiration

- [**Beads (`gastownhall/beads`)**](https://github.com/gastownhall/beads) — the distributed, Git-backed graph issue tracker powering every repository Beadboard manages.
- [**GPUI (`zed-industries/gpui`)**](https://github.com/zed-industries/gpui) & [**`gpui-kit` (`longbridge/gpui-component`)**](https://github.com/longbridge/gpui-component) — the Rust GPU-accelerated UI framework and desktop component kit.
- Inspired by the workflows and ideas of [`cngarrison/beads-tracker`](https://github.com/cngarrison/beads-tracker), [`CodeForBreakfast/beady-eye`](https://github.com/CodeForBreakfast/beady-eye), and [`brendan-appstart/bead-me-up-scotty`](https://github.com/brendan-appstart/bead-me-up-scotty).

## License

MIT — see [LICENSE](LICENSE).
