//! Centered `⌘K` Command Palette with fuzzy search across actions, views, projects, and issues.

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::theme::Theme as GpuiTheme;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::beads::types::{BeadKey, MemoryKey, StatusCategory};
use crate::config::{AppConfig, ProjectColor, ThemeMode};
use crate::store::knowledge::plain_text_preview;
use crate::store::{ProjectScope, UnifiedStore};
use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::ActiveView;
use crate::ui::theme::BeadPalette;

const MAX_DEFAULT_ISSUES: usize = 25;
const MAX_DEFAULT_MEMORIES: usize = 10;
const MAX_FILTERED_MEMORIES: usize = 15;
const MAX_FILTERED_RESULTS: usize = 45;

/// Section headings inside the Command Palette results list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PaletteSection {
    Actions,
    Views,
    Projects,
    Issues,
    Memories,
}

impl PaletteSection {
    pub fn label(self) -> &'static str {
        match self {
            Self::Actions => "Actions",
            Self::Views => "Views",
            Self::Projects => "Projects",
            Self::Issues => "Issues",
            Self::Memories => "Memories",
        }
    }
}

/// Built-in commands executable from the Command Palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaletteAction {
    CreateIssue,
    RememberMemory,
    CycleTheme,
    ToggleSidebar,
    ToggleInspector,
    RefreshAll,
    ToggleHideClosed,
}

/// Payload executed when the user selects a [`PaletteItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteItemKind {
    Action(PaletteAction),
    View(ActiveView),
    Project(ProjectScope),
    Issue(BeadKey),
    Memory(MemoryKey),
}

/// Single searchable entry in the `⌘K` Command Palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteItem {
    pub kind: PaletteItemKind,
    pub section: PaletteSection,
    pub title: String,
    pub subtitle: Option<String>,
    pub shortcut: Option<&'static str>,
    pub bead_id: Option<String>,
    pub status_raw: Option<String>,
    pub status_category: Option<StatusCategory>,
    pub is_blocked: bool,
    pub needs_you: bool,
    pub project_color: Option<ProjectColor>,
    pub memory_preview: Option<String>,
    pub memory_value_search: Option<String>,
    pub score: i32,
}

/// Case-insensitive fuzzy subsequence matcher.
///
/// Returns `Some(score)` if every non-whitespace query character appears in order in `candidate`,
/// or `None` otherwise. Exact matches, prefixes, word boundaries, and consecutive runs score higher.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let c = candidate.to_ascii_lowercase();
    if c.is_empty() {
        return None;
    }

    if c == q {
        return Some(1000);
    }
    if let Some(pos) = c.find(&q) {
        let prefix_bonus = if pos == 0 { 220 } else { 0 };
        let len_bonus = (60 - (c.len().saturating_sub(q.len()) as i32)).max(0);
        return Some(500 + prefix_bonus + len_bonus - (pos as i32 * 2));
    }

    let c_chars: Vec<char> = c.chars().collect();
    let mut score = 0i32;
    let mut search_from = 0usize;
    let mut prev_match_idx: Option<usize> = None;

    for qch in q.chars().filter(|ch| !ch.is_whitespace()) {
        let mut found = None;
        for (idx, &cch) in c_chars.iter().enumerate().skip(search_from) {
            if cch == qch {
                found = Some(idx);
                break;
            }
        }
        let idx = found?;

        score += 10;

        if idx == 0 {
            score += 30;
        } else {
            let prev = c_chars[idx - 1];
            if matches!(prev, ' ' | '-' | '_' | '.' | '/' | ':' | '(') {
                score += 20;
            }
        }

        if let Some(prev_idx) = prev_match_idx {
            if idx == prev_idx + 1 {
                score += 18;
            } else {
                score -= ((idx - prev_idx - 1) as i32).min(12);
            }
        } else {
            score -= (idx as i32).min(20);
        }

        prev_match_idx = Some(idx);
        search_from = idx + 1;
    }

    Some(score)
}

