//! Right Detail Inspector pane: sticky header, Find-in-Details bar, inline status/priority
//! controls, metadata grid, Markdown content sections, interactive dependencies/children
//! (+ Link / unlink), and chronological comments thread with `⌘Enter` composer.

use std::ops::Range;

use chrono::{DateTime, Utc};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::{
    ClipboardItem, Context, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, StyledText,
    div, prelude::FluentBuilder as _, px, rgb,
};

use crate::beads::client::normalize_dep_id;
use crate::beads::types::{Bead, BeadComment, BeadKey, StatusCategory, UpdateBeadInput};
use crate::store::format_relative_age;
use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::{ActivePane, ActiveView, ToastLevel};
use crate::ui::theme::BeadPalette;

const INSPECTOR_HEADER_HEIGHT: f32 = 40.0;
const INSPECTOR_CONTENT_PX: f32 = 20.0;

/// Parsed block-level Markdown element for lightweight native GPUI rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading { level: u8, text: String },
    Paragraph(String),
    BulletItem { checked: Option<bool>, text: String },
    OrderedItem { number: usize, text: String },
    CodeBlock { lang: Option<String>, code: String },
    BlockQuote(String),
    HorizontalRule,
}

/// Parse structured Markdown text into block elements for display in the inspector.
pub fn parse_markdown_blocks(input: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut paragraph_lines: Vec<&str> = Vec::new();
    let mut quote_lines: Vec<String> = Vec::new();
    let mut in_code_fence = false;
    let mut fence_marker = '`';
    let mut fence_len = 0usize;
    let mut code_lang: Option<String> = None;
    let mut code_lines: Vec<&str> = Vec::new();

    let flush_paragraph = |blocks: &mut Vec<MarkdownBlock>, lines: &mut Vec<&str>| {
        if !lines.is_empty() {
            let joined = lines.iter().map(|l| l.trim()).collect::<Vec<_>>().join(" ");
            if !joined.is_empty() {
                blocks.push(MarkdownBlock::Paragraph(joined));
            }
            lines.clear();
        }
    };

    let flush_quote = |blocks: &mut Vec<MarkdownBlock>, lines: &mut Vec<String>| {
        if !lines.is_empty() {
            let joined = lines.join("\n");
            if !joined.trim().is_empty() {
                blocks.push(MarkdownBlock::BlockQuote(joined));
            }
            lines.clear();
        }
    };

    for raw_line in input.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start();

        if in_code_fence {
            if is_closing_fence(trimmed, fence_marker, fence_len) {
                blocks.push(MarkdownBlock::CodeBlock {
                    lang: code_lang.take(),
                    code: code_lines.join("\n"),
                });
                code_lines.clear();
                in_code_fence = false;
            } else {
                code_lines.push(line);
            }
            continue;
        }

        if let Some((marker, len, lang)) = parse_opening_fence(trimmed) {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_quote(&mut blocks, &mut quote_lines);
            in_code_fence = true;
            fence_marker = marker;
            fence_len = len;
            code_lang = lang;
            code_lines.clear();
            continue;
        }

        if trimmed.is_empty() {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_quote(&mut blocks, &mut quote_lines);
            continue;
        }

        if is_horizontal_rule(trimmed) {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_quote(&mut blocks, &mut quote_lines);
            blocks.push(MarkdownBlock::HorizontalRule);
            continue;
        }

        if let Some((level, text)) = parse_heading(trimmed) {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_quote(&mut blocks, &mut quote_lines);
            blocks.push(MarkdownBlock::Heading {
                level,
                text: text.to_owned(),
            });
            continue;
        }

        if let Some(quoted) = parse_blockquote(trimmed) {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            quote_lines.push(quoted.to_owned());
            continue;
        }

        if let Some((checked, text)) = parse_bullet_item(trimmed) {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_quote(&mut blocks, &mut quote_lines);
            blocks.push(MarkdownBlock::BulletItem {
                checked,
                text: text.to_owned(),
            });
            continue;
        }

        if let Some((number, text)) = parse_ordered_item(trimmed) {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_quote(&mut blocks, &mut quote_lines);
            blocks.push(MarkdownBlock::OrderedItem {
                number,
                text: text.to_owned(),
            });
            continue;
        }

        flush_quote(&mut blocks, &mut quote_lines);
        paragraph_lines.push(trimmed);
    }

    if in_code_fence {
        blocks.push(MarkdownBlock::CodeBlock {
            lang: code_lang.take(),
            code: code_lines.join("\n"),
        });
    }
    flush_paragraph(&mut blocks, &mut paragraph_lines);
    flush_quote(&mut blocks, &mut quote_lines);

    blocks
}

fn parse_opening_fence(trimmed: &str) -> Option<(char, usize, Option<String>)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = trimmed[count..].trim();
    if first == '`' && rest.contains('`') {
        return None;
    }
    let lang = if rest.is_empty() {
        None
    } else {
        rest.split_whitespace().next().map(ToOwned::to_owned)
    };
    Some((first, count, lang))
}

fn is_closing_fence(trimmed: &str, marker: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == marker).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let first = match trimmed.chars().next() {
        Some(c @ ('-' | '*' | '_')) => c,
        _ => return false,
    };
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == first {
            count += 1;
        } else if !ch.is_whitespace() {
            return false;
        }
    }
    count >= 3
}

fn parse_heading(trimmed: &str) -> Option<(u8, &str)> {
    let count = trimmed.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&count) {
        return None;
    }
    let rest = trimmed.get(count..)?;
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim_end();
    if text.is_empty() {
        return None;
    }
    Some((count as u8, text))
}

fn parse_blockquote(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix('>')?;
    Some(rest.strip_prefix(' ').unwrap_or(rest))
}

fn parse_bullet_item(trimmed: &str) -> Option<(Option<bool>, &str)> {
    let rest = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))?;
    if let Some(after) = rest.strip_prefix("[ ] ") {
        return Some((Some(false), after.trim()));
    }
    if let Some(after) = rest
        .strip_prefix("[x] ")
        .or_else(|| rest.strip_prefix("[X] "))
    {
        return Some((Some(true), after.trim()));
    }
    Some((None, rest.trim()))
}

fn parse_ordered_item(trimmed: &str) -> Option<(usize, &str)> {
    let digits_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_end == 0 {
        return None;
    }
    let number = trimmed[..digits_end].parse::<usize>().ok()?;
    let rest = trimmed.get(digits_end..)?;
    let text = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some((number, text.trim()))
}

/// Format a bead's full structured fields and links as portable Markdown.
pub fn format_bead_as_markdown(
    project_name: &str,
    bead: &Bead,
    is_blocked: bool,
    blocked_by: &[String],
    blocks: &[String],
    children: &[String],
) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}: {}\n\n", bead.id, bead.title));

    let status_display = if is_blocked && !bead.status.eq_ignore_ascii_case("blocked") {
        format!("{} (blocked)", bead.status)
    } else {
        bead.status.clone()
    };
    let issue_type = bead.issue_type.as_deref().unwrap_or("task");

    out.push_str(&format!("- **Project:** {project_name}\n"));
    out.push_str(&format!("- **Status:** {status_display}\n"));
    out.push_str(&format!("- **Priority:** P{}\n", bead.priority));
    out.push_str(&format!("- **Type:** {issue_type}\n"));

    if let Some(assignee) = non_empty(bead.assignee.as_deref()) {
        out.push_str(&format!("- **Assignee:** {assignee}\n"));
    }
    if let Some(owner) = non_empty(bead.owner.as_deref()) {
        out.push_str(&format!("- **Owner:** {owner}\n"));
    }
    if !bead.labels.is_empty() {
        out.push_str(&format!("- **Labels:** {}\n", bead.labels.join(", ")));
    }
    if let Some(parent) = non_empty(bead.parent.as_deref()) {
        out.push_str(&format!("- **Parent:** {parent}\n"));
    }
    if let Some(created) = non_empty(bead.created_at.as_deref()) {
        out.push_str(&format!("- **Created:** {created}\n"));
    }
    if !bead.updated_at.trim().is_empty() {
        out.push_str(&format!("- **Updated:** {}\n", bead.updated_at.trim()));
    }
    if let Some(started) = non_empty(bead.started_at.as_deref()) {
        out.push_str(&format!("- **Started:** {started}\n"));
    }
    if let Some(due) = non_empty(bead.due_at.as_deref()) {
        out.push_str(&format!("- **Due:** {due}\n"));
    }
    if let Some(defer) = non_empty(bead.defer_until.as_deref()) {
        out.push_str(&format!("- **Defer until:** {defer}\n"));
    }
    if let Some(closed) = non_empty(bead.closed_at.as_deref()) {
        out.push_str(&format!("- **Closed:** {closed}\n"));
    }

    for (heading, body) in [
        ("Description", bead.description.as_deref()),
        ("Design", bead.design.as_deref()),
        ("Acceptance Criteria", bead.acceptance_criteria.as_deref()),
        ("Notes", bead.notes.as_deref()),
    ] {
        if let Some(text) = non_empty(body) {
            out.push_str(&format!("\n## {heading}\n\n{text}\n"));
        }
    }

    if !blocked_by.is_empty() || !blocks.is_empty() || !children.is_empty() {
        out.push_str("\n## Relationships\n\n");
        if !blocked_by.is_empty() {
            out.push_str(&format!("- **Blocked by:** {}\n", blocked_by.join(", ")));
        }
        if !blocks.is_empty() {
            out.push_str(&format!("- **Blocks:** {}\n", blocks.join(", ")));
        }
        if !children.is_empty() {
            out.push_str(&format!("- **Children:** {}\n", children.join(", ")));
        }
    }

    out
}

