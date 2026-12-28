mod document;
mod input;
mod renderer;

use crate::terminal::CellSize;

pub use document::{DocItem, KittyDocument, KittyImage};

/// Options for the Kitty pager.
pub struct PagerOptions {
    /// Terminal width in columns.
    pub term_width: u16,
    /// Terminal height in rows.
    pub term_height: u16,
    /// Size of one terminal cell in pixels.
    pub cell: CellSize,
}

/// Display `doc` in an interactive fullscreen pager. Returns when the user
/// presses `q`, `Q`, or `Esc`.
///
/// `refresh` is called every [`POLL_INTERVAL`](crate::watch::POLL_INTERVAL) while the user is idle,
/// with the terminal's current width in columns. When it returns a new
/// document, that replaces the current one in place. The scroll position is
/// kept (clamped to the new length), or, if the width changed since the last
/// document, moved to the same relative place in the reflowed one.
///
/// Returning a document re-rendered for the new width is how text, tables and
/// images follow a resized window.
pub fn page_with_refresh(
    doc: KittyDocument,
    opts: &PagerOptions,
    refresh: &mut dyn FnMut(u16) -> Option<KittyDocument>,
) -> anyhow::Result<()> {
    input::run_pager(doc, opts, refresh)
}