/// Case-insensitive substring / whitespace-token containment matcher for memory values.
///
/// Every whitespace-separated token in `query` must appear as a contiguous substring in `value`,
/// avoiding scattered cross-word subsequence noise. Scores stay below exact/prefix key matches.
fn memory_value_match_score(query: &str, value: &str) -> Option<i32> {
    let q_lower = query.trim().to_ascii_lowercase();
    if q_lower.is_empty() {
        return Some(0);
    }
    let val_lower = value.to_ascii_lowercase();
    if val_lower.is_empty() {
        return None;
    }

    let mut first_pos = usize::MAX;
    for token in q_lower.split_whitespace() {
        let pos = val_lower.find(token)?;
        first_pos = first_pos.min(pos);
    }

    let phrase_bonus = if val_lower.contains(&q_lower) { 40 } else { 0 };
    let pos_penalty = (first_pos.min(120) as i32) / 2;
    Some(220 + phrase_bonus - pos_penalty)
}

/// Build the full catalog of Command Palette items from current config and store state.
pub fn build_palette_items(
    config: &AppConfig,
    store: &UnifiedStore,
    hide_closed: bool,
    theme_mode: ThemeMode,
) -> Vec<PaletteItem> {
    let mut items = Vec::new();

    let theme_label = match theme_mode {
        ThemeMode::System => "System",
        ThemeMode::Light => "Light",
        ThemeMode::Dark => "Dark",
    };

    // 1. Actions
    let actions = [
        (
            PaletteAction::CreateIssue,
            "Create New Issue",
            None,
            Some("n"),
        ),
        (
            PaletteAction::RememberMemory,
            "Remember New Memory",
            Some("Knowledge".to_owned()),
            None,
        ),
        (
            PaletteAction::CycleTheme,
            "Toggle Theme (Light / Dark / System)",
            Some(format!("Current: {theme_label}")),
            None,
        ),
        (
            PaletteAction::ToggleSidebar,
            "Toggle Sidebar",
            None,
            Some("⌘B"),
        ),
        (
            PaletteAction::ToggleInspector,
            "Toggle Detail Inspector",
            None,
            Some("⌘\\"),
        ),
        (
            PaletteAction::RefreshAll,
            "Refresh All Repos",
            None,
            Some("⌘R"),
        ),
        (
            PaletteAction::ToggleHideClosed,
            if hide_closed {
                "Show Closed Issues"
            } else {
                "Hide Closed Issues"
            },
            None,
            None,
        ),
    ];

    for (action, title, subtitle, shortcut) in actions {
        items.push(PaletteItem {
            kind: PaletteItemKind::Action(action),
            section: PaletteSection::Actions,
            title: title.to_owned(),
            subtitle,
            shortcut,
            bead_id: None,
            status_raw: None,
            status_category: None,
            is_blocked: false,
            needs_you: false,
            project_color: None,
            memory_preview: None,
            memory_value_search: None,
            score: 0,
        });
    }

    // 2. Views
    for view in ActiveView::ALL {
        let label = match view {
            ActiveView::Tree => "Tree",
            ActiveView::Board => "Board",
            ActiveView::Focus => "Focus",
            ActiveView::Graph => "Graph",
            ActiveView::Epics => "Epics & Insights",
            ActiveView::Knowledge => "Knowledge",
        };
        let shortcut = match view {
            ActiveView::Tree => "1",
            ActiveView::Board => "2",
            ActiveView::Focus => "3",
            ActiveView::Graph => "4",
            ActiveView::Epics => "5",
            ActiveView::Knowledge => "6",
        };
        items.push(PaletteItem {
            kind: PaletteItemKind::View(view),
            section: PaletteSection::Views,
            title: format!("Go to {label}"),
            subtitle: Some("View".to_owned()),
            shortcut: Some(shortcut),
            bead_id: None,
            status_raw: None,
            status_category: None,
            is_blocked: false,
            needs_you: false,
            project_color: None,
            memory_preview: None,
            memory_value_search: None,
            score: 0,
        });
    }

    // 3. Projects
    let enabled_projects: Vec<_> = config.projects.iter().filter(|p| p.enabled).collect();
    items.push(PaletteItem {
        kind: PaletteItemKind::Project(ProjectScope::AllProjects),
        section: PaletteSection::Projects,
        title: "All Projects".to_owned(),
        subtitle: Some({
            let noun = if enabled_projects.len() == 1 {
                "repo"
            } else {
                "repos"
            };
            format!("{} {noun}", enabled_projects.len())
        }),
        shortcut: None,
        bead_id: None,
        status_raw: None,
        status_category: None,
        is_blocked: false,
        needs_you: false,
        project_color: None,
        memory_preview: None,
        memory_value_search: None,
        score: 0,
    });

    for project in enabled_projects {
        let counts = store.project_counts(&project.id);
        let open_count = counts.total.saturating_sub(counts.closed);
        items.push(PaletteItem {
            kind: PaletteItemKind::Project(ProjectScope::SingleProject(project.id.clone())),
            section: PaletteSection::Projects,
            title: project.name.clone(),
            subtitle: Some(format!("{open_count} open")),
            shortcut: None,
            bead_id: None,
            status_raw: None,
            status_category: None,
            is_blocked: false,
            needs_you: false,
            project_color: Some(project.color),
            memory_preview: None,
            memory_value_search: None,
            score: 0,
        });
    }

    // 4. Issues across all enabled projects
    let mut issue_items = Vec::new();
    for (key, bead) in store.index().iter() {
        let Some(project) = config.project_by_id(&key.project_id) else {
            continue;
        };
        if !project.enabled {
            continue;
        }
        let computed = store.get_computed(key);
        let is_blocked = computed.is_some_and(|c| c.is_blocked);
        let needs_you = computed.is_some_and(|c| c.needs_you);
        let is_closed = computed.is_some_and(|c| c.is_closed);
        let status_category = store.project(&key.project_id).and_then(|snap| {
            snap.statuses
                .iter()
                .find(|def| def.name.eq_ignore_ascii_case(&bead.status))
                .map(|def| def.category)
        });

        let rank_score = if needs_you {
            30
        } else if !is_closed {
            20
        } else {
            0
        };

        issue_items.push(PaletteItem {
            kind: PaletteItemKind::Issue(key.clone()),
            section: PaletteSection::Issues,
            title: bead.title.clone(),
            subtitle: Some(project.name.clone()),
            shortcut: None,
            bead_id: Some(bead.id.clone()),
            status_raw: Some(bead.status.clone()),
            status_category,
            is_blocked,
            needs_you,
            project_color: Some(project.color),
            memory_preview: None,
            memory_value_search: None,
            score: rank_score,
        });
    }

    issue_items.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.bead_id.cmp(&b.bead_id))
    });
    items.extend(issue_items);

    // 5. Persistent memories across all enabled projects
    let mut memory_items = Vec::new();
    for (project_id, snapshot) in store.projects() {
        let Some(project) = config.project_by_id(project_id) else {
            continue;
        };
        if !project.enabled {
            continue;
        }
        for entry in snapshot.memories.values() {
            let preview = plain_text_preview(&entry.value, 96);
            memory_items.push(PaletteItem {
                kind: PaletteItemKind::Memory(MemoryKey::new(project_id, &entry.key)),
                section: PaletteSection::Memories,
                title: entry.key.clone(),
                subtitle: Some(project.name.clone()),
                shortcut: None,
                bead_id: None,
                status_raw: None,
                status_category: None,
                is_blocked: false,
                needs_you: false,
                project_color: Some(project.color),
                memory_preview: (!preview.is_empty()).then_some(preview),
                memory_value_search: Some(entry.value.clone()),
                score: 0,
            });
        }
    }
    memory_items.sort_by(|a, b| {
        a.subtitle
            .cmp(&b.subtitle)
            .then_with(|| a.title.cmp(&b.title))
    });
    items.extend(memory_items);

    items
}

