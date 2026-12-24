//! Primary workspace views (`Tree`, `Board`, `Focus`, `Graph`, `Epics`, `Knowledge`).

pub mod board_view;
pub mod epics_insights_view;
pub mod focus_view;
pub mod graph_view;
pub mod knowledge_view;
pub mod tree_view;

use gpui_kit::{Context, IntoElement};

use crate::ui::app_shell::BeadboardApp;
use crate::ui::state::ActiveView;
use crate::ui::theme::BeadPalette;

/// Dispatch rendering to the currently active workspace view.
pub fn render_active_view(
    app: &BeadboardApp,
    palette: &BeadPalette,
    cx: &mut Context<BeadboardApp>,
) -> impl IntoElement + use<> {
    match app.active_view {
        ActiveView::Tree => tree_view::render_tree_view(app, palette, cx).into_any_element(),
        ActiveView::Board => board_view::render_board_view(app, palette, cx).into_any_element(),
        ActiveView::Focus => focus_view::render_focus_view(app, palette, cx).into_any_element(),
        ActiveView::Graph => graph_view::render_graph_view(app, palette, cx).into_any_element(),
        ActiveView::Epics => {
            epics_insights_view::render_epics_insights_view(app, palette, cx).into_any_element()
        }
        ActiveView::Knowledge => {
            knowledge_view::render_knowledge_view(app, palette, cx).into_any_element()
        }
    }
}
