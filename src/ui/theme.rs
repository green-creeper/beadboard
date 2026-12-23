//! WCAG AA Light/Dark theme palette, semantic status/priority styling, and GPUI theme bridge.

use gpui_kit::component::theme::{Theme as GpuiTheme, ThemeMode as GpuiThemeMode};
use gpui_kit::{App, Hsla, SharedString, Window, px, rgb};

use crate::beads::types::StatusCategory;
use crate::config::{self, ProjectColor};

/// Semantic styling for a bead status pill and geometric glyph.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusStyle {
    pub glyph: &'static str,
    pub glyph_color: Hsla,
    pub pill_text: Hsla,
    pub pill_bg: Hsla,
    pub pill_border: Hsla,
    pub label: SharedString,
}

/// Semantic styling for a bead priority badge (`P0`–`P4`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PriorityStyle {
    pub label: &'static str,
    pub text: Hsla,
    pub bg: Hsla,
    pub border: Hsla,
}

/// Immutable WCAG AA color and semantic token palette for Light and Dark modes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeadPalette {
    pub is_dark: bool,

    // Surfaces & borders
    pub bg_canvas: Hsla,
    pub bg_sidebar: Hsla,
    pub bg_surface: Hsla,
    pub bg_surface_hover: Hsla,
    pub bg_selected: Hsla,
    pub accent_primary: Hsla,
    pub focus_ring: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,

    // Typography
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_disabled: Hsla,

    // Operational accents
    pub live_dot: Hsla,
    pub error_accent: Hsla,
    pub warning_accent: Hsla,
    pub unblock_flash: Hsla,

    // Dependency graph edge colors
    pub edge_blocks: Hsla,
    pub edge_parent_child: Hsla,
    pub edge_related: Hsla,
    pub edge_cycle_error: Hsla,
}

impl BeadPalette {
    /// Return the palette matching `is_dark`.
    pub fn for_mode(is_dark: bool) -> Self {
        if is_dark { Self::dark() } else { Self::light() }
    }

    /// Read the active theme mode from GPUI's global `Theme` and return the matching palette.
    pub fn from_app(cx: &App) -> Self {
        Self::for_mode(GpuiTheme::global(cx).mode.is_dark())
    }

    /// WCAG AA audited Light mode palette.
    pub fn light() -> Self {
        Self {
            is_dark: false,

            bg_canvas: hex(0xFFFFFF),
            bg_sidebar: hex(0xF6F7F9),
            bg_surface: hex(0xFFFFFF),
            bg_surface_hover: hex(0xF1F3F6),
            bg_selected: hex(0xEBF2FF),
            accent_primary: hex(0x2563EB),
            focus_ring: hex_alpha(0x2563EB, 0.45),
            border_subtle: hex(0xE5E7EB),
            border_strong: hex(0xD1D5DB),

            text_primary: hex(0x111827),
            text_secondary: hex(0x4B5563),
            text_muted: hex(0x6B7280),
            text_disabled: hex(0x9CA3AF),

            live_dot: hex(0x10B981),
            error_accent: hex(0xDC2626),
            warning_accent: hex(0xD97706),
            unblock_flash: hex(0xCCFBF1),

            edge_blocks: hex(0xD97706),
            edge_parent_child: hex(0x6B7280),
            edge_related: hex(0x6366F1),
            edge_cycle_error: hex(0xDC2626),
        }
    }

