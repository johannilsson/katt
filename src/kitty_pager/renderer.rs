use std::collections::HashSet;

use crate::ansi;
use crate::kitty_graphics::{transmit, Transmission};
use crate::kitty_pager::document::{DocItem, KittyDocument, KittyImage};
use crate::terminal::CellSize;

/// A single terminal row in the laid-out document.
#[derive(Debug, PartialEq)]
pub(crate) enum LayoutEntry {
    Text(String),
    /// One terminal row of an image.  An image spanning N rows produces N
    /// consecutive entries with `row_in_image` going from 0 to N−1.
    ImageRow {
        /// Where the image is in `KittyDocument::items`.
        item_idx: usize,
        row_in_image: u32,
        total_rows: u32,
    },
}

/// Whether the visible text of `line` contains `query`, which is lowercase,
/// in any case.
pub(crate) fn line_matches(line: &str, query: &str) -> bool {
    ansi::strip(line).to_lowercase().contains(query)
}

/// Wrap `line` in reverse video, re-enabling it after every SGR sequence in
/// the line so that embedded resets (e.g. `\x1b[0m` after inline code) do not
/// cut the highlight short.
pub(crate) fn highlight_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 16);
    out.push_str(ansi::REVERSE);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        if c != '\x1b' {
            continue;
        }
        match chars.next() {
            Some('[') => {
                out.push('[');
                for c2 in chars.by_ref() {
                    out.push(c2);
                    if ansi::ends_csi(c2) {
                        if c2 == 'm' {
                            out.push_str(ansi::REVERSE);
                        }
                        break;
                    }
                }
            }
            Some(c2) => out.push(c2),
            None => {}
        }
    }
    out.push_str(ansi::RESET);
    out
}

/// Build a flat list of terminal rows from a document.
///
/// Text items are split on `\n`; each line becomes one `LayoutEntry`.
/// Image items are expanded into one entry **per terminal row** so that
/// scrolling is row-granular and partial images can be displayed.
pub(crate) fn layout(doc: &KittyDocument, cell: CellSize) -> Vec<LayoutEntry> {
    let mut entries = Vec::new();
    for (item_idx, item) in doc.items.iter().enumerate() {
        match item {
            DocItem::Text(s) => entries.extend(s.split('\n').map(|line| LayoutEntry::Text(line.to_string()))),
            DocItem::Image(img) => {
                let total_rows = img.rows(cell);
                entries.extend((0..total_rows).map(|row_in_image| LayoutEntry::ImageRow { item_idx, row_in_image, total_rows }));
            }
        }
    }
    entries
}

/// Move the cursor to the start of `row`, counted from 0.
fn move_to_row(row: u32) -> String {
    format!("\x1b[{};1H", row + 1)
}

/// One screenful of a document, with a status bar on the last row.
pub(crate) struct Frame<'a> {
    pub doc: &'a KittyDocument,
    pub layout: &'a [LayoutEntry],
    /// The entry on the first row.
    pub top_entry: usize,
    pub screen_rows: u16,
    pub cell: CellSize,
    /// When non-empty, text lines whose plain content contains it
    /// (case-insensitive) are shown in reverse video.
    pub search_query: &'a str,
    /// Shown in the status bar: the search prompt during input mode, the
    /// active query in normal mode, or nothing.
    pub status_text: &'a str,
}

