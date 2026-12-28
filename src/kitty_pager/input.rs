use std::collections::HashSet;
use std::io::Write;

use anyhow::Result;
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};

use crate::kitty_pager::document::KittyDocument;
use crate::kitty_pager::renderer::{layout, line_matches, Frame, LayoutEntry};
use crate::kitty_pager::PagerOptions;
use crate::terminal::CellSize;
use crate::watch::POLL_INTERVAL;

// ── Search types ─────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
enum SearchDirection {
    Forward,
    Backward,
}

impl SearchDirection {
    fn prefix(self) -> char {
        match self {
            SearchDirection::Forward => '/',
            SearchDirection::Backward => '?',
        }
    }

    fn reversed(self) -> Self {
        match self {
            SearchDirection::Forward => SearchDirection::Backward,
            SearchDirection::Backward => SearchDirection::Forward,
        }
    }
}

/// The lines a query was found on, at least one, and which of them is current.
#[derive(Debug, PartialEq)]
struct Matches {
    /// Sorted layout-entry indices.
    entries: Vec<usize>,
    /// Current position within `entries`.
    current: usize,
}

impl Matches {
    /// The matches of `query` in `entries`, the current one being the first to
    /// jump to when a search starts with `top_entry` at the top of the screen.
    /// Both directions include the top line itself, and wrap around when
    /// nothing lies in the search direction. `None` when nothing matches.
    fn find(entries: &[LayoutEntry], query: &str, top_entry: usize, direction: SearchDirection) -> Option<Self> {
        let entries = find_matches(entries, query);
        let last = entries.len().checked_sub(1)?;
        let current = match direction {
            SearchDirection::Forward => entries.iter().position(|&m| m >= top_entry).unwrap_or(0),
            SearchDirection::Backward => entries.iter().rposition(|&m| m <= top_entry).unwrap_or(last),
        };
        Some(Self { entries, current })
    }

    /// Step one match in `direction`, wrapping around.
    fn step(&mut self, direction: SearchDirection) {
        let len = self.entries.len();
        self.current = match direction {
            SearchDirection::Forward => (self.current + 1) % len,
            SearchDirection::Backward => self.current.checked_sub(1).unwrap_or(len - 1),
        };
    }

    /// The layout entry of the current match.
    fn entry(&self) -> usize {
        self.entries[self.current]
    }
}

struct SearchState {
    query: String,
    /// `None` when the query is nowhere in the document.
    matches: Option<Matches>,
    /// Direction of the search that set `query`; `n` repeats it, `N` reverses it.
    direction: SearchDirection,
}

impl SearchState {
    /// Search again in a new layout, so match indices stay valid. The current
    /// match stays the same one in order, as far as there are that many.
    fn relocate(&mut self, entries: &[LayoutEntry]) {
        let current = self.matches.as_ref().map_or(0, |m| m.current);
        let entries = find_matches(entries, &self.query);
        self.matches = entries.len().checked_sub(1).map(|last| Matches { entries, current: current.min(last) });
    }
}

enum InputMode {
    Normal,
    SearchInput {
        buffer: String,
        direction: SearchDirection,
    },
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Return the layout-entry indices (in order) whose text contains `query`
/// (case-insensitive).  Image rows are never matched.
fn find_matches(entries: &[LayoutEntry], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    let lower = query.to_lowercase();
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| matches!(entry, LayoutEntry::Text(line) if line_matches(line, &lower)))
        .map(|(i, _)| i)
        .collect()
}

/// The query to run when the search prompt is submitted with `buffer`.  Like
/// `less`, an empty buffer repeats the previous query; with no previous search
/// there is nothing to run.
fn submitted_query(buffer: &str, previous: Option<&SearchState>) -> Option<String> {
    if buffer.is_empty() {
        previous.map(|s| s.query.clone())
    } else {
        Some(buffer.to_string())
    }
}

/// Build the string to append to the status bar based on the current mode and
/// search state.  Empty string means nothing extra is shown.
fn status_suffix(mode: &InputMode, search: Option<&SearchState>) -> String {
    match (mode, search) {
        (InputMode::SearchInput { buffer, direction }, _) => format!("{}{buffer}_", direction.prefix()),
        (InputMode::Normal, Some(SearchState { query, matches, direction })) => {
            let position = match matches {
                Some(m) => format!("{}/{}", m.current + 1, m.entries.len()),
                None => "No matches".to_string(),
            };
            format!("{}{query} [{position}]", direction.prefix())
        }
        (InputMode::Normal, None) => String::new(),
    }
}