    /// WCAG AA audited Dark mode palette.
    pub fn dark() -> Self {
        Self {
            is_dark: true,

            bg_canvas: hex(0x0E1015),
            bg_sidebar: hex(0x13161D),
            bg_surface: hex(0x181C25),
            bg_surface_hover: hex(0x1F2430),
            bg_selected: hex(0x1B2845),
            accent_primary: hex(0x60A5FA),
            focus_ring: hex_alpha(0x60A5FA, 0.55),
            border_subtle: hex(0x252A36),
            border_strong: hex(0x343B4D),

            text_primary: hex(0xF3F4F6),
            text_secondary: hex(0x9CA3AF),
            text_muted: hex(0x8B94A5),
            text_disabled: hex(0x525B6B),

            live_dot: hex(0x10B981),
            error_accent: hex(0xF87171),
            warning_accent: hex(0xFBBF24),
            unblock_flash: hex(0x134E4A),

            edge_blocks: hex(0xFBBF24),
            edge_parent_child: hex(0x8B94A5),
            edge_related: hex(0xA5B4FC),
            edge_cycle_error: hex(0xF87171),
        }
    }

    /// Colorblind-safe geometric glyph and WCAG AA pill styling for a bead status.
    ///
    /// Built-in statuses receive dedicated shapes (`●`, `○`, `◐`, `⊘`, `◌`, `✓`).
    /// Project-defined custom statuses use `◈` mapped to their [`StatusCategory`] hue.
    pub fn status_style(
        &self,
        status: &str,
        category: Option<StatusCategory>,
        is_blocked: bool,
        needs_you: bool,
    ) -> StatusStyle {
        let lower = status.trim().to_ascii_lowercase();
        let is_builtin_closed = matches!(lower.as_str(), "closed" | "tombstone");
        let is_done = is_builtin_closed || matches!(category, Some(StatusCategory::Done));

        if lower == "needs_you" || (needs_you && !is_done) {
            return self.make_status_style(
                "●",
                StatusHue::NeedsYou,
                SharedString::new_static("Needs You"),
            );
        }

        if is_builtin_closed {
            return self.make_status_style(
                "✓",
                StatusHue::Done,
                SharedString::new_static("Closed"),
            );
        }

        if is_done {
            return self.make_status_style("◈", StatusHue::Done, format_status_label(status));
        }

        if lower == "blocked" {
            return self.make_status_style(
                "⊘",
                StatusHue::Blocked,
                SharedString::new_static("Blocked"),
            );
        }

        let is_frozen = matches!(lower.as_str(), "deferred" | "backlog")
            || matches!(category, Some(StatusCategory::Frozen));
        if is_blocked && !is_frozen {
            return self.make_status_style(
                "⊘",
                StatusHue::Blocked,
                SharedString::new_static("Blocked"),
            );
        }

        match lower.as_str() {
            "open" | "ready" => {
                self.make_status_style("○", StatusHue::Active, SharedString::new_static("Open"))
            }
            "in_progress" | "in-progress" => {
                self.make_status_style("◐", StatusHue::Wip, SharedString::new_static("In Progress"))
            }
            "hooked" => {
                self.make_status_style("◐", StatusHue::Wip, SharedString::new_static("Hooked"))
            }
            "deferred" => {
                self.make_status_style("◌", StatusHue::Frozen, SharedString::new_static("Deferred"))
            }
            "backlog" => {
                self.make_status_style("◌", StatusHue::Frozen, SharedString::new_static("Backlog"))
            }
            _ => {
                let resolved_category =
                    category.unwrap_or_else(|| StatusCategory::default_for_name(status));
                let hue = match resolved_category {
                    StatusCategory::Active => StatusHue::Active,
                    StatusCategory::Wip => StatusHue::Wip,
                    StatusCategory::Frozen => StatusHue::Frozen,
                    StatusCategory::Done => StatusHue::Done,
                };
                self.make_status_style("◈", hue, format_status_label(status))
            }
        }
    }