/// Filter and rank Command Palette items for `query`.
///
/// With an empty query, keeps all Actions, Views, and Projects plus the top
/// `MAX_DEFAULT_ISSUES` issues. With a non-empty query, fuzzy-matches titles,
/// bead IDs, and subtitles across every item and sorts highest score first.
pub fn filter_palette_items(items: &[PaletteItem], query: &str) -> Vec<PaletteItem> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let mut out = Vec::new();
        let mut issue_count = 0usize;
        let mut memory_count = 0usize;
        for item in items {
            if item.section == PaletteSection::Issues {
                if issue_count >= MAX_DEFAULT_ISSUES {
                    continue;
                }
                issue_count += 1;
            }
            if item.section == PaletteSection::Memories {
                if memory_count >= MAX_DEFAULT_MEMORIES {
                    continue;
                }
                memory_count += 1;
            }
            out.push(item.clone());
        }
        return out;
    }

    let mut matched = Vec::new();
    for item in items {
        let mut best: Option<i32> = None;

        if let Some(id) = &item.bead_id
            && let Some(s) = fuzzy_score(trimmed, id)
        {
            best = Some(best.map_or(s + 40, |prev| prev.max(s + 40)));
        }

        if let Some(s) = fuzzy_score(trimmed, &item.title) {
            best = Some(best.map_or(s, |prev| prev.max(s)));
        }

        if let Some(sub) = &item.subtitle
            && let Some(s) = fuzzy_score(trimmed, sub)
        {
            best = Some(best.map_or(s - 30, |prev| prev.max(s - 30)));
        }

        // Also match memory value text by contiguous substring / token containment
        // so `⌘K` finds real content inside memories without scattered subsequence noise.
        if let Some(val) = &item.memory_value_search
            && let Some(s) = memory_value_match_score(trimmed, val)
        {
            best = Some(best.map_or(s, |prev| prev.max(s)));
        }

        // Also match combined "id title" so multi-token queries work.
        if let Some(id) = &item.bead_id {
            let combined = format!("{id} {}", item.title);
            if let Some(s) = fuzzy_score(trimmed, &combined) {
                best = Some(best.map_or(s - 10, |prev| prev.max(s - 10)));
            }
        }

        if let Some(score) = best {
            let mut cloned = item.clone();
            // Gentle nudge keeping Actions/Views ahead of weak issue/memory hits.
            cloned.score = score
                + match item.section {
                    PaletteSection::Actions => 25,
                    PaletteSection::Views => 20,
                    PaletteSection::Projects => 15,
                    PaletteSection::Issues => item.score,
                    PaletteSection::Memories => 5,
                };
            matched.push(cloned);
        }
    }

    matched.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.section.cmp(&b.section))
            .then_with(|| a.title.cmp(&b.title))
    });

    // Cap Memories at MAX_FILTERED_MEMORIES while keeping overall list bounded.
    let mut out = Vec::new();
    let mut mem_count = 0usize;
    for item in matched {
        if item.section == PaletteSection::Memories {
            if mem_count >= MAX_FILTERED_MEMORIES {
                continue;
            }
            mem_count += 1;
        }
        out.push(item);
        if out.len() >= MAX_FILTERED_RESULTS {
            break;
        }
    }
    out
}