/// Render the collapsible/resizable right Detail Inspector pane.
pub fn render_detail_inspector(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let can_back = app.inspector_history.can_back();
    let can_forward = app.inspector_history.can_forward();
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();

    let Some(selected_key) = app.selected_bead.clone() else {
        return div()
            .id("detail-inspector-pane")
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.bg_surface)
            .border_l_1()
            .border_color(palette.border_subtle)
            .overflow_hidden()
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.set_active_pane(ActivePane::DetailInspector, cx);
                }),
            )
            .child(render_empty_header(can_back, can_forward, palette, cx))
            .child(render_empty_state(palette))
            .into_any_element();
    };

    let bead_opt = app.store.get_bead(&selected_key).cloned();
    let Some(bead) = bead_opt else {
        return div()
            .id("detail-inspector-pane")
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.bg_surface)
            .border_l_1()
            .border_color(palette.border_subtle)
            .overflow_hidden()
            .child(render_empty_header(can_back, can_forward, palette, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .px_6()
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.text_secondary)
                            .child(format!("Issue {} not found in store", selected_key.id)),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.text_muted)
                            .child("It may have been deleted or belongs to a removed project."),
                    ),
            )
            .into_any_element();
    };

    let computed = app.store.get_computed(&selected_key).cloned();
    let is_blocked = computed.as_ref().is_some_and(|c| c.is_blocked);
    let is_closed = computed.as_ref().is_some_and(|c| c.is_closed);
    let needs_you = computed.as_ref().is_some_and(|c| c.needs_you);
    let downstream_waiting_count = computed.as_ref().map_or(0, |c| c.downstream_waiting_count);

    let index = app.store.index();
    let blocked_by_keys: Vec<BeadKey> = index
        .blocked_by
        .get(&selected_key)
        .cloned()
        .unwrap_or_default();
    let blocks_keys: Vec<BeadKey> = index
        .blocks_downstream
        .get(&selected_key)
        .cloned()
        .unwrap_or_default();
    let child_keys: Vec<BeadKey> = index
        .parent_to_children
        .get(&selected_key)
        .cloned()
        .unwrap_or_default();
    let parent_key: Option<BeadKey> = index.child_to_parent.get(&selected_key).cloned();

    let project_cfg = app.config.project_by_id(&selected_key.project_id);
    let project_name = project_cfg
        .map(|p| p.name.clone())
        .unwrap_or_else(|| selected_key.project_id.clone());
    let project_dot = project_cfg
        .map(|p| palette.project_color(p.color).0)
        .unwrap_or(palette.accent_primary);

    let md_blocked_by: Vec<String> = blocked_by_keys
        .iter()
        .map(|k| format_link_ref(&selected_key.project_id, k))
        .collect();
    let md_blocks: Vec<String> = blocks_keys
        .iter()
        .map(|k| format_link_ref(&selected_key.project_id, k))
        .collect();
    let md_children: Vec<String> = child_keys
        .iter()
        .map(|k| format_link_ref(&selected_key.project_id, k))
        .collect();
    let markdown_export = format_bead_as_markdown(
        &project_name,
        &bead,
        is_blocked,
        &md_blocked_by,
        &md_blocks,
        &md_children,
    );

    let status_options = collect_status_options(app, &selected_key.project_id);
    let is_human = is_human_origin(&bead, app);
    let now = Utc::now();

    let detail_opt = app.detail_cache.get(&selected_key);
    let detail_loading = app.detail_loading.contains(&selected_key);
    let comments: &[BeadComment] = detail_opt.map(|d| d.comments.as_slice()).unwrap_or(&[]);
    let find_query = if app.detail_find_open {
        app.detail_find_query.trim()
    } else {
        ""
    };
    let find_total = count_detail_find_matches(&bead, comments, find_query);
    let find_cursor = normalize_find_cursor(app.detail_find_cursor, find_total);

    let blocked_by_items =
        build_linked_items(app, &selected_key.project_id, &blocked_by_keys, palette);
    let blocks_items = build_linked_items(app, &selected_key.project_id, &blocks_keys, palette);
    let child_items = build_linked_items(app, &selected_key.project_id, &child_keys, palette);

    let parent_item = parent_key
        .as_ref()
        .map(|pk| build_linked_item(app, &selected_key.project_id, pk, palette));

    let has_any_markdown = [
        bead.description.as_deref(),
        bead.design.as_deref(),
        bead.acceptance_criteria.as_deref(),
        bead.notes.as_deref(),
    ]
    .iter()
    .any(|s| non_empty(*s).is_some());

    let mut scroll_body = div()
        .id("inspector-scroll-body")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .pb_6()
        .when(needs_you, |this| {
            this.child(render_needs_you_banner(
                app,
                &selected_key,
                downstream_waiting_count,
                mono_font.clone(),
                palette,
                cx,
            ))
        })
        .child(render_hero_and_controls(
            &selected_key,
            &bead,
            &project_name,
            project_dot,
            is_human,
            is_blocked,
            is_closed,
            needs_you,
            parent_item,
            &status_options,
            &mono_font,
            palette,
            cx,
        ))
        .child(render_metadata_grid(&bead, &mono_font, now, palette));

    if has_any_markdown {
        let mut sections = div()
            .flex()
            .flex_col()
            .gap_4()
            .px(px(INSPECTOR_CONTENT_PX))
            .py_4()
            .border_t_1()
            .border_color(palette.border_subtle);

        for (id_prefix, label, content) in [
            ("desc", "DESCRIPTION", bead.description.as_deref()),
            ("design", "DESIGN", bead.design.as_deref()),
            (
                "acceptance",
                "ACCEPTANCE CRITERIA",
                bead.acceptance_criteria.as_deref(),
            ),
            ("notes", "NOTES", bead.notes.as_deref()),
        ] {
            if let Some(text) = non_empty(content) {
                sections = sections.child(render_markdown_section(
                    id_prefix, label, text, find_query, &mono_font, palette,
                ));
            }
        }
        scroll_body = scroll_body.child(sections);
    }

    // Dependencies & Children section (always rendered so `+ Link` is always reachable)
    {
        let mut rel_container = div()
            .flex()
            .flex_col()
            .gap_3()
            .px(px(INSPECTOR_CONTENT_PX))
            .py_4()
            .border_t_1()
            .border_color(palette.border_subtle)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(section_label(
                        SharedString::new_static("DEPENDENCIES"),
                        palette,
                    ))
                    .child(
                        Button::new("detail-toggle-link-dep")
                            .ghost()
                            .xsmall()
                            .compact()
                            .label(if app.dep_link_open {
                                "Cancel"
                            } else {
                                "+ Link"
                            })
                            .tooltip("Link a blocking dependency")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_dep_link_input(window, cx);
                            })),
                    ),
            );

        if app.dep_link_open {
            let dep_input = app.dep_link_input.clone();
            rel_container = rel_container.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&dep_input).xsmall().cleanable(true)),
                    )
                    .child(
                        Button::new("detail-submit-link-dep")
                            .primary()
                            .xsmall()
                            .label("Link")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_dep_link(window, cx);
                            })),
                    ),
            );
        }

        if blocked_by_items.is_empty()
            && blocks_items.is_empty()
            && child_items.is_empty()
            && !app.dep_link_open
        {
            rel_container = rel_container.child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.text_muted)
                    .child("No linked dependencies."),
            );
        }

        if !blocked_by_items.is_empty() {
            rel_container = rel_container.child(render_linked_section(
                "detail-blocked-by",
                SharedString::new_static("BLOCKED BY"),
                &blocked_by_items,
                UnlinkDirection::Upstream(selected_key.clone()),
                &mono_font,
                palette,
                cx,
            ));
        }

        if !blocks_items.is_empty() {
            rel_container = rel_container.child(render_linked_section(
                "detail-blocks",
                SharedString::new_static("BLOCKS"),
                &blocks_items,
                UnlinkDirection::Downstream(selected_key.clone()),
                &mono_font,
                palette,
                cx,
            ));
        }

        if !child_items.is_empty() {
            let progress_label = computed
                .as_ref()
                .and_then(|c| c.epic_progress)
                .map(|(closed, total)| format!("CHILDREN ({closed}/{total} done)"))
                .unwrap_or_else(|| format!("CHILDREN ({})", child_items.len()));
            rel_container = rel_container.child(render_linked_section(
                "detail-children",
                SharedString::from(progress_label),
                &child_items,
                UnlinkDirection::None,
                &mono_font,
                palette,
                cx,
            ));
        }

        scroll_body = scroll_body.child(rel_container);
    }

    scroll_body = scroll_body.child(render_comments_section(
        app,
        &bead,
        comments,
        detail_loading,
        !needs_you,
        find_query,
        now,
        &mono_font,
        palette,
        cx,
    ));

    let find_bar = app
        .detail_find_open
        .then(|| render_find_bar(app, find_cursor, find_total, &mono_font, palette, cx));

    div()
        .id("detail-inspector-pane")
        .flex()
        .flex_col()
        .size_full()
        .bg(palette.bg_surface)
        .border_l_1()
        .border_color(palette.border_subtle)
        .overflow_hidden()
        .on_mouse_down(
            gpui_kit::MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.set_active_pane(ActivePane::DetailInspector, cx);
            }),
        )
        .child(render_sticky_header(
            can_back,
            can_forward,
            &selected_key,
            markdown_export,
            &mono_font,
            palette,
            cx,
        ))
        .when_some(find_bar, |this, bar| this.child(bar))
        .child(scroll_body)
        .into_any_element()
}

