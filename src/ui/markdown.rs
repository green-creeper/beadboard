//! Shared native GPUI Markdown block parser and renderer with optional substring highlighting.

use std::ops::Range;

use gpui_kit::{
    FontStyle, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, StyledText, div, prelude::FluentBuilder as _,
    px,
};

use crate::ui::theme::BeadPalette;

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

/// Parse structured Markdown text into block elements for display in native GPUI views.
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

/// Inline Markdown emphasis/code span kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineStyle {
    Bold,
    Italic,
    Code,
}

/// Parse inline Markdown (`**bold**`, `*italic*`, `` `code` ``) into plain text plus
/// sorted, non-overlapping UTF-8 byte ranges for `StyledText::with_highlights`.
pub fn parse_inline_markdown(input: &str) -> (String, Vec<(Range<usize>, InlineStyle)>) {
    let mut out = String::with_capacity(input.len());
    let mut spans = Vec::new();
    let mut pos = 0usize;

    while pos < input.len() {
        let rest = &input[pos..];

        // Inline code: `...` (no nesting)
        if rest.starts_with('`')
            && let Some(end_rel) = rest[1..].find('`')
            && end_rel > 0
        {
            let content = &rest[1..1 + end_rel];
            let start = out.len();
            out.push_str(content);
            spans.push((start..out.len(), InlineStyle::Code));
            pos += 1 + end_rel + 1;
            continue;
        }

        // Bold: **...**
        if rest.starts_with("**")
            && let Some(end_rel) = rest[2..].find("**")
            && end_rel > 0
        {
            let content = &rest[2..2 + end_rel];
            let start = out.len();
            out.push_str(content);
            spans.push((start..out.len(), InlineStyle::Bold));
            pos += 2 + end_rel + 2;
            continue;
        }

        // Italic: *...* (avoid consuming stray `**` or leading/trailing whitespace)
        if rest.starts_with('*')
            && !rest.starts_with("**")
            && let Some(end_rel) = rest[1..].find('*')
            && end_rel > 0
            && !rest[1..1 + end_rel].starts_with(char::is_whitespace)
            && !rest[1..1 + end_rel].ends_with(char::is_whitespace)
        {
            let content = &rest[1..1 + end_rel];
            let start = out.len();
            out.push_str(content);
            spans.push((start..out.len(), InlineStyle::Italic));
            pos += 1 + end_rel + 1;
            continue;
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        pos += ch.len_utf8();
    }

    (out, spans)
}

/// Merge base inline-style spans with search-match highlight ranges into a sorted,
/// non-overlapping sequence safe for `StyledText::with_highlights`.
fn merge_inline_and_search_highlights(
    text_len: usize,
    inline_spans: Vec<(Range<usize>, InlineStyle)>,
    search_ranges: Vec<Range<usize>>,
    palette: &BeadPalette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut points = vec![0usize, text_len];
    for (r, _) in &inline_spans {
        points.push(r.start);
        points.push(r.end);
    }
    for r in &search_ranges {
        points.push(r.start);
        points.push(r.end);
    }
    points.sort_unstable();
    points.dedup();

    let search_bg = palette
        .warning_accent
        .alpha(if palette.is_dark { 0.34 } else { 0.30 });
    let code_bg = if palette.is_dark {
        palette.bg_surface_hover
    } else {
        palette.bg_sidebar
    };

    let mut merged = Vec::new();
    for pair in points.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }

        let inline_kind = inline_spans
            .iter()
            .find(|(r, _)| r.start <= start && end <= r.end)
            .map(|(_, k)| *k);
        let is_search = search_ranges
            .iter()
            .any(|r| r.start <= start && end <= r.end);

        if inline_kind.is_none() && !is_search {
            continue;
        }

        let mut style = HighlightStyle::default();
        if let Some(kind) = inline_kind {
            match kind {
                InlineStyle::Bold => {
                    style.font_weight = Some(FontWeight::SEMIBOLD);
                }
                InlineStyle::Italic => {
                    style.font_style = Some(FontStyle::Italic);
                }
                InlineStyle::Code => {
                    style.background_color = Some(code_bg);
                    style.color = Some(palette.accent_primary);
                }
            }
        }
        if is_search {
            style.background_color = Some(search_bg);
            style.color = Some(palette.text_primary);
        }
        merged.push((start..end, style));
    }

    merged
}