impl Frame<'_> {
    /// Render the frame to a `String`.
    ///
    /// Images are placed with source-rectangle cropping (`y=`, `r=`) so that
    /// partially-visible images render correctly when scrolled.  Pixel data is
    /// transmitted once (`a=t`) and re-placed cheaply (`a=p`) on subsequent
    /// frames; `transmitted` holds the ids of the images the terminal has.
    pub(crate) fn render(&self, transmitted: &mut HashSet<u32>) -> String {
        let mut out = String::new();

        // Delete all image placements (keeps cached pixel data).
        out.push_str("\x1b_Ga=d,d=a,q=2;\x1b\\");
        // Cursor home — no screen clear.
        out.push_str("\x1b[H");

        let max_content_rows = u32::from(self.screen_rows.saturating_sub(1));
        let mut rows_rendered: u32 = 0;
        // Track which images have already been placed in this frame so we skip
        // their continuation rows.
        let mut placed_images: HashSet<usize> = HashSet::new();
        let query_lower = self.search_query.to_lowercase();

        for entry in self.layout.iter().skip(self.top_entry) {
            if rows_rendered >= max_content_rows {
                break;
            }

            match entry {
                LayoutEntry::Text(line) => {
                    // Clear the row before writing, not after: with autowrap off,
                    // a full-width line leaves the cursor on the last column, and
                    // erasing from there would wipe out its last character.
                    out.push_str("\x1b[2K");
                    if !query_lower.is_empty() && line_matches(line, &query_lower) {
                        out.push_str(&highlight_line(line));
                    } else {
                        out.push_str(line);
                    }
                    out.push_str("\r\n");
                    rows_rendered += 1;
                }
                LayoutEntry::ImageRow { item_idx, row_in_image, total_rows } => {
                    if !placed_images.insert(*item_idx) {
                        // Already placed this image — skip continuation row.
                        continue;
                    }
                    let DocItem::Image(img) = &self.doc.items[*item_idx] else {
                        unreachable!("layout makes image rows from images only");
                    };
                    let visible_rows = (total_rows - row_in_image).min(max_content_rows - rows_rendered);

                    // Clear every row the image will occupy.  Kitty
                    // images are virtual overlays — they float on top of
                    // the text grid.  Without clearing, text from a
                    // previous frame bleeds through under the image.
                    for row in rows_rendered..rows_rendered + visible_rows {
                        out.push_str(&move_to_row(row));
                        out.push_str("\x1b[K");
                    }
                    // Return cursor to image start row for placement.
                    out.push_str(&move_to_row(rows_rendered));

                    if transmitted.insert(img.id) {
                        // Sending the data apart from placing it avoids visual
                        // artifacts during the transfer (the terminal never
                        // shows a partially-received image) and leaves the
                        // cached image at its full resolution.
                        let store = Transmission::Store { id: img.id };
                        out.push_str(&transmit(&img.rgba_data, img.pixel_width, img.pixel_height, store));
                    }
                    let crop = (visible_rows < *total_rows).then(|| {
                        let top_px = img.source_height(*row_in_image, self.cell);
                        Crop {
                            top_px,
                            // No more than the pixels that remain.
                            height_px: img
                                .source_height(visible_rows, self.cell)
                                .min(img.pixel_height.saturating_sub(top_px)),
                            rows: visible_rows,
                        }
                    });
                    out.push_str(&place(img, self.cell, crop));

                    // Position cursor at the row after the image.
                    rows_rendered += visible_rows;
                    out.push_str(&move_to_row(rows_rendered));
                }
            }
        }

        // Clear remaining rows below content.
        for _ in rows_rendered..max_content_rows {
            out.push_str("\x1b[K\r\n");
        }

        out.push_str(&self.status_bar());
        out
    }

    fn status_bar(&self) -> String {
        // An empty document is shown to its end.
        let pct = ((self.top_entry + 1) * 100).checked_div(self.layout.len()).unwrap_or(100).min(100);
        let text = if self.status_text.is_empty() {
            format!(" {pct}%")
        } else {
            format!(" {pct}%  {}", self.status_text)
        };
        format!("\x1b[{};1H\x1b[2K{}", self.screen_rows, ansi::styled(ansi::REVERSE, text))
    }
}

/// The part of an image that is on screen, when that is not all of it.
#[derive(Clone, Copy)]
struct Crop {
    /// Pixels of the image above the part shown.
    top_px: u32,
    /// Pixels of the image the part shown is high.
    height_px: u32,
    /// Terminal rows the part shown takes.
    rows: u32,
}