fn render_empty_header(
    can_back: bool,
    can_forward: bool,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_none()
        .h(px(INSPECTOR_HEADER_HEIGHT))
        .px_3()
        .border_b_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(nav_back_button(can_back, cx))
                .child(nav_forward_button(can_forward, cx))
                .child(
                    div()
                        .ml_1()
                        .text_xs()
                        .text_color(palette.text_secondary)
                        .child("Details"),
                ),
        )
        .child(close_inspector_button(cx))
}

fn render_empty_state(palette: &BeadPalette) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .child(
            div()
                .text_size(px(20.))
                .text_color(palette.text_disabled)
                .child("◎"),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .child("Select an issue to inspect its details"),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .child("j/k to navigate · ⌘\\ to hide"),
        )
}

fn render_sticky_header(
    can_back: bool,
    can_forward: bool,
    key: &BeadKey,
    markdown_export: String,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let id_for_copy = key.id.clone();
    let id_for_label = key.id.clone();
    let edit_key = key.clone();
    let project_for_refresh = key.project_id.clone();

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_none()
        .gap_1()
        .h(px(INSPECTOR_HEADER_HEIGHT))
        .px_2p5()
        .bg(palette.bg_surface)
        .border_b_1()
        .border_color(palette.border_subtle)
        // Left: Back, Forward, clickable Bead ID pill
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .min_w_0()
                .child(nav_back_button(can_back, cx))
                .child(nav_forward_button(can_forward, cx))
                .child(
                    div()
                        .id("inspector-copy-id-pill")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .h(px(22.))
                        .px_2()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(palette.border_subtle)
                        .bg(palette.bg_sidebar)
                        .font_family(mono_font.clone())
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(palette.bg_surface_hover)
                                .border_color(palette.border_strong)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(id_for_copy.clone()));
                            this.push_toast(
                                ToastLevel::Info,
                                format!("Copied ID {id_for_copy}"),
                                None,
                                cx,
                            );
                        }))
                        .child(div().truncate().child(id_for_label)),
                ),
        )
        // Right: Edit, Copy Markdown, Open in Graph, Refresh, Close
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_0p5()
                .flex_none()
                .child(
                    Button::new("inspector-edit-issue")
                        .ghost()
                        .xsmall()
                        .compact()
                        .label("Edit")
                        .tooltip("Edit Issue")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_edit_modal(edit_key.clone(), window, cx);
                        })),
                )
                .child(
                    Button::new("inspector-copy-markdown")
                        .ghost()
                        .xsmall()
                        .compact()
                        .label("MD")
                        .tooltip("Copy as Markdown")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                markdown_export.clone(),
                            ));
                            this.push_toast(
                                ToastLevel::Success,
                                "Copied issue as Markdown",
                                None,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("inspector-open-graph")
                        .ghost()
                        .xsmall()
                        .compact()
                        .label("Graph")
                        .tooltip("Open in Dependency Graph (4)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.graph_state.scope =
                                crate::ui::views::graph_view::GraphScopeMode::SelectedSubgraph;
                            this.graph_state.pending_auto_fit = true;
                            this.set_view(ActiveView::Graph, cx);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("inspector-refresh")
                        .ghost()
                        .xsmall()
                        .compact()
                        .icon(IconName::RefreshCw)
                        .tooltip("Refresh Project")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.refresh_project(project_for_refresh.clone(), cx);
                        })),
                )
                .child(close_inspector_button(cx)),
        )
}

fn nav_back_button(can_back: bool, cx: &mut Context<BeadboardApp>) -> impl IntoElement + use<> {
    Button::new("inspector-back")
        .ghost()
        .xsmall()
        .compact()
        .icon(IconName::ChevronLeft)
        .disabled(!can_back)
        .tooltip("Back (⌘[)")
        .on_click(cx.listener(|this, _, _, cx| {
            this.inspector_back(cx);
        }))
}

fn nav_forward_button(
    can_forward: bool,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    Button::new("inspector-forward")
        .ghost()
        .xsmall()
        .compact()
        .icon(IconName::ChevronRight)
        .disabled(!can_forward)
        .tooltip("Forward (⌘])")
        .on_click(cx.listener(|this, _, _, cx| {
            this.inspector_forward(cx);
        }))
}

fn close_inspector_button(cx: &mut Context<BeadboardApp>) -> impl IntoElement + use<> {
    Button::new("inspector-close")
        .ghost()
        .xsmall()
        .compact()
        .icon(IconName::Close)
        .tooltip("Close Inspector (⌘\\)")
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_inspector(cx);
        }))
}