/// Render inline Markdown (`**bold**`, `*italic*`, `` `code` ``) with optional search highlights.
pub fn render_inline_markdown(
    text: &str,
    find_query: &str,
    palette: &BeadPalette,
) -> impl IntoElement + use<> {
    let (plain, inline_spans) = parse_inline_markdown(text);
    let search_ranges = find_match_ranges(&plain, find_query);
    if inline_spans.is_empty() && search_ranges.is_empty() {
        return StyledText::new(plain).into_any_element();
    }
    let highlights =
        merge_inline_and_search_highlights(plain.len(), inline_spans, search_ranges, palette);
    StyledText::new(plain)
        .with_highlights(highlights)
        .into_any_element()
}

/// Render `text` as a `StyledText` element with optional case-insensitive substring highlights.
pub fn render_highlighted_text(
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

/// Render parsed [`MarkdownBlock`] elements natively in GPUI with optional search highlights.
pub fn render_markdown_blocks(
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
                    .child(render_inline_markdown(text, find_query, palette))
                    .into_any_element()
            }
            MarkdownBlock::Paragraph(text) => div()
                .text_size(px(13.))
                .line_height(px(19.5))
                .text_color(palette.text_primary)
                .child(render_inline_markdown(text, find_query, palette))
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
                            .child(render_inline_markdown(text, find_query, palette)),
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
                        .child(render_inline_markdown(text, find_query, palette)),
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
                .child(render_inline_markdown(text, find_query, palette))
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
    fn find_match_ranges_is_case_insensitive_and_non_overlapping() {
        assert_eq!(
            find_match_ranges("Dolt and dolt", "dolt"),
            vec![0..4, 9..13]
        );
        assert_eq!(find_match_ranges("aaa", "aa"), vec![0..2]);
        assert_eq!(find_match_ranges("hello", ""), Vec::<Range<usize>>::new());
        assert_eq!(find_match_ranges("", "hello"), Vec::<Range<usize>>::new());
    }

    #[test]
    fn parse_inline_markdown_strips_delimiters_and_preserves_utf8_boundaries() {
        let (plain, spans) =
            parse_inline_markdown("Serialize **all** mutating `bd` commands *safely* ≥ 4.5:1");
        assert_eq!(plain, "Serialize all mutating bd commands safely ≥ 4.5:1");
        assert_eq!(
            spans,
            vec![
                (10..13, InlineStyle::Bold),
                (23..25, InlineStyle::Code),
                (35..41, InlineStyle::Italic),
            ]
        );
        for (r, _) in &spans {
            assert!(plain.is_char_boundary(r.start));
            assert!(plain.is_char_boundary(r.end));
        }
    }

    #[test]
    fn parse_inline_markdown_leaves_unmatched_markers_literal() {
        let (plain, spans) = parse_inline_markdown("a * b and **unclosed and `tick");
        assert_eq!(plain, "a * b and **unclosed and `tick");
        assert!(spans.is_empty());
    }

    #[test]
    fn merge_inline_and_search_highlights_produces_sorted_non_overlapping_ranges() {
        let (plain, spans) = parse_inline_markdown("Run **cargo test** now");
        let search = find_match_ranges(&plain, "test");
        let merged =
            merge_inline_and_search_highlights(plain.len(), spans, search, &BeadPalette::dark());
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].0, 4..10); // "cargo "
        assert_eq!(merged[0].1.font_weight, Some(FontWeight::SEMIBOLD));
        assert_eq!(merged[1].0, 10..14); // "test"
        assert_eq!(merged[1].1.font_weight, Some(FontWeight::SEMIBOLD));
        assert!(merged[1].1.background_color.is_some());
    }
}