/// Live UI state for the `⌘K` Command Palette overlay.
pub struct CommandPaletteState {
    pub query_input: Entity<InputState>,
    pub query: String,
    all_items: Vec<PaletteItem>,
    pub filtered: Vec<PaletteItem>,
    pub selected_index: usize,
    pub results_scroll_handle: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl CommandPaletteState {
    /// Open a new Command Palette with auto-focused fuzzy search input.
    pub fn new(
        all_items: Vec<PaletteItem>,
        window: &mut Window,
        cx: &mut Context<BeadboardApp>,
    ) -> Self {
        let query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Type a command, view, project, or issue ID…")
        });

        let filtered = filter_palette_items(&all_items, "");
        query_input.update(cx, |state, cx| state.focus(window, cx));

        let sub = cx.subscribe_in(
            &query_input,
            window,
            |this, state, event, window, cx| match event {
                InputEvent::Change => {
                    let next_query = state.read(cx).value().to_string();
                    if let Some(ref mut palette_state) = this.command_palette {
                        palette_state.set_query(next_query);
                    }
                    cx.notify();
                }
                InputEvent::Focus => {
                    this.text_input_focused = true;
                }
                InputEvent::Blur => {
                    this.sync_text_input_focused(window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(item) = this
                        .command_palette
                        .as_ref()
                        .and_then(|p| p.selected_item().cloned())
                    {
                        this.execute_palette_item(&item, window, cx);
                    }
                }
            },
        );

        Self {
            query_input,
            query: String::new(),
            all_items,
            filtered,
            selected_index: 0,
            results_scroll_handle: ScrollHandle::new(),
            _subscriptions: vec![sub],
        }
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.filtered = filter_palette_items(&self.all_items, &self.query);
        self.selected_index = 0;
        self.results_scroll_handle.scroll_to_item(0);
    }