#[allow(clippy::too_many_arguments)]
fn render_hero_and_controls(
    key: &BeadKey,
    bead: &Bead,
    project_name: &str,
    project_dot: Hsla,
    is_human: bool,
    is_blocked: bool,
    is_closed: bool,
    needs_you: bool,
    parent_item: Option<LinkedBeadItem>,
    status_options: &[(String, String, Option<StatusCategory>)],
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let origin_label = if is_human { "👤 Human" } else { "🤖 Agent" };
    let origin_bg = if is_human {
        palette.bg_selected
    } else {
        palette.bg_sidebar
    };
    let origin_text = if is_human {
        palette.accent_primary
    } else {
        palette.text_secondary
    };

    let mut hero = div()
        .flex()
        .flex_col()
        .gap_3()
        .px(px(INSPECTOR_CONTENT_PX))
        .pt_4()
        .pb_4();

    // Optional parent breadcrumb
    if let Some(parent) = parent_item {
        let parent_target = parent.key.clone();
        let parent_id = parent.display_id.clone();
        let parent_title = parent.title.clone();
        let parent_dot = parent.project_dot;
        let is_cross = parent.is_cross_project;

        hero = hero.child(
            div()
                .id("inspector-parent-breadcrumb")
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .cursor_pointer()
                .hover(|s| s.text_color(palette.accent_primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_bead(Some(parent_target.clone()), cx);
                }))
                .child("↑")
                .when(is_cross, |this| {
                    this.child(div().size(px(6.)).rounded_full().bg(parent_dot))
                })
                .child(div().font_family(mono_font.clone()).child(parent_id))
                .child(div().truncate().child(parent_title)),
        );
    }

    // Project chip + Origin badge + Needs You pill
    let mut chip_row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1p5()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(20.))
                .px_2()
                .rounded(px(4.))
                .bg(palette.bg_sidebar)
                .border_1()
                .border_color(palette.border_subtle)
                .text_size(px(11.))
                .text_color(palette.text_secondary)
                .child(div().size(px(6.)).rounded_full().bg(project_dot))
                .child(project_name.to_owned()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .h(px(20.))
                .px_2()
                .rounded(px(4.))
                .bg(origin_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .text_size(px(11.))
                .text_color(origin_text)
                .child(origin_label),
        );

    if needs_you {
        let ny_style = palette.status_style("needs_you", None, false, true);
        chip_row = chip_row.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(20.))
                .px_2()
                .rounded(px(4.))
                .bg(ny_style.pill_bg)
                .border_1()
                .border_color(ny_style.pill_border)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ny_style.pill_text)
                .child(ny_style.glyph)
                .child("Needs You"),
        );
    }

    hero = hero.child(chip_row);

    // 15px semi-bold hero title
    hero = hero.child(
        div()
            .text_size(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .line_height(px(22.))
            .text_color(palette.text_primary)
            .child(bead.title.clone()),
    );

    // Inline Status Selector Strip
    let current_status = bead.status.trim().to_ascii_lowercase();
    let status_strip = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(section_label(SharedString::new_static("STATUS"), palette))
        .child(
            div().flex().flex_row().flex_wrap().gap_1().children(
                status_options
                    .iter()
                    .enumerate()
                    .map(|(idx, (value, label, category))| {
                        let is_active = current_status == value.to_ascii_lowercase();
                        let style = palette.status_style(
                            value,
                            *category,
                            is_active && is_blocked && value.eq_ignore_ascii_case("open"),
                            false,
                        );
                        let project_id = key.project_id.clone();
                        let bead_id = key.id.clone();
                        let target_status = value.clone();
                        let display_label = label.clone();
                        let was_closed = is_closed;

                        div()
                            .id(("detail-status-pill", idx))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .h(px(22.))
                            .px_2()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(if is_active {
                                style.pill_border
                            } else {
                                palette.border_subtle
                            })
                            .bg(if is_active {
                                style.pill_bg
                            } else {
                                Hsla::transparent_black()
                            })
                            .text_size(px(11.))
                            .font_weight(if is_active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_active {
                                style.pill_text
                            } else {
                                palette.text_secondary
                            })
                            .cursor_pointer()
                            .hover(|s| {
                                if is_active {
                                    s
                                } else {
                                    s.bg(palette.bg_surface_hover)
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if is_active {
                                    return;
                                }
                                dispatch_status_change(
                                    this,
                                    project_id.clone(),
                                    bead_id.clone(),
                                    target_status.clone(),
                                    display_label.clone(),
                                    was_closed,
                                    cx,
                                );
                            }))
                            .child(
                                div()
                                    .text_color(if is_active {
                                        style.glyph_color
                                    } else {
                                        palette.text_muted
                                    })
                                    .child(style.glyph),
                            )
                            .child(label.clone())
                    }),
            ),
        );

    // Inline Priority Selector Strip (P0-P4)
    let current_priority = bead.priority;
    let priority_strip = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(section_label(SharedString::new_static("PRIORITY"), palette))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1()
                .children((0u8..=4u8).map(|prio| {
                    let is_active = current_priority == prio;
                    let style = palette.priority_style(prio, is_closed && !is_active);
                    let project_id = key.project_id.clone();
                    let bead_id = key.id.clone();

                    div()
                        .id(("detail-prio-pill", prio as usize))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .h(px(22.))
                        .min_w(px(32.))
                        .px_2()
                        .rounded(px(5.))
                        .border_1()
                        .border_color(if is_active {
                            if prio == 4 {
                                palette.border_strong
                            } else {
                                style.border
                            }
                        } else {
                            palette.border_subtle
                        })
                        .bg(if is_active {
                            if prio == 4 {
                                palette.bg_sidebar
                            } else {
                                style.bg
                            }
                        } else {
                            Hsla::transparent_black()
                        })
                        .font_family(mono_font.clone())
                        .text_size(px(11.))
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if is_active {
                            style.text
                        } else {
                            palette.text_secondary
                        })
                        .cursor_pointer()
                        .hover(|s| {
                            if is_active {
                                s
                            } else {
                                s.bg(palette.bg_surface_hover)
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if is_active {
                                return;
                            }
                            dispatch_priority_change(
                                this,
                                project_id.clone(),
                                bead_id.clone(),
                                prio,
                                cx,
                            );
                        }))
                        .child(style.label)
                })),
        );

    hero.child(status_strip).child(priority_strip)
}

fn render_metadata_grid(
    bead: &Bead,
    mono_font: &SharedString,
    now: DateTime<Utc>,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let issue_type = bead.issue_type.as_deref().unwrap_or("task");
    let type_glyph = match issue_type.to_ascii_lowercase().as_str() {
        "epic" => "◆",
        "bug" => "●",
        "feature" => "★",
        "chore" => "◇",
        _ => "▪",
    };

    let mut grid = div()
        .flex()
        .flex_col()
        .gap_2()
        .px(px(INSPECTOR_CONTENT_PX))
        .py_3p5()
        .border_t_1()
        .border_color(palette.border_subtle);

    // Type
    grid = grid.child(meta_row(
        "Type",
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(20.))
            .px_2()
            .rounded(px(4.))
            .border_1()
            .border_color(palette.border_subtle)
            .bg(palette.bg_sidebar)
            .text_size(px(11.))
            .text_color(palette.text_primary)
            .child(div().text_color(palette.text_muted).child(type_glyph))
            .child(issue_type.to_owned()),
        palette,
    ));

    // Assignee
    if let Some(assignee) = non_empty(bead.assignee.as_deref()) {
        grid = grid.child(meta_row(
            "Assignee",
            div()
                .text_xs()
                .text_color(palette.text_primary)
                .child(assignee.to_owned()),
            palette,
        ));
    } else {
        grid = grid.child(meta_row(
            "Assignee",
            div()
                .text_xs()
                .text_color(palette.text_muted)
                .child("Unassigned"),
            palette,
        ));
    }

    // Owner
    if let Some(owner) = non_empty(bead.owner.as_deref()) {
        grid = grid.child(meta_row(
            "Owner",
            div()
                .text_xs()
                .text_color(palette.text_primary)
                .child(owner.to_owned()),
            palette,
        ));
    }

    // Labels
    if !bead.labels.is_empty() {
        grid = grid.child(meta_row(
            "Labels",
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .children(bead.labels.iter().map(|label| {
                    div()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(palette.bg_sidebar)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(11.))
                        .text_color(palette.text_secondary)
                        .child(label.clone())
                })),
            palette,
        ));
    }

    // Timestamps
    for (label, raw_ts) in [
        ("Created", bead.created_at.as_deref()),
        ("Updated", Some(bead.updated_at.as_str())),
        ("Started", bead.started_at.as_deref()),
        ("Due", bead.due_at.as_deref()),
        ("Defer until", bead.defer_until.as_deref()),
        ("Closed", bead.closed_at.as_deref()),
    ] {
        if let Some(ts) = non_empty(raw_ts) {
            let formatted = format_date_with_age(ts, now);
            grid = grid.child(meta_row(
                label,
                div()
                    .font_family(mono_font.clone())
                    .text_size(px(11.))
                    .text_color(palette.text_secondary)
                    .child(formatted),
                palette,
            ));
        }
    }

    grid
}

fn meta_row<V: IntoElement>(
    label: &'static str,
    value: V,
    palette: &BeadPalette,
) -> impl IntoElement + use<V> {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .child(
            div()
                .w(px(84.))
                .flex_none()
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .flex_1()
                .min_w_0()
                .child(value),
        )
}

fn section_label(label: SharedString, palette: &BeadPalette) -> impl IntoElement + use<> {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_muted)
        .child(label)
}

fn render_markdown_section(
    id_prefix: &'static str,
    label: &'static str,
    content: &str,
    find_query: &str,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let blocks = parse_markdown_blocks(content);
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(section_label(SharedString::new_static(label), palette))
        .child(render_markdown_blocks(
            id_prefix, &blocks, find_query, mono_font, palette,
        ))
}

fn render_highlighted_text(
    text: &str,
    find_query: &str,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let owned = text.to_owned();
    let ranges = find_match_ranges(&owned, find_query);
    if ranges.is_empty() {
        return StyledText::new(owned).into_any_element();
    }
    let style = HighlightStyle {
        background_color: Some(palette.warning_accent.alpha(if palette.is_dark {
            0.34
        } else {
            0.30
        })),
        color: Some(palette.text_primary),
        ..Default::default()
    };
    let highlights = ranges.into_iter().map(|r| (r, style));
    StyledText::new(owned)
        .with_highlights(highlights)
        .into_any_element()
}

