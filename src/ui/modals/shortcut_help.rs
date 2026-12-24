//! Centered `?` Keyboard Shortcut Cheat Sheet modal.

use gpui_kit::component::IconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::{
    Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};

use crate::ui::app_shell::BeadboardApp;
use crate::ui::theme::BeadPalette;

/// A single keybinding row displayed inside a [`ShortcutSection`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutEntry {
    pub keys: &'static [&'static str],
    pub separator: &'static str,
    pub label: &'static str,
}

/// A named category of keyboard shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutSection {
    pub title: &'static str,
    pub entries: &'static [ShortcutEntry],
}

/// All documented keyboard shortcuts grouped into five scannable sections.
pub const SHORTCUT_SECTIONS: &[ShortcutSection] = &[
    ShortcutSection {
        title: "Navigation & Views",
        entries: &[
            ShortcutEntry {
                keys: &["1"],
                separator: "",
                label: "Tree View",
            },
            ShortcutEntry {
                keys: &["2"],
                separator: "",
                label: "Board View",
            },
            ShortcutEntry {
                keys: &["3"],
                separator: "",
                label: "Focus & Needs You",
            },
            ShortcutEntry {
                keys: &["4"],
                separator: "",
                label: "Dependency Graph",
            },
            ShortcutEntry {
                keys: &["5"],
                separator: "",
                label: "Epics & Insights",
            },
            ShortcutEntry {
                keys: &["6"],
                separator: "",
                label: "Knowledge",
            },
            ShortcutEntry {
                keys: &["⌘K"],
                separator: "",
                label: "Command Palette",
            },
            ShortcutEntry {
                keys: &["⌘B"],
                separator: "",
                label: "Toggle Sidebar Rail",
            },
            ShortcutEntry {
                keys: &["⌘\\"],
                separator: "",
                label: "Toggle Detail Inspector",
            },
        ],
    },
    ShortcutSection {
        title: "Tree & Selection",
        entries: &[
            ShortcutEntry {
                keys: &["j", "k"],
                separator: "/",
                label: "Move selection (or ↑ / ↓)",
            },
            ShortcutEntry {
                keys: &["←", "→"],
                separator: "/",
                label: "Collapse/Parent & Expand/Child",
            },
            ShortcutEntry {
                keys: &["Space"],
                separator: "",
                label: "Multi-select",
            },
            ShortcutEntry {
                keys: &["Enter"],
                separator: "",
                label: "Focus Detail Inspector",
            },
        ],
    },
    ShortcutSection {
        title: "Create, Search & Details",
        entries: &[
            ShortcutEntry {
                keys: &["n", "⌘N"],
                separator: "/",
                label: "Create Issue",
            },
            ShortcutEntry {
                keys: &["/"],
                separator: "",
                label: "Search Issues",
            },
            ShortcutEntry {
                keys: &["⌘F"],
                separator: "",
                label: "Find in Details",
            },
            ShortcutEntry {
                keys: &["⌘[", "⌘]"],
                separator: "/",
                label: "Inspector Back / Forward",
            },
            ShortcutEntry {
                keys: &["⌘Enter"],
                separator: "",
                label: "Submit Comment / Modal",
            },
        ],
    },
    ShortcutSection {
        title: "Knowledge",
        entries: &[
            ShortcutEntry {
                keys: &["n"],
                separator: "",
                label: "New Memory",
            },
            ShortcutEntry {
                keys: &["e"],
                separator: "",
                label: "Edit Memory",
            },
            ShortcutEntry {
                keys: &["j", "k"],
                separator: "/",
                label: "Navigate Memories / KV",
            },
            ShortcutEntry {
                keys: &["/"],
                separator: "",
                label: "Search Knowledge",
            },
            ShortcutEntry {
                keys: &["⌘Enter"],
                separator: "",
                label: "Save Memory",
            },
        ],
    },
    ShortcutSection {
        title: "General",
        entries: &[
            ShortcutEntry {
                keys: &["⌘R"],
                separator: "",
                label: "Refresh All Repos",
            },
            ShortcutEntry {
                keys: &["?"],
                separator: "",
                label: "Keyboard Shortcuts",
            },
            ShortcutEntry {
                keys: &["Esc"],
                separator: "",
                label: "Layered Close / Clear",
            },
        ],
    },
];