    pub fn move_next(&mut self) {
        if self.filtered.is_empty() {
            self.selected_index = 0;
            return;
        }
        self.selected_index = (self.selected_index + 1) % self.filtered.len();
        self.scroll_selected_into_view();
    }

    pub fn move_prev(&mut self) {
        if self.filtered.is_empty() {
            self.selected_index = 0;
            return;
        }
        self.selected_index = if self.selected_index == 0 {
            self.filtered.len() - 1
        } else {
            self.selected_index - 1
        };
        self.scroll_selected_into_view();
    }

    /// Map `selected_index` to its child index in `#command-palette-results` (accounting for
    /// section headers rendered when `query` is empty) and scroll it into view.
    pub fn scroll_selected_into_view(&self) {
        let target_child = self.selected_result_child_index();
        self.results_scroll_handle.scroll_to_item(target_child);
    }

    fn selected_result_child_index(&self) -> usize {
        if !self.query.trim().is_empty() {
            return self.selected_index;
        }
        let mut child_idx = 0usize;
        let mut last_section: Option<PaletteSection> = None;
        for (idx, item) in self.filtered.iter().enumerate() {
            if last_section != Some(item.section) {
                last_section = Some(item.section);
                child_idx += 1;
            }
            if idx == self.selected_index {
                return child_idx;
            }
            child_idx += 1;
        }
        child_idx
    }

    pub fn selected_item(&self) -> Option<&PaletteItem> {
        self.filtered.get(self.selected_index)
    }

    pub fn has_focused_input(&self, window: &Window, cx: &App) -> bool {
        self.query_input.focus_handle(cx).is_focused(window)
    }
}