/// Keep the reader at the same relative place when the document is reflowed
/// to a new width and its row count changes.
fn rescale_top(top: usize, old_len: usize, new_len: usize) -> usize {
    if old_len == 0 || new_len == 0 {
        return 0;
    }
    (top * new_len / old_len).min(new_len - 1)
}

/// Current cell size in pixels, e.g. after the font was zoomed. Uses the
/// window-size ioctl rather than an escape-sequence query, which would race
/// with the event reader.
fn current_cell_size() -> Option<CellSize> {
    let ws = crossterm::terminal::window_size().ok()?;
    CellSize::in_window(ws.columns, ws.rows, ws.width, ws.height)
}

// ── Pager state ───────────────────────────────────────────────────────────────

/// What a key press calls for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum KeyOutcome {
    Redraw,
    Ignored,
    Quit,
}

/// The document on screen and where the reader is in it.
struct Pager {
    doc: KittyDocument,
    /// The rows of `doc` at the current cell size.
    entries: Vec<LayoutEntry>,
    /// The entry at the top of the screen.
    top_entry: usize,
    screen_rows: u16,
    screen_cols: u16,
    /// The width the current document was rendered for.
    doc_cols: u16,
    cell: CellSize,
    mode: InputMode,
    search: Option<SearchState>,
    /// Ids of the images the terminal holds the data of.
    transmitted: HashSet<u32>,
}

impl Pager {
    fn new(doc: KittyDocument, opts: &PagerOptions) -> Self {
        Self {
            entries: layout(&doc, opts.cell),
            doc,
            top_entry: 0,
            screen_rows: opts.term_height,
            screen_cols: opts.term_width,
            doc_cols: opts.term_width,
            cell: opts.cell,
            mode: InputMode::Normal,
            search: None,
            transmitted: HashSet::new(),
        }
    }

    fn draw(&mut self, out: &mut impl Write) -> Result<()> {
        let frame = Frame {
            doc: &self.doc,
            layout: &self.entries,
            top_entry: self.top_entry,
            screen_rows: self.screen_rows,
            cell: self.cell,
            search_query: self.search.as_ref().map_or("", |s| s.query.as_str()),
            status_text: &status_suffix(&self.mode, self.search.as_ref()),
        };
        write!(out, "{}", frame.render(&mut self.transmitted))?;
        out.flush()?;
        Ok(())
    }

    /// The last entry the document can be scrolled to.
    fn max_top(&self) -> usize {
        self.entries.len().saturating_sub(1)
    }

    /// Lay the document out again, after it or the cell size changed.
    fn relayout(&mut self) {
        self.entries = layout(&self.doc, self.cell);
        if let Some(search) = &mut self.search {
            search.relocate(&self.entries);
        }
    }

    /// Show `doc`, rendered for the current screen width, instead.
    fn replace_doc(&mut self, doc: KittyDocument, out: &mut impl Write) -> Result<()> {
        let old_len = self.entries.len();
        self.doc = doc;
        self.relayout();
        self.top_entry = if self.doc_cols == self.screen_cols {
            self.top_entry.min(self.max_top())
        } else {
            // Reflowed: lines moved, so keep the relative position.
            rescale_top(self.top_entry, old_len, self.entries.len())
        };
        self.doc_cols = self.screen_cols;
        // The new document numbers its images from scratch, so the
        // terminal's copies of the old ones must not be reused.
        write!(out, "\x1b_Ga=d,d=A,q=2;\x1b\\")?;
        self.transmitted.clear();
        Ok(())
    }

    /// Fit the current document to a resized screen; it is reflowed to the new
    /// width by `replace_doc`.
    fn resize(&mut self, cols: u16, rows: u16, cell: Option<CellSize>) {
        self.screen_cols = cols;
        self.screen_rows = rows;
        self.cell = cell.unwrap_or(self.cell);
        self.relayout();
        self.top_entry = self.top_entry.min(self.max_top());
    }