    /// Priority badge styling (`P0`–`P4`) with closed-item de-emphasis ("No P0 Red Wall").
    ///
    /// When `is_closed` is `true`, every priority renders as a muted ghost pill with
    /// `text_muted`, transparent background, and `border_subtle` border.
    pub fn priority_style(&self, priority: u8, is_closed: bool) -> PriorityStyle {
        let label = priority_label(priority);
        if is_closed {
            return PriorityStyle {
                label,
                text: self.text_muted,
                bg: Hsla::transparent_black(),
                border: self.border_subtle,
            };
        }

        match priority {
            0 => PriorityStyle {
                label,
                text: hex(0xFFFFFF),
                bg: hex(0xDC2626),
                border: hex(0xDC2626),
            },
            1 if !self.is_dark => PriorityStyle {
                label,
                text: hex(0xC2410C),
                bg: hex(0xFFF7ED),
                border: hex(0xFDBA74),
            },
            1 => PriorityStyle {
                label,
                text: hex(0xFB923C),
                bg: hex(0x3A1E0E),
                border: hex(0x9A3412),
            },
            2 if !self.is_dark => PriorityStyle {
                label,
                text: hex(0xA16207),
                bg: hex(0xFEFCE8),
                border: hex(0xFDE047),
            },
            2 => PriorityStyle {
                label,
                text: hex(0xFACC15),
                bg: hex(0x33290B),
                border: hex(0x854D0E),
            },
            3 if !self.is_dark => PriorityStyle {
                label,
                text: hex(0x475569),
                bg: hex(0xF1F5F9),
                border: hex(0xCBD5E1),
            },
            3 => PriorityStyle {
                label,
                text: hex(0x94A3B8),
                bg: hex(0x1E293B),
                border: hex(0x334155),
            },
            _ => PriorityStyle {
                label,
                text: self.text_muted,
                bg: Hsla::transparent_black(),
                border: Hsla::transparent_black(),
            },
        }
    }

    /// Return `(dot_color, soft_tint_bg)` for a repository's [`ProjectColor`].
    pub fn project_color(&self, color: ProjectColor) -> (Hsla, Hsla) {
        if self.is_dark {
            (
                parse_hex_rgb(color.hex_dark()),
                parse_hex_rgb(color.tint_hex_dark()),
            )
        } else {
            (
                parse_hex_rgb(color.hex_light()),
                parse_hex_rgb(color.tint_hex_light()),
            )
        }
    }