/// Render the centered floating `⌘K` Command Palette overlay.
pub fn render_command_palette(
    palette_state: &CommandPaletteState,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    let mono_font = GpuiTheme::global(cx).mono_font_family.clone();
    let query_input = palette_state.query_input.clone();
    let selected_index = palette_state.selected_index;
    let is_empty_query = palette_state.query.trim().is_empty();

    let mut rows: Vec<gpui_kit::AnyElement> = Vec::new();
    let mut last_section: Option<PaletteSection> = None;

    for (idx, item) in palette_state.filtered.iter().enumerate() {
        // Show section headers when query is empty for calm, scannable grouping.
        if is_empty_query && last_section != Some(item.section) {
            last_section = Some(item.section);
            rows.push(
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_muted)
                    .child(item.section.label())
                    .into_any_element(),
            );
        }

        let is_selected = idx == selected_index;
        let item_for_click = item.clone();

        let leading = match &item.kind {
            PaletteItemKind::Issue(_) => {
                let status_raw = item.status_raw.as_deref().unwrap_or("open");
                let st = palette.status_style(
                    status_raw,
                    item.status_category,
                    item.is_blocked,
                    item.needs_you,
                );
                let dot = item
                    .project_color
                    .map(|c| palette.project_color(c).0)
                    .unwrap_or(palette.accent_primary);
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .flex_none()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(st.glyph_color)
                            .child(st.glyph),
                    )
                    .child(div().size(px(6.)).rounded_full().bg(dot))
                    .when_some(item.bead_id.clone(), |this, id| {
                        this.child(
                            div()
                                .font_family(mono_font.clone())
                                .text_size(px(11.))
                                .text_color(palette.text_muted)
                                .child(id),
                        )
                    })
                    .into_any_element()
            }
            PaletteItemKind::Project(scope) => match scope {
                ProjectScope::AllProjects => div()
                    .flex_none()
                    .text_xs()
                    .text_color(palette.accent_primary)
                    .child("◈")
                    .into_any_element(),
                ProjectScope::SingleProject(_) => {
                    let dot = item
                        .project_color
                        .map(|c| palette.project_color(c).0)
                        .unwrap_or(palette.accent_primary);
                    div()
                        .flex_none()
                        .size(px(7.))
                        .rounded_full()
                        .bg(dot)
                        .into_any_element()
                }
            },
            PaletteItemKind::View(_) => div()
                .flex_none()
                .text_size(px(11.))
                .text_color(palette.text_muted)
                .child("→")
                .into_any_element(),
            PaletteItemKind::Memory(_) => {
                let dot = item
                    .project_color
                    .map(|c| palette.project_color(c).0)
                    .unwrap_or(palette.accent_primary);
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .flex_none()
                    .child(div().size(px(6.)).rounded_full().bg(dot))
                    .child(
                        Icon::new(AssetIconName::BookOpen)
                            .size(px(12.))
                            .text_color(palette.text_muted),
                    )
                    .into_any_element()
            }
            PaletteItemKind::Action(_) => div()
                .flex_none()
                .text_size(px(11.))
                .text_color(palette.accent_primary)
                .child("⌘")
                .into_any_element(),
        };

        let is_memory = matches!(item.kind, PaletteItemKind::Memory(_));
        let title_el = if is_memory {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font.clone())
                        .text_xs()
                        .font_weight(if is_selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(palette.text_primary)
                        .child(item.title.clone()),
                )
                .when_some(item.memory_preview.clone(), |this, preview| {
                    this.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(palette.text_muted)
                            .child(preview),
                    )
                })
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_weight(if is_selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(palette.text_primary)
                .child(item.title.clone())
                .into_any_element()
        };

        let row = div()
            .id(("palette-item", idx))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .h(px(30.))
            .mx_1p5()
            .px_2p5()
            .rounded(px(6.))
            .cursor_pointer()
            .bg(if is_selected {
                palette.bg_selected
            } else {
                Hsla::transparent_black()
            })
            .hover(|s| {
                if is_selected {
                    s
                } else {
                    s.bg(palette.bg_surface_hover)
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.execute_palette_item(&item_for_click, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .child(leading)
                    .child(title_el),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .flex_none()
                    .when_some(item.subtitle.clone(), |this, sub| {
                        this.child(
                            div()
                                .text_size(px(10.))
                                .text_color(palette.text_muted)
                                .child(sub),
                        )
                    })
                    .when_some(item.shortcut, |this, sc| {
                        this.child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(palette.bg_sidebar)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .font_family(mono_font.clone())
                                .text_size(px(10.))
                                .text_color(palette.text_muted)
                                .child(sc),
                        )
                    }),
            );

        rows.push(row.into_any_element());
    }

    let empty_results = palette_state.filtered.is_empty();

    div()
        .id("command-palette-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .items_center()
        .pt(px(88.))
        .px_4()
        .bg(palette.bg_canvas.alpha(0.55))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.close_command_palette(window, cx);
            }),
        )
        .capture_key_down(
            cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.to_ascii_lowercase();
                match key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        this.close_command_palette(window, cx);
                    }
                    "down" => {
                        cx.stop_propagation();
                        if let Some(ref mut ps) = this.command_palette {
                            ps.move_next();
                            cx.notify();
                        }
                    }
                    "up" => {
                        cx.stop_propagation();
                        if let Some(ref mut ps) = this.command_palette {
                            ps.move_prev();
                            cx.notify();
                        }
                    }
                    "enter" => {
                        cx.stop_propagation();
                        if let Some(item) = this
                            .command_palette
                            .as_ref()
                            .and_then(|p| p.selected_item().cloned())
                        {
                            this.execute_palette_item(&item, window, cx);
                        }
                    }
                    _ => {}
                }
            }),
        )
        .child(
            div()
                .id("command-palette-card")
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(560.))
                .max_h(px(470.))
                .overflow_hidden()
                .rounded(px(10.))
                .bg(palette.bg_surface)
                .border_1()
                .border_color(palette.border_strong)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                // Search input bar
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(palette.border_subtle)
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&query_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .prefix(IconName::Search)
                                    .cleanable(true),
                            ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(palette.bg_sidebar)
                                .border_1()
                                .border_color(palette.border_subtle)
                                .font_family(mono_font.clone())
                                .text_size(px(10.))
                                .text_color(palette.text_muted)
                                .child("Esc"),
                        ),
                )
                // Results list
                .child(
                    div()
                        .id("command-palette-results")
                        .track_scroll(&palette_state.results_scroll_handle)
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .py_1()
                        .when(empty_results, |this| {
                            this.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .py_8()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child(SharedString::from(format!(
                                        "No matches for \"{}\"",
                                        palette_state.query
                                    ))),
                            )
                        })
                        .when(!empty_results, |this| this.children(rows)),
                )
                // Footer hints
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px_3()
                        .py_1p5()
                        .bg(palette.bg_sidebar)
                        .border_t_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(10.))
                        .text_color(palette.text_muted)
                        .child("↑↓ navigate · Enter execute · Esc close")
                        .child(format!("{} results", palette_state.filtered.len())),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::types::{Bead, KnowledgeSnapshot, MemoryEntry};
    use crate::config::ProjectConfig;
    use chrono::Utc;

    fn sample_items() -> Vec<PaletteItem> {
        let mut config = AppConfig::default();
        config.add_or_update_project(ProjectConfig {
            id: "slam".into(),
            name: "SLAM".into(),
            path: "/tmp/slam".into(),
            color: ProjectColor::Indigo,
            pinned: false,
            enabled: true,
            prefix: Some("SLAM".into()),
        });
        config.add_or_update_project(ProjectConfig {
            id: "bb".into(),
            name: "Beadboard".into(),
            path: "/tmp/bb".into(),
            color: ProjectColor::Emerald,
            pinned: false,
            enabled: true,
            prefix: Some("BB".into()),
        });

        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            config.projects[0].clone(),
            vec![Bead {
                id: "SLAM-886.7".into(),
                title: "Add lidar calibration modal".into(),
                status: "open".into(),
                priority: 1,
                ..Default::default()
            }],
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );
        store.upsert_project_snapshot(
            config.projects[1].clone(),
            vec![Bead {
                id: "BB-42".into(),
                title: "Wire command palette fuzzy search".into(),
                status: "in_progress".into(),
                priority: 2,
                ..Default::default()
            }],
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );
        store.upsert_project_memories(
            "bb",
            KnowledgeSnapshot {
                memories: vec![
                    MemoryEntry {
                        key: "arch.dolt-locking".into(),
                        value: "Serialize every bd call through RepoActor".into(),
                    },
                    MemoryEntry {
                        key: "cli.json-envelope".into(),
                        value: "Always pass BD_JSON_ENVELOPE=1 for kv list".into(),
                    },
                ],
                kv_entries: Vec::new(),
            },
            None,
            Utc::now(),
        );

        build_palette_items(&config, &store, false, ThemeMode::System)
    }

    #[test]
    fn fuzzy_score_ranks_exact_and_prefix_above_loose_subsequence() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert_eq!(fuzzy_score("xyz", "abc"), None);

        let exact = fuzzy_score("board", "Board").unwrap();
        let prefix = fuzzy_score("board", "Board View").unwrap();
        let loose = fuzzy_score("board", "beads on a road").unwrap();
        assert!(exact > prefix);
        assert!(prefix > loose);
    }

    #[test]
    fn filter_palette_items_matches_projects_views_ids_and_titles() {
        let items = sample_items();

        // Empty query returns actions, views, projects, and issues.
        let all = filter_palette_items(&items, "");
        assert!(all.iter().any(|i| i.section == PaletteSection::Actions));
        assert!(all.iter().any(|i| i.section == PaletteSection::Views));
        assert!(all.iter().any(|i| i.section == PaletteSection::Projects));
        assert!(all.iter().any(|i| i.section == PaletteSection::Issues));

        // Project name match.
        let proj = filter_palette_items(&items, "slam");
        assert!(proj.iter().any(|i| matches!(
            &i.kind,
            PaletteItemKind::Project(ProjectScope::SingleProject(id)) if id == "slam"
        )));

        // View name match.
        let view = filter_palette_items(&items, "epics");
        assert!(
            view.iter()
                .any(|i| matches!(i.kind, PaletteItemKind::View(ActiveView::Epics)))
        );

        // Bead ID match ranks issue at the top.
        let by_id = filter_palette_items(&items, "BB-42");
        assert!(!by_id.is_empty());
        assert_eq!(
            by_id[0].kind,
            PaletteItemKind::Issue(BeadKey::new("bb", "BB-42"))
        );

        // Bead title match.
        let by_title = filter_palette_items(&items, "lidar calib");
        assert!(by_title.iter().any(|i| matches!(
            &i.kind,
            PaletteItemKind::Issue(k) if k.id == "SLAM-886.7"
        )));

        // Non-matching query returns empty list.
        assert!(filter_palette_items(&items, "zzzzqqqq").is_empty());
    }

    #[test]
    fn command_palette_includes_knowledge_actions_and_fuzzy_matches_memories() {
        let items = sample_items();

        // Go to Knowledge and Remember New Memory appear in empty catalog.
        let all = filter_palette_items(&items, "");
        assert!(
            all.iter()
                .any(|i| matches!(i.kind, PaletteItemKind::View(ActiveView::Knowledge)))
        );
        assert!(all.iter().any(|i| matches!(
            i.kind,
            PaletteItemKind::Action(PaletteAction::RememberMemory)
        )));
        assert!(all.iter().any(|i| i.section == PaletteSection::Memories));

        // Fuzzy match by memory key.
        let by_key = filter_palette_items(&items, "dolt-lock");
        assert!(by_key.iter().any(|i| {
            matches!(&i.kind, PaletteItemKind::Memory(k) if k.project_id == "bb" && k.key == "arch.dolt-locking")
        }));

        // Fuzzy match by memory value content.
        let by_val = filter_palette_items(&items, "BD_JSON_ENVELOPE");
        assert!(by_val.iter().any(|i| {
            matches!(&i.kind, PaletteItemKind::Memory(k) if k.project_id == "bb" && k.key == "cli.json-envelope")
        }));

        // Section ordering places Memories after Issues.
        assert!(PaletteSection::Memories > PaletteSection::Issues);
    }

    #[test]
    fn command_palette_memory_value_search_requires_contiguous_tokens() {
        let mut config = AppConfig::default();
        config.add_or_update_project(ProjectConfig {
            id: "bb".into(),
            name: "Beadboard".into(),
            path: "/tmp/bb".into(),
            color: ProjectColor::Emerald,
            pinned: false,
            enabled: true,
            prefix: Some("BB".into()),
        });
        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            config.projects[0].clone(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );
        store.upsert_project_memories(
            "bb",
            KnowledgeSnapshot {
                memories: vec![
                    MemoryEntry {
                        key: "arch.dolt-locking".into(),
                        value: "Serialize every bd call through RepoActor".into(),
                    },
                    MemoryEntry {
                        key: "write.guard".into(),
                        value: "Serialize Dolt lock writes".into(),
                    },
                    MemoryEntry {
                        key: "ui.contrast".into(),
                        value: "Light and Dark contrast check".into(),
                    },
                ],
                kv_entries: Vec::new(),
            },
            None,
            Utc::now(),
        );
        let items = build_palette_items(&config, &store, false, ThemeMode::System);
        let results = filter_palette_items(&items, "lock");
        let memory_keys: Vec<&str> = results
            .iter()
            .filter_map(|i| match &i.kind {
                PaletteItemKind::Memory(k) => Some(k.key.as_str()),
                _ => None,
            })
            .collect();

        assert!(memory_keys.contains(&"arch.dolt-locking"));
        assert!(memory_keys.contains(&"write.guard"));
        assert!(!memory_keys.contains(&"ui.contrast"));
        assert_eq!(memory_keys.first().copied(), Some("arch.dolt-locking"));
    }

    #[test]
    fn command_palette_caps_filtered_memories_at_fifteen() {
        let mut config = AppConfig::default();
        config.add_or_update_project(ProjectConfig {
            id: "bb".into(),
            name: "Beadboard".into(),
            path: "/tmp/bb".into(),
            color: ProjectColor::Emerald,
            pinned: false,
            enabled: true,
            prefix: Some("BB".into()),
        });
        let mut store = UnifiedStore::new();
        store.upsert_project_snapshot(
            config.projects[0].clone(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Utc::now(),
        );
        let memories: Vec<MemoryEntry> = (0..25)
            .map(|i| MemoryEntry {
                key: format!("note-{i:02}"),
                value: format!("Shared keyword content #{i}"),
            })
            .collect();
        store.upsert_project_memories(
            "bb",
            KnowledgeSnapshot {
                memories,
                kv_entries: Vec::new(),
            },
            None,
            Utc::now(),
        );
        let items = build_palette_items(&config, &store, false, ThemeMode::System);
        let filtered = filter_palette_items(&items, "note-");
        let mem_count = filtered
            .iter()
            .filter(|i| i.section == PaletteSection::Memories)
            .count();
        assert_eq!(mem_count, MAX_FILTERED_MEMORIES);
    }
}
