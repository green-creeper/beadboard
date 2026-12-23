---
name: gpui-ui-craft
description: >-
  Use when designing, building, polishing, or visually testing Rust desktop UIs
  with GPUI 0.3 and gpui-kit 1.1 (gpui-component). Covers Light/Dark WCAG AA
  design principles, layout & focus patterns that avoid common GPUI pitfalls,
  and headless Metal GPU verification via the gpui-kit driver feature.
---

# GPUI UI Craft & Driver Testing (`gpui 0.3` / `gpui-kit 1.1`)

Battle-tested principles and procedures for shipping crisp, zero-warning,
native desktop UIs in Rust with `gpui-kit` (`gpui 0.3.0` + `gpui-component 1.1.0`).

---

## 1. Crate & App Bootstrapping Essentials

1. **Always register `AllAssets`, not `Assets`**:
   ```rust
   gpui_kit::application()
       .with_assets(gpui_kit::assets::AllAssets)
   ```
   Using `Assets` omits extended Lucide icons (e.g., `FolderSearch`, `Link2`), causing blank icons and per-frame asset-not-found log spam.
2. **Optimize GPUI deps in `[profile.dev.package]`**:
   Set `opt-level = 3` for `gpui`, `gpui_platform`, `gpui_platform_apple`, `taffy`, `resvg`, `ttf-parser`, and `smol` so debug builds render smoothly at 120 FPS.
3. **Sync live OS appearance**:
   Call `window.observe_window_appearance(...)` (detached) when following the system theme so macOS Light/Dark switches apply immediately without restarting.
4. **Enable the headless Metal driver feature in `Cargo.toml`**:
   ```toml
   [features]
   driver = ["gpui-kit/driver"]
   ```

---

## 2. Design Principles (Light & Dark Parity)

1. **WCAG AA Contrast (≥ 4.5:1) Verified by Unit Tests**:
   - Never guess muted text colors: `#9CA3AF` on `#FFFFFF` (2.54:1) and `#6B7280` on `#181C25` (3.4:1) fail AA. Use `#6B7280` (Light) / `#8B94A5` (Dark) for readable muted text (`text_muted`), reserving `#9CA3AF` only for disabled icons and dividers.
   - For high-urgency solid red badges on dark backgrounds, prefer `#DC2626` with `#FFFFFF` text (4.83:1, glare-free) over `#EF4444` (3.76:1).
   - Write an automated luminance/contrast unit test over your palette tokens for both Light and Dark modes.
2. **Shape-First, Colorblind-Safe Encoding**:
   - Pair semantic status colors with distinct geometric glyphs (`○`, `◐`, `⊘`, `◌`, `✓`, `●`, `◈`) and distinct compact indicator shapes (`●` live/healthy, `○` idle/polling, `⚠` error) — never rely on red-vs-green circles alone.
3. **Visual Calm for Completed / Inactive Rows**:
   - Downgrade completed or archived rows to `text_secondary` titles and muted ghost badges (hairline border, transparent fill) so active and blocked items stand out immediately without creating a noisy wall of bright pills.
4. **Comfortable Native macOS Typography Scale**:
   - Avoid cramped `11px` chrome text: keep top toolbar labels (breadcrumbs, view tabs, filter pills, status counters) and sidebar rows at `13–14px` with ~`32px` sidebar rows and ~`44px`/`38px` toolbar rows.
   - Consolidate top chrome to ≤ 2 rows and avoid duplicate controls (e.g., keep a single sidebar toggle and a single theme toggle).
   - Prefer Lucide vector icons (`gpui_kit::assets::IconName`) over OS emoji glyphs.

---

## 3. GPUI 0.3 / `gpui-kit` Implementation Pitfalls & Fixes