    fn make_status_style(
        &self,
        glyph: &'static str,
        hue: StatusHue,
        label: SharedString,
    ) -> StatusStyle {
        let (glyph_color, pill_text, pill_bg) = match (self.is_dark, hue) {
            // Light mode
            (false, StatusHue::NeedsYou) => (hex(0xE11D48), hex(0xBE123C), hex(0xFFF1F2)),
            (false, StatusHue::Active) => (hex(0x0F766E), hex(0x0F766E), hex(0xF0FDFA)),
            (false, StatusHue::Wip) => (hex(0x2563EB), hex(0x1D4ED8), hex(0xEFF6FF)),
            (false, StatusHue::Blocked) => (hex(0xD97706), hex(0xB45309), hex(0xFFFBEB)),
            (false, StatusHue::Frozen) => (hex(0x6366F1), hex(0x4F46E5), hex(0xEEF2FF)),
            (false, StatusHue::Done) => (hex(0x16A34A), hex(0x15803D), hex(0xF0FDF4)),
            // Dark mode
            (true, StatusHue::NeedsYou) => (hex(0xFB7185), hex(0xFDA4AF), hex(0x3B121D)),
            (true, StatusHue::Active) => (hex(0x2DD4BF), hex(0x5EEAD4), hex(0x132F2D)),
            (true, StatusHue::Wip) => (hex(0x60A5FA), hex(0x93C5FD), hex(0x172554)),
            (true, StatusHue::Blocked) => (hex(0xFBBF24), hex(0xFCD34D), hex(0x3B280E)),
            (true, StatusHue::Frozen) => (hex(0xA5B4FC), hex(0xC7D2FE), hex(0x1E1B4B)),
            (true, StatusHue::Done) => (hex(0x4ADE80), hex(0x86EFAC), hex(0x122B1D)),
        };

        let border_alpha = if self.is_dark { 0.30 } else { 0.25 };
        StatusStyle {
            glyph,
            glyph_color,
            pill_text,
            pill_bg,
            pill_border: glyph_color.alpha(border_alpha),
            label,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusHue {
    NeedsYou,
    Active,
    Wip,
    Blocked,
    Frozen,
    Done,
}

/// Resolve whether `mode` should render in dark mode using the window or app appearance for `System`.
pub fn resolve_is_dark(mode: config::ThemeMode, window: Option<&Window>, cx: &App) -> bool {
    match mode {
        config::ThemeMode::Light => false,
        config::ThemeMode::Dark => true,
        config::ThemeMode::System => {
            let appearance = window
                .map(Window::appearance)
                .unwrap_or_else(|| cx.window_appearance());
            GpuiThemeMode::from(appearance).is_dark()
        }
    }
}

/// Sync `gpui_kit::component::theme::Theme` with Beadboard's `ThemeMode` and WCAG AA tokens.
pub fn apply_theme_mode(mode: config::ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    let is_dark = resolve_is_dark(mode, window.as_deref(), cx);
    let gpui_mode = if is_dark {
        GpuiThemeMode::Dark
    } else {
        GpuiThemeMode::Light
    };

    // Switch mode first because `Theme::change` reloads that mode's base config.
    GpuiTheme::change(gpui_mode, window, cx);

    let palette = BeadPalette::for_mode(is_dark);
    let primary_fg = if is_dark {
        hex(0x0E1015)
    } else {
        hex(0xFFFFFF)
    };

    GpuiTheme::update(cx, |theme| {
        theme.colors.background = palette.bg_canvas;
        theme.colors.foreground = palette.text_primary;
        theme.colors.sidebar = palette.bg_sidebar;
        theme.colors.sidebar_border = palette.border_subtle;
        theme.colors.sidebar_foreground = palette.text_primary;
        theme.colors.sidebar_accent = palette.bg_surface_hover;
        theme.colors.sidebar_accent_foreground = palette.text_primary;
        theme.colors.popover = palette.bg_surface;
        theme.colors.popover_foreground = palette.text_primary;
        theme.colors.border = palette.border_subtle;
        theme.colors.input = palette.border_strong;
        theme.colors.ring = palette.focus_ring;
        theme.colors.accent = palette.bg_surface_hover;
        theme.colors.accent_foreground = palette.text_primary;
        theme.colors.primary = palette.accent_primary;
        theme.colors.primary_foreground = primary_fg;
        theme.colors.muted = palette.bg_surface_hover;
        theme.colors.muted_foreground = palette.text_muted;
        theme.colors.list = palette.bg_canvas;
        theme.colors.list_hover = palette.bg_surface_hover;
        theme.colors.list_active = palette.bg_selected;
        theme.colors.list_active_border = palette.accent_primary;
        theme.colors.selection = palette.bg_selected;
        theme.colors.danger = palette.error_accent;
        theme.colors.warning = palette.warning_accent;
        theme.colors.drag_border = palette.accent_primary;
        theme.colors.title_bar = palette.bg_sidebar;
        theme.colors.title_bar_border = palette.border_subtle;
        theme.colors.status_bar = palette.bg_sidebar;
        theme.colors.status_bar_border = palette.border_subtle;
        theme.colors.caret = palette.accent_primary;
        theme.colors.link = palette.accent_primary;
        theme.font_size = px(13.0);
        theme.mono_font_size = px(12.0);
    });
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn hex_alpha(value: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(value)).alpha(alpha)
}

fn parse_hex_rgb(raw: &str) -> Hsla {
    let trimmed = raw.trim().trim_start_matches('#');
    let parsed = u32::from_str_radix(trimmed, 16).unwrap_or(0x6B7280);
    hex(parsed)
}

fn priority_label(priority: u8) -> &'static str {
    match priority {
        0 => "P0",
        1 => "P1",
        2 => "P2",
        3 => "P3",
        _ => "P4",
    }
}

fn format_status_label(status: &str) -> SharedString {
    let trimmed = status.trim();
    if trimmed.is_empty() {
        return SharedString::new_static("Custom");
    }

    let mut out = String::with_capacity(trimmed.len());
    for (idx, part) in trimmed
        .split(['_', '-'])
        .filter(|p| !p.is_empty())
        .enumerate()
    {
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }

    if out.is_empty() {
        SharedString::new_static("Custom")
    } else {
        SharedString::from(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::Rgba;

    fn linear_channel(c: f32) -> f32 {
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn relative_luminance(color: Hsla) -> f32 {
        let rgba: Rgba = color.into();
        0.2126 * linear_channel(rgba.r)
            + 0.7152 * linear_channel(rgba.g)
            + 0.0722 * linear_channel(rgba.b)
    }

    fn contrast_ratio(fg: Hsla, bg: Hsla) -> f32 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (lighter + 0.05) / (darker + 0.05)
    }

    fn assert_wcag_aa(name: &str, fg: Hsla, bg: Hsla) {
        let ratio = contrast_ratio(fg, bg);
        assert!(
            ratio >= 4.5,
            "{name} failed WCAG AA contrast: {ratio:.2}:1 (expected >= 4.5:1)"
        );
    }

    #[test]
    fn typography_meets_wcag_aa_on_canvas_and_surface() {
        for (mode_name, palette) in [
            ("light", BeadPalette::light()),
            ("dark", BeadPalette::dark()),
        ] {
            for (bg_name, bg) in [
                ("bg_canvas", palette.bg_canvas),
                ("bg_surface", palette.bg_surface),
            ] {
                assert_wcag_aa(
                    &format!("{mode_name} text_primary on {bg_name}"),
                    palette.text_primary,
                    bg,
                );
                assert_wcag_aa(
                    &format!("{mode_name} text_secondary on {bg_name}"),
                    palette.text_secondary,
                    bg,
                );
                assert_wcag_aa(
                    &format!("{mode_name} text_muted on {bg_name}"),
                    palette.text_muted,
                    bg,
                );
            }
        }
    }

    #[test]
    fn active_priority_badges_meet_wcag_aa() {
        for (mode_name, palette) in [
            ("light", BeadPalette::light()),
            ("dark", BeadPalette::dark()),
        ] {
            for priority in 0..=3 {
                let style = palette.priority_style(priority, false);
                assert_wcag_aa(
                    &format!("{mode_name} P{priority} text on bg"),
                    style.text,
                    style.bg,
                );
            }

            let p4 = palette.priority_style(4, false);
            assert_wcag_aa(
                &format!("{mode_name} P4 text on bg_canvas"),
                p4.text,
                palette.bg_canvas,
            );
            assert_wcag_aa(
                &format!("{mode_name} P4 text on bg_surface"),
                p4.text,
                palette.bg_surface,
            );
        }
    }

    #[test]
    fn status_pills_meet_wcag_aa_in_light_and_dark() {
        let cases = [
            ("needs_you", "open", None, false, true),
            ("open", "open", None, false, false),
            ("in_progress", "in_progress", None, false, false),
            ("hooked", "hooked", None, false, false),
            ("blocked_status", "blocked", None, false, false),
            ("blocked_dep", "open", None, true, false),
            ("deferred", "deferred", None, false, false),
            ("closed", "closed", None, false, false),
            (
                "custom_active",
                "triage",
                Some(StatusCategory::Active),
                false,
                false,
            ),
            (
                "custom_wip",
                "review",
                Some(StatusCategory::Wip),
                false,
                false,
            ),
            (
                "custom_frozen",
                "on_hold",
                Some(StatusCategory::Frozen),
                false,
                false,
            ),
            (
                "custom_done",
                "shipped",
                Some(StatusCategory::Done),
                false,
                false,
            ),
        ];

        for (mode_name, palette) in [
            ("light", BeadPalette::light()),
            ("dark", BeadPalette::dark()),
        ] {
            for (case_name, status, category, is_blocked, needs_you) in cases {
                let style = palette.status_style(status, category, is_blocked, needs_you);
                assert_wcag_aa(
                    &format!("{mode_name} status pill {case_name}"),
                    style.pill_text,
                    style.pill_bg,
                );
            }
        }
    }

    #[test]
    fn closed_items_deemphasize_all_priorities() {
        for palette in [BeadPalette::light(), BeadPalette::dark()] {
            let active_p0 = palette.priority_style(0, false);
            assert_eq!(active_p0.bg, hex(0xDC2626));
            assert_eq!(active_p0.text, hex(0xFFFFFF));

            for priority in 0..=4 {
                let closed = palette.priority_style(priority, true);
                assert_eq!(closed.text, palette.text_muted);
                assert_eq!(closed.bg, Hsla::transparent_black());
                assert_eq!(closed.border, palette.border_subtle);
                assert_ne!(closed.bg, hex(0xDC2626));
            }
        }
    }

    #[test]
    fn status_glyphs_and_custom_categories_match_spec() {
        for palette in [BeadPalette::light(), BeadPalette::dark()] {
            let needs_you = palette.status_style("open", None, false, true);
            let open = palette.status_style("open", None, false, false);
            let in_progress = palette.status_style("in_progress", None, false, false);
            let hooked = palette.status_style("hooked", None, false, false);
            let blocked = palette.status_style("open", None, true, false);
            let deferred = palette.status_style("deferred", None, false, false);
            let closed = palette.status_style("closed", None, true, true);

            assert_eq!(needs_you.glyph, "●");
            assert_eq!(open.glyph, "○");
            assert_eq!(in_progress.glyph, "◐");
            assert_eq!(hooked.glyph, "◐");
            assert_eq!(blocked.glyph, "⊘");
            assert_eq!(deferred.glyph, "◌");
            assert_eq!(closed.glyph, "✓");

            let custom_active =
                palette.status_style("triage", Some(StatusCategory::Active), false, false);
            let custom_wip =
                palette.status_style("in_review", Some(StatusCategory::Wip), false, false);
            let custom_frozen =
                palette.status_style("parked", Some(StatusCategory::Frozen), false, false);
            let custom_done =
                palette.status_style("released", Some(StatusCategory::Done), false, false);

            assert_eq!(custom_active.glyph, "◈");
            assert_eq!(custom_active.pill_text, open.pill_text);
            assert_eq!(custom_active.label.as_ref(), "Triage");

            assert_eq!(custom_wip.glyph, "◈");
            assert_eq!(custom_wip.pill_text, in_progress.pill_text);
            assert_eq!(custom_wip.label.as_ref(), "In Review");

            assert_eq!(custom_frozen.glyph, "◈");
            assert_eq!(custom_frozen.pill_text, deferred.pill_text);
            assert_eq!(custom_frozen.label.as_ref(), "Parked");

            assert_eq!(custom_done.glyph, "◈");
            assert_eq!(custom_done.pill_text, closed.pill_text);
            assert_eq!(custom_done.label.as_ref(), "Released");
        }
    }

    #[test]
    fn project_color_uses_project_color_hex_tokens() {
        for palette in [BeadPalette::light(), BeadPalette::dark()] {
            for color in ProjectColor::ALL {
                let (dot, tint) = palette.project_color(color);
                let expected_dot = parse_hex_rgb(if palette.is_dark {
                    color.hex_dark()
                } else {
                    color.hex_light()
                });
                let expected_tint = parse_hex_rgb(if palette.is_dark {
                    color.tint_hex_dark()
                } else {
                    color.tint_hex_light()
                });
                assert_eq!(dot, expected_dot);
                assert_eq!(tint, expected_tint);
            }
        }
    }
}
