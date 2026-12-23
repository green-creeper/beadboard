//! Modal dialogs and floating overlays: Create/Edit Issue modal, `⌘K` Command Palette, and `?` Shortcut Help.

pub mod command_palette;
pub mod create_edit;
pub mod shortcut_help;

pub use command_palette::{
    CommandPaletteState, PaletteAction, PaletteItem, PaletteItemKind, PaletteSection,
    build_palette_items, filter_palette_items, fuzzy_score, render_command_palette,
};
pub use create_edit::{
    BUILTIN_ISSUE_TYPES, CreateDraft, CreateEditModalState, CreateEditMode, DescriptionTab,
    render_create_edit_modal,
};
pub use shortcut_help::{
    SHORTCUT_SECTIONS, ShortcutEntry, ShortcutSection, render_shortcut_help_modal,
};