fn render_markdown_blocks(
    id_prefix: &'static str,
    blocks: &[MarkdownBlock],
    find_query: &str,
    mono_font: &SharedString,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let mut container = div().flex().flex_col().gap_2();

    for (idx, block) in blocks.iter().enumerate() {
        let el = match block {
            MarkdownBlock::Heading { level, text } => {
                let size = match level {
                    1 => px(14.),
                    2 => px(13.),
                    _ => px(12.5),
                };
                div()
                    .pt_1()
                    .text_size(size)
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(20.))
                    .text_color(palette.text_primary)
                    .child(render_highlighted_text(text, find_query, palette))
                    .into_any_element()
            }
            MarkdownBlock::Paragraph(text) => div()
                .text_size(px(13.))
                .line_height(px(19.5))
                .text_color(palette.text_primary)
                .child(render_highlighted_text(text, find_query, palette))
                .into_any_element(),
            MarkdownBlock::BulletItem { checked, text } => {
                let (marker, marker_color) = match checked {
                    Some(true) => ("☑", palette.live_dot),
                    Some(false) => ("☐", palette.text_muted),
                    None => ("•", palette.text_muted),
                };
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .pl_1()
                    .child(
                        div()
                            .flex_none()
                            .w(px(12.))
                            .text_size(px(12.))
                            .line_height(px(19.5))
                            .text_color(marker_color)
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .line_height(px(19.5))
                            .text_color(palette.text_primary)
                            .child(render_highlighted_text(text, find_query, palette)),
                    )
                    .into_any_element()
            }
            MarkdownBlock::OrderedItem { number, text } => div()
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .pl_1()
                .child(
                    div()
                        .flex_none()
                        .min_w(px(18.))
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .line_height(px(19.5))
                        .text_color(palette.text_muted)
                        .child(format!("{number}.")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(19.5))
                        .text_color(palette.text_primary)
                        .child(render_highlighted_text(text, find_query, palette)),
                )
                .into_any_element(),
            MarkdownBlock::CodeBlock { lang, code } => div()
                .id((id_prefix, idx))
                .flex()
                .flex_col()
                .w_full()
                .rounded(px(6.))
                .bg(palette.bg_sidebar)
                .border_1()
                .border_color(palette.border_subtle)
                .overflow_hidden()
                .when_some(lang.as_ref(), |this, l| {
                    this.child(
                        div()
                            .px_2p5()
                            .py_1()
                            .border_b_1()
                            .border_color(palette.border_subtle)
                            .font_family(mono_font.clone())
                            .text_size(px(10.))
                            .text_color(palette.text_muted)
                            .child(l.clone()),
                    )
                })
                .child(
                    div()
                        .px_2p5()
                        .py_2()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .line_height(px(17.25))
                        .text_color(palette.text_primary)
                        .child(render_highlighted_text(code, find_query, palette)),
                )
                .into_any_element(),
            MarkdownBlock::BlockQuote(text) => div()
                .pl_3()
                .py_0p5()
                .border_l_2()
                .border_color(palette.border_strong)
                .text_size(px(12.5))
                .line_height(px(18.75))
                .text_color(palette.text_secondary)
                .child(render_highlighted_text(text, find_query, palette))
                .into_any_element(),
            MarkdownBlock::HorizontalRule => div()
                .w_full()
                .h(px(1.))
                .my_1()
                .bg(palette.border_subtle)
                .into_any_element(),
        };
        container = container.child(el);
    }

    container
}

#[derive(Clone)]
struct LinkedBeadItem {
    key: BeadKey,
    display_id: String,
    title: String,
    status: String,
    category: StatusCategory,
    is_blocked: bool,
    is_closed: bool,
    needs_you: bool,
    is_cross_project: bool,
    project_dot: Hsla,
}

#[derive(Clone)]
enum UnlinkDirection {
    /// Current bead depends on target bead (`current -> target`).
    Upstream(BeadKey),
    /// Target bead depends on current bead (`target -> current`).
    Downstream(BeadKey),
    /// Parent-child link (no quick-unlink button).
    None,
}

fn build_linked_items(
    app: &BeadboardApp,
    current_project_id: &str,
    keys: &[BeadKey],
    palette: &BeadPalette,
) -> Vec<LinkedBeadItem> {
    keys.iter()
        .map(|k| build_linked_item(app, current_project_id, k, palette))
        .collect()
}

fn build_linked_item(
    app: &BeadboardApp,
    current_project_id: &str,
    key: &BeadKey,
    palette: &BeadPalette,
) -> LinkedBeadItem {
    let bead = app.store.get_bead(key);
    let computed = app.store.get_computed(key);
    let status = bead
        .map(|b| b.status.clone())
        .unwrap_or_else(|| "open".to_owned());
    let category = app.store.index().status_category(&key.project_id, &status);
    let is_cross_project = key.project_id != current_project_id;
    let project_dot = app
        .config
        .project_by_id(&key.project_id)
        .map(|p| palette.project_color(p.color).0)
        .unwrap_or(palette.accent_primary);

    LinkedBeadItem {
        key: key.clone(),
        display_id: key.id.clone(),
        title: bead
            .map(|b| b.title.clone())
            .unwrap_or_else(|| "(external bead)".to_owned()),
        status,
        category,
        is_blocked: computed.is_some_and(|c| c.is_blocked),
        is_closed: computed.is_some_and(|c| c.is_closed),
        needs_you: computed.is_some_and(|c| c.needs_you),
        is_cross_project,
        project_dot,
    }
}

fn render_linked_section(
    id_prefix: &'static str,
    label: SharedString,
    items: &[LinkedBeadItem],
    unlink: UnlinkDirection,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(section_label(label, palette))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .children(items.iter().enumerate().map(|(idx, item)| {
                    let style = palette.status_style(
                        &item.status,
                        Some(item.category),
                        item.is_blocked,
                        item.needs_you,
                    );
                    let target_key = item.key.clone();
                    let unlink_dir = unlink.clone();
                    let can_unlink = !matches!(unlink_dir, UnlinkDirection::None);
                    let cross_dot = if item.is_cross_project {
                        Some(item.project_dot)
                    } else {
                        None
                    };
                    let title_color = if item.is_closed {
                        palette.text_secondary
                    } else {
                        palette.text_primary
                    };

                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(palette.border_subtle)
                        .bg(palette.bg_canvas)
                        .hover(|s| s.bg(palette.bg_surface_hover))
                        .child(
                            div()
                                .id((id_prefix, idx))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .flex_1()
                                .min_w_0()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_bead(Some(target_key.clone()), cx);
                                }))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(style.glyph_color)
                                        .child(style.glyph),
                                )
                                .when_some(cross_dot, |this, dot| {
                                    this.child(
                                        div().flex_none().size(px(6.)).rounded_full().bg(dot),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(10.))
                                            .text_color(palette.text_muted)
                                            .child("↗"),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(mono_font.clone())
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(item.display_id.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(title_color)
                                        .child(item.title.clone()),
                                ),
                        )
                        .when(can_unlink, |this| {
                            let target_for_unlink = item.key.clone();
                            let unlink_id = format!("{id_prefix}-unlink-{idx}");
                            this.child(
                                Button::new(SharedString::from(unlink_id))
                                    .ghost()
                                    .xsmall()
                                    .compact()
                                    .icon(IconName::Close)
                                    .tooltip("Remove dependency")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        dispatch_remove_dep(
                                            this,
                                            &unlink_dir,
                                            &target_for_unlink,
                                            cx,
                                        );
                                    })),
                            )
                        })
                })),
        )
}

fn render_find_bar(
    app: &BeadboardApp,
    find_cursor: usize,
    find_total: usize,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let input = app.detail_find_input.clone();
    let count_label = if find_total == 0 {
        "0/0".to_owned()
    } else {
        format!("{}/{find_total}", find_cursor + 1)
    };

    div()
        .id("inspector-find-bar")
        .flex()
        .flex_row()
        .items_center()
        .flex_none()
        .gap_1p5()
        .px_2p5()
        .py_1p5()
        .bg(palette.bg_sidebar)
        .border_b_1()
        .border_color(palette.border_subtle)
        .child(
            div().flex_1().min_w_0().child(
                Input::new(&input)
                    .xsmall()
                    .prefix(IconName::Search)
                    .cleanable(true),
            ),
        )
        .child(
            div()
                .flex_none()
                .min_w(px(32.))
                .text_right()
                .font_family(mono_font.clone())
                .text_size(px(10.5))
                .text_color(palette.text_muted)
                .child(count_label),
        )
        .child(
            Button::new("detail-find-prev")
                .ghost()
                .xsmall()
                .compact()
                .label("↑")
                .disabled(find_total == 0)
                .tooltip("Previous Match")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.detail_find_cursor =
                        step_find_cursor(this.detail_find_cursor, find_total, false);
                    cx.notify();
                })),
        )
        .child(
            Button::new("detail-find-next")
                .ghost()
                .xsmall()
                .compact()
                .label("↓")
                .disabled(find_total == 0)
                .tooltip("Next Match")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.detail_find_cursor =
                        step_find_cursor(this.detail_find_cursor, find_total, true);
                    cx.notify();
                })),
        )
        .child(
            Button::new("detail-find-close")
                .ghost()
                .xsmall()
                .compact()
                .icon(IconName::Close)
                .tooltip("Close Find (Esc)")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_detail_find(window, cx);
                })),
        )
}