1. **Focus Management & Single-Key Shortcut Gating**:
   - Focus the root `FocusHandle` at the end of root view initialization, after closing/submitting any modal, and on main-view row clicks — otherwise dropping a modal's `InputState` orphans GPUI focus and disables `on_key_down`.
   - Recompute `is_text_input_focused(window, cx)` across all active `InputState`/`TextareaState` entities on every key event instead of short-circuiting with a cached boolean (a stale `true` flag permanently locks out shortcuts).
   - Gate single-key shortcuts strictly on `!text_input_focused && active_pane != Modal`.
2. **Prevent Flex Compression & Text Clipping**:
   - Add `.flex_none()` to cards inside vertically scrolling flex columns so GPUI does not vertically compress card footers when a column overflows.
   - Use `.min_w_0()` + explicit `.line_height(...)` for wrapping card titles; on fixed-height zoomable canvas nodes, pair `.w_full().text_ellipsis().line_clamp(2)` and hide titles below `zoom < 0.45`.
   - Wrap metadata badges in `.flex().flex_row().flex_wrap().items_center()` so chips hug their content instead of stretching full width.
   - Avoid `.compact()` + `.xsmall()` on primary or banner buttons; use `.small()` (`24px` height, comfortable horizontal padding) for crisp alignment.
3. **Rust 2024 `impl IntoElement` Returns**:
   - Use `-> impl IntoElement + use<>` on stateless render helpers taking `&AppView` + `&mut Context<AppView>` so callers can borrow sibling panes cleanly without lifetime capture errors.
4. **Element IDs, Scrollables, Canvas & Non-Deprecated APIs**:
   - Use index-based or unique tuple IDs (`("sidebar-item", idx)`) — never length-based IDs that collide.
   - Attach a `ScrollHandle` to keyboard-navigated lists (e.g., command palettes) and call `scroll_to_item(selected_index)` on `↑`/`↓`.
   - Use `on_scroll` (GPUI 0.3.0) rather than deprecated scroll-wheel handlers.
   - Never mount the same `Entity<TextareaState>` or `Entity<InputState>` twice in the same render tree.
   - For zoomable GPUI `Canvas` views, allow low minimum zoom (e.g., `0.15`) so "Fit to View" frames large graphs cleanly without horizontal clipping, and inset accent bars inside card borders so rounded corners stay crisp.

---

## 4. Headless Metal GPU Visual Verification (`gpui-kit/driver`)

Use `gpui-kit`'s in-process agent driver to render real Metal GPU Retina PNGs and drive clicks, hovers, keystrokes, and theme toggles **without stealing macOS focus**:

### Procedure
1. Point the app at an isolated temporary config directory (e.g. `XDG_CONFIG_HOME=/tmp/isolated-xdg`) so user settings are never mutated.
2. Run the app with the driver enabled at a deterministic logical size (`1440x900` → `2880x1802` @2x Retina):
   ```bash
   printf 'wait 1200\nscreenshot /tmp/view-light.png\nappearance dark\nwait 300\nscreenshot /tmp/view-dark.png\n' \
     | XDG_CONFIG_HOME=/tmp/isolated-xdg \
       GPUI_KIT_DRIVER=stdin \
       GPUI_KIT_DRIVER_SIZE=1440x900 \
       cargo run --features driver
   ```
3. Useful driver commands: `wait <ms>`, `click id:<element-id>`, `click label:<text>`, `key <combo>` (e.g., `cmd-b`, `cmd-k`, `cmd-f`, `j`, `2`), `appearance light|dark`, `screenshot <path.png>`.
4. **Visually inspect EVERY captured PNG** (never assume a green build looks right):
   - Verify both **Light** and **Dark** modes.
   - Check for clipped footers or bottom rows, stretched chips, missing icons, corner bleed on accent bars, duplicate chrome controls, and comfortable text scale at 1440×900.
5. Clean up temporary config dirs and staging screenshots after verification.

---

## 5. Mandatory Quality Gate

Before finishing any GPUI UI task, all checks must pass with zero warnings:
```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --lib
# Plus live Metal GPU screenshot inspection for any new or modified view
```