    fn handle_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> KeyOutcome {
        // Search-input mode captures the query string.
        let InputMode::SearchInput { buffer, direction } = &mut self.mode else {
            return self.handle_normal_key(code, modifiers);
        };
        match code {
            KeyCode::Esc => self.mode = InputMode::Normal,
            KeyCode::Char('c') if modifiers == KeyModifiers::CONTROL => self.mode = InputMode::Normal,
            KeyCode::Enter => {
                let direction = *direction;
                if let Some(query) = submitted_query(buffer, self.search.as_ref()) {
                    let matches = Matches::find(&self.entries, &query, self.top_entry, direction);
                    if let Some(matches) = &matches {
                        self.top_entry = matches.entry();
                    }
                    self.search = Some(SearchState { query, matches, direction });
                }
                self.mode = InputMode::Normal;
            }
            // Like `less`, deleting from an empty prompt leaves it.
            KeyCode::Backspace => {
                if buffer.pop().is_none() {
                    self.mode = InputMode::Normal;
                }
            }
            KeyCode::Char(c) if modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT => buffer.push(c),
            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Redraw
    }

    /// Normal mode: scrolling, search initiation, quit.
    fn handle_normal_key(&mut self, code: KeyCode, modifiers: KeyModifiers) -> KeyOutcome {
        let max_top = self.max_top();
        let full_page = usize::from(self.screen_rows).saturating_sub(2).max(1);
        let half_page = full_page / 2;

        match (code, modifiers) {
            (KeyCode::Esc, _) if self.search.is_some() => self.search = None,
            (KeyCode::Char('q' | 'Q') | KeyCode::Esc, _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                return KeyOutcome::Quit;
            }

            // Search initiation
            (KeyCode::Char(c @ ('/' | '?')), _) => {
                let direction = if c == '/' { SearchDirection::Forward } else { SearchDirection::Backward };
                self.mode = InputMode::SearchInput { buffer: String::new(), direction };
            }

            // Search navigation
            (KeyCode::Char(c @ ('n' | 'N')), _) => {
                let Some(search) = &mut self.search else {
                    return KeyOutcome::Ignored;
                };
                if let Some(matches) = &mut search.matches {
                    matches.step(if c == 'n' { search.direction } else { search.direction.reversed() });
                    self.top_entry = matches.entry();
                }
            }

            // Scrolling
            (KeyCode::Char('j') | KeyCode::Down, _) => self.top_entry = (self.top_entry + 1).min(max_top),
            (KeyCode::Char('k') | KeyCode::Up, _) => self.top_entry = self.top_entry.saturating_sub(1),
            (KeyCode::Char('d'), KeyModifiers::CONTROL) => self.top_entry = (self.top_entry + half_page).min(max_top),
            (KeyCode::Char('b'), KeyModifiers::CONTROL) => self.top_entry = self.top_entry.saturating_sub(half_page),
            (KeyCode::PageDown, _) => self.top_entry = (self.top_entry + full_page).min(max_top),
            (KeyCode::PageUp, _) => self.top_entry = self.top_entry.saturating_sub(full_page),
            (KeyCode::Home | KeyCode::Char('g'), _) => self.top_entry = 0,
            (KeyCode::End | KeyCode::Char('G'), _) => self.top_entry = max_top,

            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Redraw
    }
}

// ── Event loop ────────────────────────────────────────────────────────────────

/// Asked for a new document while idle; receives the terminal width in columns.
type Refresh<'a> = &'a mut dyn FnMut(u16) -> Option<KittyDocument>;

/// Run the interactive pager until the user quits.
pub(crate) fn run_pager(doc: KittyDocument, opts: &PagerOptions, refresh: Refresh) -> Result<()> {
    let mut pager = Pager::new(doc, opts);
    if pager.entries.is_empty() {
        return Ok(());
    }

    let mut stdout = std::io::stdout();
    enable_raw_mode()?;
    execute!(stdout, EnterAlternateScreen)?;
    write!(stdout, "\x1b[?7l")?;
    stdout.flush()?;

    let result = event_loop(&mut pager, &mut stdout, refresh);

    let _ = write!(stdout, "\x1b[?7h");
    let _ = stdout.flush();
    let _ = execute!(stdout, LeaveAlternateScreen);
    let _ = disable_raw_mode();

    result
}

fn event_loop(pager: &mut Pager, stdout: &mut impl Write, refresh: Refresh) -> Result<()> {
    pager.draw(stdout)?;
    loop {
        if !event::poll(POLL_INTERVAL)? {
            if let Some(doc) = refresh(pager.screen_cols) {
                pager.replace_doc(doc, stdout)?;
                pager.draw(stdout)?;
            }
            continue;
        }
        match event::read()? {
            Event::Key(KeyEvent { code, modifiers, .. }) => match pager.handle_key(code, modifiers) {
                KeyOutcome::Redraw => pager.draw(stdout)?,
                KeyOutcome::Ignored => {}
                KeyOutcome::Quit => return Ok(()),
            },
            Event::Resize(cols, rows) => {
                // Redraw the current document right away; the reflow to the
                // new width is asked of `refresh` once resizing settles (the
                // next idle tick), so dragging a window edge stays smooth.
                pager.resize(cols, rows, current_cell_size());
                pager.draw(stdout)?;
            }
            _ => {}
        }
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kitty_pager::document::{DocItem, KittyDocument, KittyImage};

    fn cell() -> CellSize {
        CellSize::new(8, 16).unwrap()
    }

    fn text_doc(text: &str) -> KittyDocument {
        KittyDocument { items: vec![DocItem::Text(text.to_string())] }
    }

    fn image_doc() -> KittyDocument {
        KittyDocument {
            items: vec![DocItem::Image(KittyImage {
                id: 1,
                rgba_data: vec![0u8; 4 * 8 * 8],
                pixel_width: 8,
                pixel_height: 8,
                display_cols: None,
            })],
        }
    }

    #[test]
    fn rescale_top_keeps_relative_position() {
        assert_eq!(rescale_top(50, 100, 200), 100);
        assert_eq!(rescale_top(50, 100, 50), 25);
        assert_eq!(rescale_top(0, 100, 200), 0);
    }

    #[test]
    fn rescale_top_stays_in_bounds() {
        assert_eq!(rescale_top(99, 100, 10), 9);
        assert_eq!(rescale_top(5, 0, 10), 0);
        assert_eq!(rescale_top(5, 10, 0), 0);
    }

    #[test]
    fn find_matches_text_entries() {
        let doc = text_doc("hello world\nfoo bar\nhello again");
        let entries = layout(&doc, cell());
        let matches = find_matches(&entries, "hello");
        assert_eq!(matches, vec![0, 2]);
    }

    #[test]
    fn find_matches_ignores_images() {
        let doc = image_doc();
        let entries = layout(&doc, cell());
        let matches = find_matches(&entries, "anything");
        assert!(matches.is_empty());
    }

    #[test]
    fn find_matches_case_insensitive() {
        let doc = text_doc("Hello World");
        let entries = layout(&doc, cell());
        assert!(!find_matches(&entries, "hello").is_empty());
        assert!(!find_matches(&entries, "WORLD").is_empty());
    }

    #[test]
    fn find_matches_no_match() {
        let doc = text_doc("foo bar");
        let entries = layout(&doc, cell());
        assert!(find_matches(&entries, "xyz").is_empty());
    }

    #[test]
    fn find_matches_empty_query_returns_empty() {
        let doc = text_doc("foo bar");
        let entries = layout(&doc, cell());
        assert!(find_matches(&entries, "").is_empty());
    }

    #[test]
    fn status_suffix_search_input_forward() {
        let mode = InputMode::SearchInput {
            buffer: "foo".to_string(),
            direction: SearchDirection::Forward,
        };
        assert_eq!(status_suffix(&mode, None), "/foo_");
    }

    #[test]
    fn status_suffix_search_input_backward() {
        let mode = InputMode::SearchInput {
            buffer: "bar".to_string(),
            direction: SearchDirection::Backward,
        };
        assert_eq!(status_suffix(&mode, None), "?bar_");
    }

    #[test]
    fn status_suffix_normal_with_matches() {
        let search = Some(SearchState {
            query: "foo".to_string(),
            matches: Some(Matches { entries: vec![0, 5, 10], current: 1 }),
            direction: SearchDirection::Forward,
        });
        assert_eq!(status_suffix(&InputMode::Normal, search.as_ref()), "/foo [2/3]");
    }

    #[test]
    fn status_suffix_normal_no_matches() {
        let search = Some(SearchState {
            query: "xyz".to_string(),
            matches: None,
            direction: SearchDirection::Forward,
        });
        assert_eq!(status_suffix(&InputMode::Normal, search.as_ref()), "/xyz [No matches]");
    }

    #[test]
    fn status_suffix_backward_search_shows_question_mark() {
        let search = Some(SearchState {
            query: "foo".to_string(),
            matches: Some(Matches { entries: vec![3], current: 0 }),
            direction: SearchDirection::Backward,
        });
        assert_eq!(status_suffix(&InputMode::Normal, search.as_ref()), "?foo [1/1]");
        let none = Some(SearchState {
            query: "foo".to_string(),
            matches: None,
            direction: SearchDirection::Backward,
        });
        assert_eq!(status_suffix(&InputMode::Normal, none.as_ref()), "?foo [No matches]");
    }

    /// The entry a search for "x" jumps to in a document with it on lines 2, 5
    /// and 9.
    fn first_match(top_entry: usize, direction: SearchDirection) -> usize {
        let entries = layout(&text_doc("a\na\nx\na\na\nx\na\na\na\nx\na"), cell());
        Matches::find(&entries, "x", top_entry, direction).unwrap().entry()
    }

    #[test]
    fn forward_search_starts_at_top_line() {
        assert_eq!(first_match(0, SearchDirection::Forward), 2);
        assert_eq!(first_match(5, SearchDirection::Forward), 5);
        assert_eq!(first_match(6, SearchDirection::Forward), 9);
        // Nothing below: wrap to the first match.
        assert_eq!(first_match(10, SearchDirection::Forward), 2);
    }

    #[test]
    fn backward_search_starts_at_top_line() {
        assert_eq!(first_match(10, SearchDirection::Backward), 9);
        assert_eq!(first_match(6, SearchDirection::Backward), 5);
        // Nothing above: wrap to the last match.
        assert_eq!(first_match(1, SearchDirection::Backward), 9);
    }

    #[test]
    fn a_query_that_is_nowhere_has_no_matches() {
        let entries = layout(&text_doc("a\nb"), cell());
        assert_eq!(Matches::find(&entries, "x", 0, SearchDirection::Forward), None);
        assert_eq!(Matches::find(&entries, "", 0, SearchDirection::Forward), None);
    }

    #[test]
    fn step_follows_direction_and_wraps() {
        let stepped = |current, direction| {
            let mut matches = Matches { entries: vec![2, 5, 9], current };
            matches.step(direction);
            matches.entry()
        };
        assert_eq!(stepped(0, SearchDirection::Forward), 5);
        assert_eq!(stepped(2, SearchDirection::Forward), 2);
        assert_eq!(stepped(1, SearchDirection::Backward), 2);
        assert_eq!(stepped(0, SearchDirection::Backward), 9);
    }

    /// A pager of `lines` numbered lines on a 12-row screen, so a page is 10.
    fn pager_of(lines: usize) -> Pager {
        let text: Vec<String> = (0..lines).map(|i| format!("line {i}")).collect();
        Pager::new(text_doc(&text.join("\n")), &PagerOptions { term_width: 80, term_height: 12, cell: cell() })
    }

    fn press(pager: &mut Pager, code: KeyCode) -> KeyOutcome {
        pager.handle_key(code, KeyModifiers::NONE)
    }

    /// Open the prompt with `prompt`, type `query` and submit it.
    fn search_for(pager: &mut Pager, prompt: char, query: &str) {
        press(pager, KeyCode::Char(prompt));
        for c in query.chars() {
            press(pager, KeyCode::Char(c));
        }
        press(pager, KeyCode::Enter);
    }

    #[test]
    fn scrolling_keys_move_the_top_within_the_document() {
        let mut pager = pager_of(30);
        let mut top_after = |code, modifiers| {
            assert_eq!(pager.handle_key(code, modifiers), KeyOutcome::Redraw);
            pager.top_entry
        };
        assert_eq!(top_after(KeyCode::Up, KeyModifiers::NONE), 0);
        assert_eq!(top_after(KeyCode::Char('j'), KeyModifiers::NONE), 1);
        assert_eq!(top_after(KeyCode::PageDown, KeyModifiers::NONE), 11);
        assert_eq!(top_after(KeyCode::Char('d'), KeyModifiers::CONTROL), 16);
        assert_eq!(top_after(KeyCode::Char('b'), KeyModifiers::CONTROL), 11);
        assert_eq!(top_after(KeyCode::PageUp, KeyModifiers::NONE), 1);
        assert_eq!(top_after(KeyCode::Char('G'), KeyModifiers::SHIFT), 29);
        assert_eq!(top_after(KeyCode::Down, KeyModifiers::NONE), 29);
        assert_eq!(top_after(KeyCode::Home, KeyModifiers::NONE), 0);
    }

    #[test]
    fn keys_without_a_meaning_do_not_redraw() {
        let mut pager = pager_of(3);
        assert_eq!(press(&mut pager, KeyCode::Char('x')), KeyOutcome::Ignored);
        // There is no search to repeat.
        assert_eq!(press(&mut pager, KeyCode::Char('n')), KeyOutcome::Ignored);
    }

    #[test]
    fn escape_ends_the_search_and_then_quits() {
        let mut pager = pager_of(30);
        search_for(&mut pager, '/', "line 2");
        assert_eq!(pager.top_entry, 2);
        press(&mut pager, KeyCode::Char('n'));
        assert_eq!(pager.top_entry, 20);
        press(&mut pager, KeyCode::Char('N'));
        assert_eq!(pager.top_entry, 2);

        assert_eq!(press(&mut pager, KeyCode::Esc), KeyOutcome::Redraw);
        assert!(pager.search.is_none());
        assert_eq!(press(&mut pager, KeyCode::Esc), KeyOutcome::Quit);
        assert_eq!(pager.handle_key(KeyCode::Char('c'), KeyModifiers::CONTROL), KeyOutcome::Quit);
    }

    #[test]
    fn q_is_typed_into_the_search_prompt() {
        let mut pager = pager_of(3);
        press(&mut pager, KeyCode::Char('?'));
        assert_eq!(press(&mut pager, KeyCode::Char('q')), KeyOutcome::Redraw);
        assert_eq!(status_suffix(&pager.mode, None), "?q_");
    }

    #[test]
    fn a_new_layout_keeps_the_place_and_the_search() {
        let mut pager = pager_of(100);
        search_for(&mut pager, '/', "line 9");
        press(&mut pager, KeyCode::Char('n'));
        assert_eq!(pager.top_entry, 90);

        // The same width, a shorter document: the place is clamped, and the
        // second match no longer exists.
        let mut out = Vec::new();
        pager.replace_doc(text_doc("line 9\nend"), &mut out).unwrap();
        assert_eq!(pager.top_entry, 1);
        assert_eq!(pager.search.as_ref().unwrap().matches, Some(Matches { entries: vec![0], current: 0 }));
        // The terminal is told to forget the old document's images.
        assert_eq!(out, b"\x1b_Ga=d,d=A,q=2;\x1b\\");

        // Another width: the relative place is kept.
        pager.resize(40, 12, None);
        assert_eq!(pager.cell, cell());
        pager.replace_doc(text_doc("a\nb\nc\nd"), &mut out).unwrap();
        assert_eq!(pager.top_entry, 2);
        assert_eq!(pager.search.as_ref().unwrap().matches, None);
    }

    #[test]
    fn submitted_query_uses_buffer() {
        assert_eq!(submitted_query("foo", None), Some("foo".to_string()));
    }

    #[test]
    fn submitted_query_empty_repeats_previous() {
        let prev = Some(SearchState {
            query: "bar".to_string(),
            matches: None,
            direction: SearchDirection::Forward,
        });
        assert_eq!(submitted_query("", prev.as_ref()), Some("bar".to_string()));
        assert_eq!(submitted_query("", None), None);
    }

    #[test]
    fn backspace_removes_char_then_cancels_on_empty() {
        let mut pager = pager_of(3);
        press(&mut pager, KeyCode::Char('/'));
        press(&mut pager, KeyCode::Char('a'));
        press(&mut pager, KeyCode::Backspace);
        assert_eq!(status_suffix(&pager.mode, None), "/_");
        press(&mut pager, KeyCode::Backspace);
        assert_eq!(status_suffix(&pager.mode, None), "");
    }

    #[test]
    fn search_direction_reversed() {
        assert_eq!(SearchDirection::Forward.reversed(), SearchDirection::Backward);
        assert_eq!(SearchDirection::Backward.reversed(), SearchDirection::Forward);
    }

    #[test]
    fn status_suffix_normal_no_search() {
        assert_eq!(status_suffix(&InputMode::Normal, None), "");
    }
}