fn render_needs_you_banner(
    app: &BeadboardApp,
    key: &BeadKey,
    downstream_waiting_count: usize,
    mono_font: SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let needs_style = palette.status_style("needs_you", None, false, true);
    let blocked_style = palette.status_style("blocked", None, true, false);
    let comment_input = app.comment_input.clone();
    let submitting = app.comment_submitting;
    let respond_close_key = key.clone();
    let respond_open_key = key.clone();
    let dismiss_key = key.clone();

    let blast_label = if downstream_waiting_count == 1 {
        "Blocks 1 downstream bead".to_owned()
    } else {
        format!("Blocks {downstream_waiting_count} downstream beads")
    };

    div()
        .id("inspector-needs-you-banner")
        .relative()
        .flex()
        .flex_col()
        .gap_2p5()
        .px(px(INSPECTOR_CONTENT_PX))
        .py_3p5()
        .bg(needs_style.pill_bg)
        .border_b_1()
        .border_color(needs_style.pill_border)
        .overflow_hidden()
        // Solid rose left accent stripe
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(3.))
                .bg(needs_style.glyph_color),
        )
        // Header + downstream blast radius pill
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(needs_style.glyph_color)
                                .child("●"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(needs_style.pill_text)
                                .child("Needs You — Agent waiting for your decision"),
                        ),
                )
                .when(downstream_waiting_count > 0, |this| {
                    this.child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(blocked_style.pill_bg)
                            .border_1()
                            .border_color(blocked_style.pill_border)
                            .font_family(mono_font.clone())
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(blocked_style.pill_text)
                            .child(blast_label),
                    )
                }),
        )
        // Response composer (reuses `app.comment_input` — comments section hides its duplicate)
        .child(Textarea::new(&comment_input).h(px(72.)))
        // 3 action buttons: Respond & Close (primary rose), Respond (secondary), Dismiss (ghost)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    div()
                        .id("needs-you-respond-close")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .h(px(24.))
                        .px_2p5()
                        .rounded(px(6.))
                        .bg(if submitting {
                            Hsla::from(rgb(0xBE123C)).alpha(0.55)
                        } else {
                            Hsla::from(rgb(0xBE123C))
                        })
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(Hsla::from(rgb(0xFFFFFF)))
                        .when(!submitting, |this| {
                            this.cursor_pointer()
                                .hover(|s| s.bg(Hsla::from(rgb(0x9F1239))))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    dispatch_human_respond(
                                        this,
                                        respond_close_key.clone(),
                                        true,
                                        downstream_waiting_count,
                                        window,
                                        cx,
                                    );
                                }))
                        })
                        .child("Respond & Close"),
                )
                .child(
                    Button::new("needs-you-respond")
                        .outline()
                        .xsmall()
                        .label("Respond")
                        .disabled(submitting)
                        .tooltip("Post response and keep bead open")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            dispatch_human_respond(
                                this,
                                respond_open_key.clone(),
                                false,
                                downstream_waiting_count,
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("needs-you-dismiss")
                        .ghost()
                        .xsmall()
                        .label("Dismiss")
                        .disabled(submitting)
                        .tooltip("Dismiss human flag and close")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            dispatch_human_dismiss(this, dismiss_key.clone(), cx);
                        })),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_comments_section(
    app: &BeadboardApp,
    bead: &Bead,
    comments: &[BeadComment],
    detail_loading: bool,
    show_composer: bool,
    find_query: &str,
    now: DateTime<Utc>,
    mono_font: &SharedString,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let count = comments.len().max(bead.comment_count);
    let count_label = if count == 1 {
        "1 comment".to_owned()
    } else {
        format!("{count} comments")
    };
    let comment_input = app.comment_input.clone();
    let submitting = app.comment_submitting;

    let mut ordered: Vec<&BeadComment> = comments.iter().collect();
    ordered.sort_by(|a, b| a.created_at.cmp(&b.created_at));

    let mut section = div()
        .flex()
        .flex_col()
        .gap_2p5()
        .px(px(INSPECTOR_CONTENT_PX))
        .py_4()
        .border_t_1()
        .border_color(palette.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(section_label(SharedString::new_static("COMMENTS"), palette))
                .child(
                    div()
                        .px_1p5()
                        .py(px(1.))
                        .rounded(px(10.))
                        .bg(palette.bg_sidebar)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .font_family(mono_font.clone())
                        .text_size(px(10.))
                        .text_color(palette.text_secondary)
                        .child(count_label),
                ),
        );

    if detail_loading && ordered.is_empty() {
        section = section.child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("Loading comments…"),
        );
    } else if ordered.is_empty() {
        section = section.child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("No comments yet."),
        );
    } else {
        let mut thread = div().flex().flex_col().gap_2();
        for (idx, comment) in ordered.into_iter().enumerate() {
            let author = non_empty(comment.author.as_deref()).unwrap_or("unknown");
            let is_human = app.config.is_human_actor(author);
            let badge_label = if is_human { "👤 Human" } else { "🤖 Agent" };
            let badge_bg = if is_human {
                palette.bg_selected
            } else {
                palette.bg_surface
            };
            let badge_text = if is_human {
                palette.accent_primary
            } else {
                palette.text_secondary
            };
            let age = comment
                .created_at
                .as_deref()
                .map(|ts| format_relative_age(ts, now))
                .unwrap_or_default();
            let blocks = parse_markdown_blocks(&comment.body);
            let comment_id_prefix: &'static str = if idx % 2 == 0 { "cmt-a" } else { "cmt-b" };

            thread = thread.child(
                div()
                    .id(("detail-comment", idx))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .p_2p5()
                    .rounded(px(6.))
                    .bg(palette.bg_sidebar)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_none()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(badge_bg)
                                            .border_1()
                                            .border_color(palette.border_subtle)
                                            .text_size(px(10.))
                                            .text_color(badge_text)
                                            .child(badge_label),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(palette.text_primary)
                                            .child(author.to_owned()),
                                    ),
                            )
                            .when(!age.is_empty(), |this| {
                                this.child(
                                    div()
                                        .flex_none()
                                        .font_family(mono_font.clone())
                                        .text_size(px(10.5))
                                        .text_color(palette.text_muted)
                                        .child(age),
                                )
                            }),
                    )
                    .child(render_markdown_blocks(
                        comment_id_prefix,
                        &blocks,
                        find_query,
                        mono_font,
                        palette,
                    )),
            );
        }
        section = section.child(thread);
    }

    // Persistent comment composer (hidden when rendered in the Needs You banner above)
    if show_composer {
        section = section.child(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .pt_1()
                .child(Textarea::new(&comment_input).h(px(72.)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child("Markdown supported · ⌘Enter to post"),
                        )
                        .child(
                            Button::new("detail-submit-comment")
                                .primary()
                                .xsmall()
                                .label("Comment (⌘Enter)")
                                .loading(submitting)
                                .disabled(submitting)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit_comment(window, cx);
                                })),
                        ),
                ),
        );
    } else {
        section = section.child(
            div()
                .pt_1()
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .child("Reply using the Needs You action banner above."),
        );
    }

    section
}

/// Find all non-overlapping case-insensitive byte ranges of `query` within `text`.
///
/// Always returns valid UTF-8 character boundaries safe for `StyledText::with_highlights`.
pub fn find_match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || text.is_empty() {
        return Vec::new();
    }

    let lower_text = text.to_ascii_lowercase();
    let mut ranges = Vec::new();
    let mut offset = 0usize;
    while let Some(pos) = lower_text[offset..].find(&q) {
        let start = offset + pos;
        let end = start + q.len();
        if text.is_char_boundary(start) && text.is_char_boundary(end) {
            ranges.push(start..end);
        }
        offset = end;
    }
    ranges
}

/// Count non-overlapping case-insensitive matches of `query` in `text`.
pub fn count_find_matches_in_text(text: &str, query: &str) -> usize {
    find_match_ranges(text, query).len()
}

/// Count total Find-in-Details matches across Description, Design, Acceptance Criteria,
/// Notes, and all loaded comments.
pub fn count_detail_find_matches(bead: &Bead, comments: &[BeadComment], query: &str) -> usize {
    if query.trim().is_empty() {
        return 0;
    }
    let mut total = 0usize;
    for field in [
        bead.description.as_deref(),
        bead.design.as_deref(),
        bead.acceptance_criteria.as_deref(),
        bead.notes.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        total += count_find_matches_in_text(field, query);
    }
    for comment in comments {
        total += count_find_matches_in_text(&comment.body, query);
    }
    total
}

/// Clamp `cursor` into `0..total`, returning `0` when `total == 0`.
pub fn normalize_find_cursor(cursor: usize, total: usize) -> usize {
    if total == 0 { 0 } else { cursor % total }
}

/// Step the Find-in-Details match cursor forward or backward with wrap-around.
pub fn step_find_cursor(cursor: usize, total: usize, forward: bool) -> usize {
    if total == 0 {
        return 0;
    }
    let curr = cursor % total;
    if forward {
        (curr + 1) % total
    } else if curr == 0 {
        total - 1
    } else {
        curr - 1
    }
}