/// Render the centered Keyboard Shortcut Cheat Sheet modal overlay.
pub fn render_shortcut_help_modal(
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();

    let nav_section = render_section(&SHORTCUT_SECTIONS[0], palette, &mono_font);
    let tree_section = render_section(&SHORTCUT_SECTIONS[1], palette, &mono_font);
    let create_section = render_section(&SHORTCUT_SECTIONS[2], palette, &mono_font);
    let knowledge_section = render_section(&SHORTCUT_SECTIONS[3], palette, &mono_font);
    let general_section = render_section(&SHORTCUT_SECTIONS[4], palette, &mono_font);

    div()
        .id("shortcut-help-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .bg(palette.bg_canvas.alpha(0.55))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.close_shortcut_help(window, cx);
            }),
        )
        .child(
            div()
                .id("shortcut-help-card")
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(720.))
                .max_h(px(580.))
                .overflow_hidden()
                .rounded(px(12.))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_strong)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                // Header
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .flex_none()
                        .px_5()
                        .py_3p5()
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child("Keyboard Shortcuts"),
                                )
                                .child(render_keycap("?", palette, &mono_font)),
                        )
                        .child(
                            Button::new("shortcut-help-close")
                                .ghost()
                                .small()
                                .icon(IconName::Close)
                                .tooltip("Close (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_shortcut_help(window, cx);
                                })),
                        ),
                )
                // Body: 2-column grid of 5 sections
                .child(
                    div()
                        .id("shortcut-help-body")
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_5()
                        .gap_6()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap_5()
                                .child(nav_section)
                                .child(general_section),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .gap_5()
                                .child(tree_section)
                                .child(create_section)
                                .child(knowledge_section),
                        ),
                )
                // Footer
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .flex_none()
                        .px_5()
                        .py_2p5()
                        .bg(palette.bg_sidebar)
                        .border_t_1()
                        .border_color(palette.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .text_size(px(12.))
                                .text_color(palette.text_muted)
                                .child("Press")
                                .child(render_keycap("Esc", palette, &mono_font))
                                .child("or")
                                .child(render_keycap("?", palette, &mono_font))
                                .child("to close"),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(palette.text_muted)
                                .child("Single-key shortcuts pause while typing"),
                        ),
                ),
        )
}

fn render_section(
    section: &ShortcutSection,
    palette: &BeadPalette,
    mono_font: &gpui_kit::SharedString,
) -> impl IntoElement + use<> {
    let rows: Vec<_> = section
        .entries
        .iter()
        .map(|entry| render_entry(entry, palette, mono_font))
        .collect();

    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_2()
        .child(
            div()
                .pb_1()
                .border_b_1()
                .border_color(palette.border_subtle)
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_muted)
                .child(section.title.to_uppercase()),
        )
        .child(div().flex().flex_col().gap_1p5().children(rows))
}

fn render_entry(
    entry: &ShortcutEntry,
    palette: &BeadPalette,
    mono_font: &gpui_kit::SharedString,
) -> impl IntoElement + use<> {
    let mut key_children = Vec::new();
    for (idx, key) in entry.keys.iter().enumerate() {
        if idx > 0 && !entry.separator.is_empty() {
            key_children.push(
                div()
                    .text_size(px(11.))
                    .text_color(palette.text_muted)
                    .child(entry.separator)
                    .into_any_element(),
            );
        }
        key_children.push(render_keycap(key, palette, mono_font).into_any_element());
    }

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .min_h(px(24.))
        .child(
            div()
                .text_size(px(13.))
                .text_color(palette.text_primary)
                .min_w_0()
                .child(entry.label),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_none()
                .gap_1()
                .children(key_children),
        )
}

fn render_keycap(
    label: &'static str,
    palette: &BeadPalette,
    mono_font: &gpui_kit::SharedString,
) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .px_1p5()
        .py_0p5()
        .rounded(px(4.))
        .bg(palette.bg_sidebar)
        .border_1()
        .border_color(palette.border_subtle)
        .font_family(mono_font.clone())
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_primary)
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_sections_cover_five_groups_with_non_empty_bindings() {
        assert_eq!(SHORTCUT_SECTIONS.len(), 5);
        assert_eq!(SHORTCUT_SECTIONS[0].title, "Navigation & Views");
        assert_eq!(SHORTCUT_SECTIONS[1].title, "Tree & Selection");
        assert_eq!(SHORTCUT_SECTIONS[2].title, "Create, Search & Details");
        assert_eq!(SHORTCUT_SECTIONS[3].title, "Knowledge");
        assert_eq!(SHORTCUT_SECTIONS[4].title, "General");

        assert!(
            SHORTCUT_SECTIONS[0]
                .entries
                .iter()
                .any(|e| e.keys == ["6"] && e.label == "Knowledge")
        );
        for required_label in [
            "New Memory",
            "Edit Memory",
            "Navigate Memories / KV",
            "Search Knowledge",
            "Save Memory",
        ] {
            assert!(
                SHORTCUT_SECTIONS[3]
                    .entries
                    .iter()
                    .any(|e| e.label == required_label),
                "missing Knowledge shortcut {required_label:?}"
            );
        }

        for section in SHORTCUT_SECTIONS {
            assert!(!section.entries.is_empty());
            for entry in section.entries {
                assert!(!entry.keys.is_empty());
                assert!(!entry.label.trim().is_empty());
                for key in entry.keys {
                    assert!(!key.trim().is_empty());
                }
            }
        }
    }
}