/// Emit a `a=p` placement command (no pixel data, uses terminal cache).
///
/// `c=` is always given, to anchor the display width: without it the terminal
/// may scale a cropped image (`r=`) to fill the full terminal width.  Cropping
/// limits the source rectangle via `y=` and `h=`, which doesn't rescale — the
/// terminal keeps the same scale factor derived from `c=`.
fn place(img: &KittyImage, cell: CellSize, crop: Option<Crop>) -> String {
    let crop_params = match crop {
        Some(Crop { top_px, height_px, rows }) => format!(",y={top_px},h={height_px},r={rows}"),
        None => String::new(),
    };
    format!("\x1b_Ga=p,i={},c={}{crop_params},q=2;\x1b\\", img.id, img.cols(cell))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(width: u32, height: u32) -> CellSize {
        CellSize::new(width, height).unwrap()
    }

    /// The top of the document on a 24-row screen, with no search.
    fn frame_of<'a>(doc: &'a KittyDocument, layout: &'a [LayoutEntry], cell: CellSize) -> Frame<'a> {
        Frame { doc, layout, top_entry: 0, screen_rows: 24, cell, search_query: "", status_text: "" }
    }

    fn make_doc(items: Vec<DocItem>) -> KittyDocument {
        KittyDocument { items }
    }

    #[test]
    fn layout_text_splits_on_newlines() {
        let doc = make_doc(vec![DocItem::Text("line1\nline2\nline3".to_string())]);
        let entries = layout(&doc, cell(8, 16));
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn layout_image_expands_to_rows() {
        let img = KittyImage {
            id: 1,
            rgba_data: vec![0u8; 4 * 10 * 35],
            pixel_width: 10,
            pixel_height: 35,
            display_cols: None,
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        // 35 / 16 = 2.1875 → ceil = 3 → 3 layout entries
        let entries = layout(&doc, cell(8, 16));
        let row = |row_in_image| LayoutEntry::ImageRow { item_idx: 0, row_in_image, total_rows: 3 };
        assert_eq!(entries, [row(0), row(1), row(2)]);
    }

    #[test]
    fn layout_image_minimum_one_row() {
        let img = KittyImage {
            id: 2,
            rgba_data: vec![0u8; 4],
            pixel_width: 1,
            pixel_height: 1,
            display_cols: None,
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        let entries = layout(&doc, cell(8, 16));
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn layout_image_accounts_for_display_cols_scaling() {
        // Image: 3000×1500px (e.g. mermaid at 3x scale), display_cols=200.
        // cell_px_width=9, cell_px_height=18.
        // display_width_px = 200 * 9 = 1800
        // displayed_height = 1500 * 1800 / 3000 = 900
        // total_rows = ceil(900 / 18) = 50
        //
        // Without the fix, raw pixel_height would give ceil(1500/18) = 84 rows.
        let img = KittyImage {
            id: 10,
            rgba_data: vec![0u8; 4 * 3000 * 1500],
            pixel_width: 3000,
            pixel_height: 1500,
            display_cols: Some(200),
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        let entries = layout(&doc, cell(9, 18));
        assert_eq!(entries.len(), 50);
    }

    #[test]
    fn render_frame_clears_text_rows_before_writing_them() {
        // A full-width line must not be followed by an erase: the cursor is
        // still on its last column, so the erase would delete that character.
        let doc = make_doc(vec![DocItem::Text("abc\ndef".to_string())]);
        let entries = layout(&doc, cell(10, 20));
        let mut transmitted = HashSet::new();
        let frame = Frame { screen_rows: 5, ..frame_of(&doc, &entries, cell(10, 20)) }.render(&mut transmitted);
        assert!(frame.contains("\x1b[2Kabc\r\n\x1b[2Kdef\r\n"));
        assert!(!frame.contains("abc\x1b[K"));
    }

    #[test]
    fn render_frame_contains_status_bar() {
        let doc = make_doc(vec![DocItem::Text("hello".to_string())]);
        let entries = layout(&doc, cell(8, 16));
        let mut transmitted = HashSet::new();
        let frame = frame_of(&doc, &entries, cell(8, 16)).render(&mut transmitted);
        assert!(frame.contains("\x1b[7m "));
    }

    #[test]
    fn render_frame_no_screen_clear() {
        let doc = make_doc(vec![DocItem::Text("hello".to_string())]);
        let entries = layout(&doc, cell(8, 16));
        let mut transmitted = HashSet::new();
        let frame = frame_of(&doc, &entries, cell(8, 16)).render(&mut transmitted);
        assert!(!frame.contains("\x1b[2J"));
        assert!(frame.contains("a=d,d=a"));
        assert!(frame.contains("\x1b[H"));
    }

    #[test]
    fn render_frame_transmits_then_replaces() {
        let img = KittyImage {
            id: 42,
            rgba_data: vec![255u8; 4 * 4 * 4],
            pixel_width: 4,
            pixel_height: 4,
            display_cols: None,
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        let entries = layout(&doc, cell(8, 16));
        let mut transmitted = HashSet::new();

        let frame = frame_of(&doc, &entries, cell(8, 16)).render(&mut transmitted);
        // First frame: transmit (a=t) then place (a=p).
        assert!(frame.contains("a=t"));
        assert!(frame.contains("a=p,i=42"));
        assert!(transmitted.contains(&42));
        // Transmit must come before placement.
        let transmit_pos = frame.find("a=t").unwrap();
        let place_pos = frame.find("a=p").unwrap();
        assert!(transmit_pos < place_pos);

        let frame2 = frame_of(&doc, &entries, cell(8, 16)).render(&mut transmitted);
        // Second frame: placement only (no retransmission).
        assert!(frame2.contains("a=p,i=42"));
        assert!(!frame2.contains("a=t"));
    }

    #[test]
    fn render_frame_partial_image_top_cropped() {
        // Image: 80×48px, display_cols=10, cell 8×16px.
        // Displayed height = 48 * (10*8) / 80 = 48px → ceil(48/16) = 3 rows.
        // Start at row 1 (skip first row) → should crop y=16.
        let img = KittyImage {
            id: 7,
            rgba_data: vec![0u8; 4 * 80 * 48],
            pixel_width: 80,
            pixel_height: 48,
            display_cols: Some(10),
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        let entries = layout(&doc, cell(8, 16));
        assert_eq!(entries.len(), 3); // 3 rows

        let mut transmitted = HashSet::new();
        // Skip the first image row (top_entry=1 → row_in_image=1).
        let frame = Frame { top_entry: 1, ..frame_of(&doc, &entries, cell(8, 16)) }.render(&mut transmitted);
        // Should transmit with y=16 (1 row * 16px), h=32 (2 visible rows × 16px),
        // and r=2 (2 visible display rows).
        assert!(frame.contains("y=16"));
        assert!(frame.contains("h=32"));
        assert!(frame.contains("r=2"));
    }

    #[test]
    fn render_frame_scaled_image_crop_coordinates() {
        // Image: 3000×1500px, display_cols=200, cell 9×18px.
        // Scale factor = display_w / pixel_w = 1800 / 3000 = 0.6
        // Inverse scale = 3000 / 1800 = 5/3
        // Displayed height = 1500 * 1800 / 3000 = 900px → 50 rows.
        //
        // Scrolling to row 1:
        //   crop_top = 1 * 18 * 3000 / 1800 = 30
        //   src_h    = 49 * 18 * 3000 / 1800 = 1470
        // (screen 51 rows → 50 content rows → 49 visible from row 1)
        let img = KittyImage {
            id: 20,
            rgba_data: vec![0u8; 4 * 3000 * 1500],
            pixel_width: 3000,
            pixel_height: 1500,
            display_cols: Some(200),
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        let entries = layout(&doc, cell(9, 18));
        assert_eq!(entries.len(), 50);

        let mut transmitted = HashSet::new();
        let frame = Frame { top_entry: 1, screen_rows: 51, ..frame_of(&doc, &entries, cell(9, 18)) }.render(&mut transmitted);
        assert!(frame.contains("y=30"), "expected y=30 in frame");
        assert!(frame.contains("h=1470"), "expected h=1470 in frame");
        assert!(frame.contains("r=49"), "expected r=49 in frame");
    }

    #[test]
    fn render_frame_partial_image_bottom_cropped() {
        // Image is 48px tall = 3 rows.  Screen has only 2 content rows (3 - 1 status).
        let img = KittyImage {
            id: 8,
            rgba_data: vec![0u8; 4 * 4 * 48],
            pixel_width: 4,
            pixel_height: 48,
            display_cols: None,
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        let entries = layout(&doc, cell(8, 16));

        let mut transmitted = HashSet::new();
        // Screen is 3 rows: 2 content + 1 status.  Image needs 3 rows → clipped to 2.
        let frame = Frame { screen_rows: 3, ..frame_of(&doc, &entries, cell(8, 16)) }.render(&mut transmitted);
        assert!(frame.contains("h=32"));
        assert!(frame.contains("r=2"));
    }

    #[test]
    fn render_frame_clears_rows_under_image() {
        // Text (5 lines) followed by an image (3 rows at 48px / 16px cell).
        // With a 10-row screen (9 content + 1 status), the image starts at
        // row 6 and occupies rows 6–8.  Those rows must be cleared before
        // the image is placed so old text from a previous frame doesn't
        // bleed through the Kitty virtual overlay.
        let img = KittyImage {
            id: 99,
            rgba_data: vec![0u8; 4 * 4 * 48],
            pixel_width: 4,
            pixel_height: 48,
            display_cols: None,
        };
        let doc = make_doc(vec![
            DocItem::Text("a\nb\nc\nd\ne".to_string()),
            DocItem::Image(img),
        ]);
        let entries = layout(&doc, cell(8, 16));
        // 5 text rows + 3 image rows = 8 entries.
        assert_eq!(entries.len(), 8);

        let mut transmitted = HashSet::new();
        let frame = Frame { screen_rows: 10, ..frame_of(&doc, &entries, cell(8, 16)) }.render(&mut transmitted);

        // Image starts at content row 5 → terminal row 6 (1-based).
        // Rows 6, 7, 8 must each have a clear-line sequence (\x1b[K)
        // emitted BEFORE the image placement escape.
        let place_pos = frame.find("a=p").expect("expected image placement");
        for row in 6..=8u32 {
            let clear = format!("\x1b[{row};1H\x1b[K");
            let clear_pos = frame.find(&clear).unwrap_or_else(|| {
                panic!("expected clear sequence for row {row}: {clear:?}")
            });
            assert!(
                clear_pos < place_pos,
                "clear for row {row} must come before image placement"
            );
        }
    }

    #[test]
    fn render_frame_natural_size_image_always_has_cols() {
        // Image: 80×48px, display_cols=None (natural size), cell 8×16.
        // natural_cols = 80 / 8 = 10.
        // When cropped (partial visibility), c=10 must be included
        // to prevent the terminal from scaling the image to full width.
        let img = KittyImage {
            id: 50,
            rgba_data: vec![0u8; 4 * 80 * 48],
            pixel_width: 80,
            pixel_height: 48,
            display_cols: None,
        };
        let doc = make_doc(vec![DocItem::Image(img)]);
        let entries = layout(&doc, cell(8, 16));
        assert_eq!(entries.len(), 3); // 48 / 16 = 3 rows

        let mut transmitted = HashSet::new();
        // Screen has 2 content rows → image is bottom-cropped to 2 rows.
        let frame = Frame { screen_rows: 3, ..frame_of(&doc, &entries, cell(8, 16)) }.render(&mut transmitted);
        assert!(frame.contains("c=10"), "expected c=10 for natural-size image crop");
        assert!(frame.contains("r=2"), "expected r=2 for bottom crop");

        // Full image visible (no crop) — c= should still be present.
        let frame2 = frame_of(&doc, &entries, cell(8, 16)).render(&mut transmitted);
        assert!(frame2.contains("c=10"), "expected c=10 even without crop");
    }

    #[test]
    fn render_frame_highlights_search_match() {
        let doc = make_doc(vec![DocItem::Text("foo bar\nbaz qux".to_string())]);
        let entries = layout(&doc, cell(8, 16));
        let mut transmitted = HashSet::new();
        let frame = Frame { search_query: "bar", ..frame_of(&doc, &entries, cell(8, 16)) }.render(&mut transmitted);
        // The matching line ("foo bar") should be wrapped in reverse-video.
        assert!(frame.contains("\x1b[7mfoo bar\x1b[0m"), "expected highlighted match line");
        // The non-matching line should not be highlighted.
        assert!(!frame.contains("\x1b[7mbaz qux"));
    }

    #[test]
    fn render_frame_no_highlight_when_no_query() {
        let doc = make_doc(vec![DocItem::Text("hello world".to_string())]);
        let entries = layout(&doc, cell(8, 16));
        let mut transmitted = HashSet::new();
        let frame = frame_of(&doc, &entries, cell(8, 16)).render(&mut transmitted);
        assert!(!frame.contains("\x1b[7mhello world"));
    }

    #[test]
    fn render_frame_highlight_survives_embedded_reset() {
        let doc = make_doc(vec![DocItem::Text(
            "some \x1b[96m code \x1b[0m here and \x1b[1mbold\x1b[0m text".to_string(),
        )]);
        let entries = layout(&doc, cell(8, 16));
        let mut transmitted = HashSet::new();
        let frame = Frame { search_query: "text", ..frame_of(&doc, &entries, cell(8, 16)) }.render(&mut transmitted);
        // Reverse video is re-enabled after each reset, so the match at the
        // end of the line is still highlighted.
        assert!(frame.contains("\x1b[0m\x1b[7m text\x1b[0m"), "frame: {frame:?}");
    }

    #[test]
    fn highlight_line_reenables_reverse_after_every_sgr() {
        assert_eq!(highlight_line("plain"), "\x1b[7mplain\x1b[0m");
        assert_eq!(
            highlight_line("a\x1b[0mb\x1b[1;34mc"),
            "\x1b[7ma\x1b[0m\x1b[7mb\x1b[1;34m\x1b[7mc\x1b[0m"
        );
    }

    #[test]
    fn highlight_line_leaves_non_sgr_sequences_alone() {
        // Cursor movement (CSI ... H) and OSC 8 links are passed through untouched.
        assert_eq!(highlight_line("\x1b[2Hx"), "\x1b[7m\x1b[2Hx\x1b[0m");
        let link = "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\";
        assert_eq!(highlight_line(link), format!("\x1b[7m{link}\x1b[0m"));
    }

    #[test]
    fn status_bar_shows_the_position_and_the_status_text() {
        let doc = make_doc(vec![DocItem::Text("a\nb\nc\nd".to_string())]);
        let entries = layout(&doc, cell(8, 16));
        let frame = Frame { top_entry: 1, ..frame_of(&doc, &entries, cell(8, 16)) };
        assert_eq!(frame.status_bar(), "\x1b[24;1H\x1b[2K\x1b[7m 50%\x1b[0m");
        let frame = Frame { status_text: "/x_", ..frame };
        assert_eq!(frame.status_bar(), "\x1b[24;1H\x1b[2K\x1b[7m 50%  /x_\x1b[0m");
    }

    #[test]
    fn an_empty_document_still_has_a_status_bar() {
        let doc = make_doc(Vec::new());
        assert!(frame_of(&doc, &[], cell(8, 16)).status_bar().contains(" 100%"));
    }
}