fn dispatch_human_respond(
    app: &mut BeadboardApp,
    key: BeadKey,
    close: bool,
    downstream_waiting_count: usize,
    window: &mut gpui_kit::Window,
    cx: &mut Context<BeadboardApp>,
) {
    if app.comment_submitting {
        return;
    }
    let text = app.comment_input.read(cx).value().trim().to_owned();
    if text.is_empty() {
        app.push_toast(
            ToastLevel::Warning,
            "Type your response before sending",
            None,
            cx,
        );
        return;
    }
    let Some(project_cfg) = app.config.project_by_id(&key.project_id).cloned() else {
        app.push_toast(
            ToastLevel::Error,
            format!("Project {} not configured", key.project_id),
            None,
            cx,
        );
        return;
    };
    app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
    let Some(actor) = app.actors.get(&key.project_id) else {
        return;
    };

    app.comment_submitting = true;
    if close {
        app.focus_state.optimistically_resolved.insert(key.clone());
    }
    cx.notify();

    let fut = actor.human_respond(&key.id, &text, close);
    let weak_this = cx.entity().downgrade();
    window
        .spawn(cx, async move |cx| {
            let res = fut.await;
            let _ = cx.update(|window, cx| {
                let _ = weak_this.update(cx, |app, cx| {
                    app.comment_submitting = false;
                    match res {
                        Ok(()) => {
                            app.comment_input
                                .update(cx, |state, cx| state.set_value("", window, cx));
                            app.refresh_project(key.project_id.clone(), cx);
                            app.fetch_detail(key.clone(), cx);
                            let msg = if close {
                                if downstream_waiting_count == 1 {
                                    format!(
                                        "Responded & closed {} — 1 downstream bead unblocked",
                                        key.id
                                    )
                                } else if downstream_waiting_count > 1 {
                                    format!(
                                        "Responded & closed {} — {downstream_waiting_count} downstream beads unblocked",
                                        key.id
                                    )
                                } else {
                                    format!("Responded & closed {}", key.id)
                                }
                            } else {
                                format!("Responded to {} (kept open)", key.id)
                            };
                            app.push_toast(ToastLevel::Success, msg, None, cx);
                        }
                        Err(err) => {
                            if close {
                                app.focus_state.optimistically_resolved.remove(&key);
                            }
                            app.push_toast(
                                ToastLevel::Error,
                                format!("Failed to respond to {}: {err}", key.id),
                                None,
                                cx,
                            );
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
}

fn dispatch_human_dismiss(app: &mut BeadboardApp, key: BeadKey, cx: &mut Context<BeadboardApp>) {
    if app.comment_submitting {
        return;
    }
    let Some(project_cfg) = app.config.project_by_id(&key.project_id).cloned() else {
        app.push_toast(
            ToastLevel::Error,
            format!("Project {} not configured", key.project_id),
            None,
            cx,
        );
        return;
    };
    app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
    let Some(actor) = app.actors.get(&key.project_id) else {
        return;
    };

    app.comment_submitting = true;
    app.focus_state.optimistically_resolved.insert(key.clone());
    cx.notify();

    let fut = actor.human_dismiss(&key.id, true);
    cx.spawn(async move |this, cx| {
        let res = fut.await;
        let _ = this.update(cx, |app, cx| {
            app.comment_submitting = false;
            match res {
                Ok(()) => {
                    app.refresh_project(key.project_id.clone(), cx);
                    app.fetch_detail(key.clone(), cx);
                    app.push_toast(
                        ToastLevel::Success,
                        format!("Dismissed {}", key.id),
                        None,
                        cx,
                    );
                }
                Err(err) => {
                    app.focus_state.optimistically_resolved.remove(&key);
                    app.push_toast(
                        ToastLevel::Error,
                        format!("Failed to dismiss {}: {err}", key.id),
                        None,
                        cx,
                    );
                }
            }
            cx.notify();
        });
    })
    .detach();
}

fn dispatch_status_change(
    app: &mut BeadboardApp,
    project_id: String,
    bead_id: String,
    target_status: String,
    display_label: String,
    was_closed: bool,
    cx: &mut Context<BeadboardApp>,
) {
    let Some(project_cfg) = app.config.project_by_id(&project_id).cloned() else {
        app.push_toast(
            ToastLevel::Error,
            format!("Project {project_id} not configured"),
            None,
            cx,
        );
        return;
    };
    app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
    let Some(actor) = app.actors.get(&project_id) else {
        return;
    };

    let lower = target_status.to_ascii_lowercase();
    enum StatusOp {
        Close,
        Reopen,
        Update,
    }
    let op = if lower == "closed" {
        StatusOp::Close
    } else if lower == "open" && was_closed {
        StatusOp::Reopen
    } else {
        StatusOp::Update
    };

    match op {
        StatusOp::Close => {
            let fut = actor.close(&bead_id, None);
            cx.spawn(async move |this, cx| {
                let res = fut.await;
                finish_mutation(
                    this,
                    cx,
                    project_id,
                    format!("{bead_id} → {display_label}"),
                    format!("Failed to close {bead_id}"),
                    res,
                );
            })
            .detach();
        }
        StatusOp::Reopen => {
            let fut = actor.reopen(&bead_id);
            cx.spawn(async move |this, cx| {
                let res = fut.await;
                finish_mutation(
                    this,
                    cx,
                    project_id,
                    format!("{bead_id} → {display_label}"),
                    format!("Failed to reopen {bead_id}"),
                    res,
                );
            })
            .detach();
        }
        StatusOp::Update => {
            let fut = actor.update(&bead_id, UpdateBeadInput::new().status(target_status));
            cx.spawn(async move |this, cx| {
                let res = fut.await;
                finish_mutation(
                    this,
                    cx,
                    project_id,
                    format!("{bead_id} → {display_label}"),
                    format!("Failed to update status on {bead_id}"),
                    res,
                );
            })
            .detach();
        }
    }
}

fn dispatch_priority_change(
    app: &mut BeadboardApp,
    project_id: String,
    bead_id: String,
    priority: u8,
    cx: &mut Context<BeadboardApp>,
) {
    let Some(project_cfg) = app.config.project_by_id(&project_id).cloned() else {
        app.push_toast(
            ToastLevel::Error,
            format!("Project {project_id} not configured"),
            None,
            cx,
        );
        return;
    };
    app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
    let Some(actor) = app.actors.get(&project_id) else {
        return;
    };

    let fut = actor.update(&bead_id, UpdateBeadInput::new().priority(priority));
    cx.spawn(async move |this, cx| {
        let res = fut.await;
        finish_mutation(
            this,
            cx,
            project_id,
            format!("{bead_id} priority → P{priority}"),
            format!("Failed to update priority on {bead_id}"),
            res,
        );
    })
    .detach();
}

fn dispatch_remove_dep(
    app: &mut BeadboardApp,
    direction: &UnlinkDirection,
    other_key: &BeadKey,
    cx: &mut Context<BeadboardApp>,
) {
    let (issue_key, depends_on_key) = match direction {
        UnlinkDirection::Upstream(current) => (current.clone(), other_key.clone()),
        UnlinkDirection::Downstream(current) => (other_key.clone(), current.clone()),
        UnlinkDirection::None => return,
    };

    let Some(project_cfg) = app.config.project_by_id(&issue_key.project_id).cloned() else {
        app.push_toast(
            ToastLevel::Error,
            format!("Project {} not configured", issue_key.project_id),
            None,
            cx,
        );
        return;
    };

    // Match the stored raw `depends_on_id` if present (handles explicit cross-project refs).
    let raw_target_id = app
        .store
        .get_bead(&issue_key)
        .and_then(|bead| {
            bead.dependencies.iter().find_map(|dep| {
                let norm = normalize_dep_id(&dep.depends_on_id);
                if norm == depends_on_key.id
                    || norm == format!("{}:{}", depends_on_key.project_id, depends_on_key.id)
                {
                    Some(norm)
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| depends_on_key.id.clone());

    app.actors.ensure_repo(&project_cfg.id, &project_cfg.path);
    let Some(actor) = app.actors.get(&issue_key.project_id) else {
        return;
    };

    let issue_id = issue_key.id.clone();
    let project_to_refresh = issue_key.project_id.clone();
    let secondary_refresh = if depends_on_key.project_id != issue_key.project_id {
        Some(depends_on_key.project_id.clone())
    } else {
        None
    };
    let success_msg = format!("Unlinked {issue_id} ✕ {}", depends_on_key.id);
    let err_prefix = format!("Failed to unlink {issue_id} from {}", depends_on_key.id);
    let fut = actor.remove_dep(&issue_id, &raw_target_id);

    cx.spawn(async move |this, cx| {
        let res = fut.await;
        let _ = this.update(cx, |app, cx| match res {
            Ok(()) => {
                app.refresh_project(project_to_refresh, cx);
                if let Some(other_proj) = secondary_refresh {
                    app.refresh_project(other_proj, cx);
                }
                app.push_toast(ToastLevel::Success, success_msg, None, cx);
            }
            Err(err) => {
                app.push_toast(ToastLevel::Error, format!("{err_prefix}: {err}"), None, cx);
            }
        });
    })
    .detach();
}

fn finish_mutation(
    this: gpui_kit::WeakEntity<BeadboardApp>,
    cx: &mut gpui_kit::AsyncApp,
    project_id: String,
    success_msg: String,
    err_prefix: String,
    res: Result<(), crate::beads::types::BdError>,
) {
    let _ = this.update(cx, |app, cx| match res {
        Ok(()) => {
            app.refresh_project(project_id, cx);
            app.push_toast(ToastLevel::Success, success_msg, None, cx);
        }
        Err(err) => {
            app.push_toast(ToastLevel::Error, format!("{err_prefix}: {err}"), None, cx);
        }
    });
}

fn collect_status_options(
    app: &BeadboardApp,
    project_id: &str,
) -> Vec<(String, String, Option<StatusCategory>)> {
    let mut opts: Vec<(String, String, Option<StatusCategory>)> = vec![
        (
            "open".to_owned(),
            "Open".to_owned(),
            Some(StatusCategory::Active),
        ),
        (
            "in_progress".to_owned(),
            "In Progress".to_owned(),
            Some(StatusCategory::Wip),
        ),
        (
            "blocked".to_owned(),
            "Blocked".to_owned(),
            Some(StatusCategory::Wip),
        ),
        (
            "deferred".to_owned(),
            "Deferred".to_owned(),
            Some(StatusCategory::Frozen),
        ),
        (
            "closed".to_owned(),
            "Closed".to_owned(),
            Some(StatusCategory::Done),
        ),
    ];

    if let Some(snapshot) = app.store.project(project_id) {
        for def in &snapshot.statuses {
            let trimmed = def.name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if opts
                .iter()
                .any(|(existing, _, _)| existing.eq_ignore_ascii_case(trimmed))
            {
                continue;
            }
            opts.push((
                trimmed.to_owned(),
                humanize_status(trimmed),
                Some(def.category),
            ));
        }
    }

    opts
}

fn humanize_status(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, part) in raw.split(['_', '-']).filter(|p| !p.is_empty()).enumerate() {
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
        "Custom".to_owned()
    } else {
        out
    }
}

fn is_human_origin(bead: &Bead, app: &BeadboardApp) -> bool {
    if let Some(owner) = non_empty(bead.owner.as_deref()) {
        return app.config.is_human_actor(owner);
    }
    if let Some(assignee) = non_empty(bead.assignee.as_deref()) {
        return app.config.is_human_actor(assignee);
    }
    false
}

fn format_link_ref(current_project_id: &str, key: &BeadKey) -> String {
    if key.project_id == current_project_id {
        key.id.clone()
    } else {
        format!("{}:{}", key.project_id, key.id)
    }
}

fn format_date_with_age(raw: &str, now: DateTime<Utc>) -> String {
    let trimmed = raw.trim();
    let age = format_relative_age(trimmed, now);
    let short_date = if let Some((date, time)) = trimmed.split_once('T') {
        let hhmm = time.get(0..5).unwrap_or("");
        if !hhmm.is_empty() && hhmm.contains(':') {
            format!("{date} {hhmm}")
        } else {
            date.to_owned()
        }
    } else {
        trimmed.to_owned()
    };

    if age.is_empty() {
        short_date
    } else {
        format!("{short_date} · {age}")
    }
}

fn non_empty(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_markdown_blocks_handles_headings_lists_quotes_hr_code_and_prose() {
        let sample = r#"# Top Heading

Intro line one
intro line two.

## Details
- First bullet
- [ ] Unchecked item
- [x] Checked item

1. Step one
2. Step two

> A quoted line
> continued here

---

```rust
fn main() {
    println!("hi");
}
```
"#;

        let blocks = parse_markdown_blocks(sample);
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Heading {
                    level: 1,
                    text: "Top Heading".to_owned()
                },
                MarkdownBlock::Paragraph("Intro line one intro line two.".to_owned()),
                MarkdownBlock::Heading {
                    level: 2,
                    text: "Details".to_owned()
                },
                MarkdownBlock::BulletItem {
                    checked: None,
                    text: "First bullet".to_owned()
                },
                MarkdownBlock::BulletItem {
                    checked: Some(false),
                    text: "Unchecked item".to_owned()
                },
                MarkdownBlock::BulletItem {
                    checked: Some(true),
                    text: "Checked item".to_owned()
                },
                MarkdownBlock::OrderedItem {
                    number: 1,
                    text: "Step one".to_owned()
                },
                MarkdownBlock::OrderedItem {
                    number: 2,
                    text: "Step two".to_owned()
                },
                MarkdownBlock::BlockQuote("A quoted line\ncontinued here".to_owned()),
                MarkdownBlock::HorizontalRule,
                MarkdownBlock::CodeBlock {
                    lang: Some("rust".to_owned()),
                    code: "fn main() {\n    println!(\"hi\");\n}".to_owned()
                },
            ]
        );
    }

    #[test]
    fn parse_markdown_blocks_closes_unterminated_code_fence_and_ignores_inline_hashes() {
        let sample = "#hashtag not heading\n~~~sh\necho ok";
        let blocks = parse_markdown_blocks(sample);
        assert_eq!(
            blocks,
            vec![
                MarkdownBlock::Paragraph("#hashtag not heading".to_owned()),
                MarkdownBlock::CodeBlock {
                    lang: Some("sh".to_owned()),
                    code: "echo ok".to_owned()
                },
            ]
        );
    }

    #[test]
    fn format_bead_as_markdown_includes_metadata_sections_and_relationships() {
        let bead = Bead {
            id: "bb-42".to_owned(),
            title: "Build Detail Inspector".to_owned(),
            status: "in_progress".to_owned(),
            priority: 1,
            issue_type: Some("feature".to_owned()),
            assignee: Some("andrii".to_owned()),
            owner: Some("andrii".to_owned()),
            labels: vec!["ui".to_owned(), "m2".to_owned()],
            parent: Some("bb-1".to_owned()),
            description: Some("Render markdown cleanly.".to_owned()),
            design: Some("Use lightweight block parser.".to_owned()),
            acceptance_criteria: Some("- Tests pass".to_owned()),
            notes: Some("Keep zero warnings.".to_owned()),
            created_at: Some("2026-12-20T10:00:00Z".to_owned()),
            updated_at: "2026-12-23T09:00:00Z".to_owned(),
            ..Default::default()
        };

        let md = format_bead_as_markdown(
            "Beadboard",
            &bead,
            true,
            &["bb-10".to_owned()],
            &["slam:slam-5".to_owned()],
            &["bb-42.1".to_owned()],
        );

        assert!(md.contains("# bb-42: Build Detail Inspector"));
        assert!(md.contains("- **Project:** Beadboard"));
        assert!(md.contains("- **Status:** in_progress (blocked)"));
        assert!(md.contains("- **Priority:** P1"));
        assert!(md.contains("- **Type:** feature"));
        assert!(md.contains("- **Assignee:** andrii"));
        assert!(md.contains("- **Owner:** andrii"));
        assert!(md.contains("- **Labels:** ui, m2"));
        assert!(md.contains("- **Parent:** bb-1"));
        assert!(md.contains("## Description\n\nRender markdown cleanly."));
        assert!(md.contains("## Design\n\nUse lightweight block parser."));
        assert!(md.contains("## Acceptance Criteria\n\n- Tests pass"));
        assert!(md.contains("## Notes\n\nKeep zero warnings."));
        assert!(md.contains("- **Blocked by:** bb-10"));
        assert!(md.contains("- **Blocks:** slam:slam-5"));
        assert!(md.contains("- **Children:** bb-42.1"));
    }

    #[test]
    fn find_in_details_counts_matches_across_fields_and_comments_and_steps_cursor() {
        let bead = Bead {
            description: Some("Dolt lock timeout on Dolt write".to_owned()),
            design: Some("Retry logic handles dolt errors.".to_owned()),
            acceptance_criteria: Some("No lock warnings".to_owned()),
            notes: None,
            ..Default::default()
        };
        let comments = vec![BeadComment {
            author: Some("andrii".to_owned()),
            body: "Verified DOLT recovery.".to_owned(),
            ..Default::default()
        }];

        assert_eq!(count_detail_find_matches(&bead, &comments, ""), 0);
        assert_eq!(count_detail_find_matches(&bead, &comments, "   "), 0);
        assert_eq!(count_detail_find_matches(&bead, &comments, "dolt"), 4);
        assert_eq!(count_find_matches_in_text("aaa", "aa"), 1);
        assert_eq!(
            find_match_ranges("Dolt and dolt", "dolt"),
            vec![0..4, 9..13]
        );

        // Cursor stepping wraps cleanly
        assert_eq!(step_find_cursor(0, 0, true), 0);
        assert_eq!(step_find_cursor(0, 4, true), 1);
        assert_eq!(step_find_cursor(3, 4, true), 0);
        assert_eq!(step_find_cursor(0, 4, false), 3);
        assert_eq!(step_find_cursor(2, 4, false), 1);
    }

    #[test]
    fn format_bead_as_markdown_omits_empty_optional_sections() {
        let bead = Bead {
            id: "bb-9".to_owned(),
            title: "Minimal".to_owned(),
            status: "open".to_owned(),
            priority: 3,
            updated_at: String::new(),
            ..Default::default()
        };

        let md = format_bead_as_markdown("Beadboard", &bead, false, &[], &[], &[]);
        assert!(md.contains("# bb-9: Minimal"));
        assert!(!md.contains("## Description"));
        assert!(!md.contains("## Design"));
        assert!(!md.contains("## Acceptance Criteria"));
        assert!(!md.contains("## Notes"));
        assert!(!md.contains("## Relationships"));
    }
}
