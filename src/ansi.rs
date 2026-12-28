//! Terminal escape sequences: styling text with them, and reading past them.

use std::fmt::Display;
use std::iter::Peekable;
use std::str::Chars;
use unicode_width::UnicodeWidthChar;

/// Switches every style off.
pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[2m";
pub const ITALIC: &str = "\x1b[3m";
pub const REVERSE: &str = "\x1b[7m";

/// `text` in `style`, one or more SGR sequences, with a reset after it.
pub fn styled(style: &str, text: impl Display) -> String {
    format!("{style}{text}{RESET}")
}

/// Whether `c` ends a CSI sequence (`ESC [ … c`).
pub fn ends_csi(c: char) -> bool {
    ('\x40'..='\x7e').contains(&c)
}

/// Skip the rest of a CSI sequence, after its `ESC [`.
fn skip_csi(chars: &mut Peekable<Chars>) {
    chars.by_ref().find(|&c| ends_csi(c));
}

/// Skip the rest of a sequence that holds a string (OSC, APC, …), after its
/// introducer: up to a BEL or a String Terminator (`ESC \`).
fn skip_string(chars: &mut Peekable<Chars>) {
    if chars.by_ref().find(|c| matches!(c, '\x07' | '\x1b')) == Some('\x1b') {
        chars.next_if_eq(&'\\');
    }
}

/// `s` without its escape sequences.
pub fn strip(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => skip_csi(&mut chars),
            // APC, OSC, PM and DCS.
            Some('_' | ']' | '^' | 'P') => skip_string(&mut chars),
            _ => {}
        }
    }
    out
}

/// Columns `c` takes in the terminal: two for wide CJK characters, none for
/// control characters.
pub fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// Estimate the columns `s` takes, ignoring CSI sequences and OSC sequences
/// such as OSC 8 hyperlinks.
///
/// Other sequences count as text. That makes a Kitty image (APC) look very
/// wide, so word wrapping puts it on a line of its own.
pub fn visible_len(s: &str) -> usize {
    let mut len = 0;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            len += char_width(c);
            continue;
        }
        match chars.next() {
            Some('[') => skip_csi(&mut chars),
            Some(']') => skip_string(&mut chars),
            _ => {}
        }
    }
    len
}

/// Ends an OSC 8 hyperlink.
const LINK_END: &str = "\x1b]8;;\x1b\\";

/// Byte length of the escape sequence at the start of `s`, which starts with
/// ESC: a CSI, a string sequence (OSC, APC, PM, DCS) up to its terminator, or
/// an escape and one character. A sequence cut off takes the rest of `s`.
fn escape_len(s: &str) -> usize {
    let rest = &s[1..];
    match rest.chars().next() {
        Some('[') => rest[1..].find(ends_csi).map_or(s.len(), |end| 1 + 1 + end + 1),
        Some('_' | ']' | '^' | 'P') => match rest[1..].find(['\x07', '\x1b']) {
            Some(end) if rest[1 + end..].starts_with('\x07') => 1 + 1 + end + 1,
            Some(end) if rest[1 + end..].starts_with("\x1b\\") => 1 + 1 + end + 2,
            Some(end) => 1 + 1 + end,
            None => s.len(),
        },
        Some(c) => 1 + c.len_utf8(),
        None => 1,
    }
}

/// Whether the SGR code `off` switches off what the code `on` switched on.
fn switches_off(off: u16, on: u16) -> bool {
    match off {
        22 => matches!(on, 1 | 2),
        23..=29 => on == off - 20,
        39 => matches!(on, 30..=38 | 90..=97),
        49 => matches!(on, 40..=48 | 100..=107),
        _ => false,
    }
}

/// The codes of the SGR sequence `seq` (`ESC [ params m`); an empty
/// parameter means 0. `None` if one is not a plain number.
fn sgr_codes(seq: &str) -> Option<Vec<u16>> {
    seq[2..seq.len() - 1].split(';').map(|p| if p.is_empty() { Some(0) } else { p.parse().ok() }).collect()
}

/// The one attribute that the SGR sequence `seq` sets, if it sets just one:
/// a single code, or a 38/48 colour with its arguments.
fn sgr_attribute(seq: &str) -> Option<u16> {
    let codes = sgr_codes(seq)?;
    (codes.len() == 1 || matches!(codes[0], 38 | 48)).then_some(codes[0])
}

/// The styles and the hyperlink in effect at some point in a text.
#[derive(Default)]
struct OpenStyles<'a> {
    /// SGR sequences since the last reset; playing them again restores the style.
    sgr: Vec<&'a str>,
    /// The OSC 8 sequence that opened the current hyperlink.
    link: Option<&'a str>,
}

impl<'a> OpenStyles<'a> {
    fn is_empty(&self) -> bool {
        self.sgr.is_empty() && self.link.is_none()
    }

    /// Take account of the SGR sequence `seq` (`ESC [ params m`).
    fn apply_sgr(&mut self, seq: &'a str) {
        let Some(codes) = sgr_codes(seq) else {
            // Codes it can't read (such as `4:3`) are played again as they are.
            self.sgr.push(seq);
            return;
        };
        if codes.iter().all(|&c| c == 0) {
            self.sgr.clear();
            return;
        }
        if let [off @ (22..=29 | 39 | 49)] = codes[..] {
            self.sgr.retain(|on| !sgr_attribute(on).is_some_and(|on| switches_off(off, on)));
            // What it switches off may sit inside a sequence of several codes.
            if self.sgr.iter().any(|on| sgr_attribute(on).is_none()) {
                self.sgr.push(seq);
            }
            return;
        }
        self.sgr.push(seq);
    }

    /// Take account of the OSC 8 sequence `seq`: an empty target ends the link.
    fn apply_link(&mut self, seq: &'a str) {
        let body = seq.strip_suffix("\x1b\\").or_else(|| seq.strip_suffix('\x07')).unwrap_or(seq);
        // `ESC ] 8 ; params ; target`; a sequence without a target opens no link.
        let target = body.splitn(3, ';').nth(2).unwrap_or("");
        self.link = if target.is_empty() { None } else { Some(seq) };
    }

    /// What ends these styles before a line break.
    fn close(&self) -> String {
        let mut out = String::new();
        if self.link.is_some() {
            out.push_str(LINK_END);
        }
        if !self.sgr.is_empty() {
            out.push_str(RESET);
        }
        out
    }

    /// What starts these styles again on the next line.
    fn reopen(&self) -> String {
        let mut out = self.sgr.concat();
        out.extend(self.link);
        out
    }
}

/// `s` with each line styled on its own: styles and hyperlinks open at a line
/// break are ended before it and started again after the next line's indent.
///
/// Line-based consumers such as the pagers draw each line by itself, so a
/// style opened on one line would otherwise be lost on the lines after it.
pub fn style_lines_separately(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut open = OpenStyles::default();
    // Styles open at a line break wait for the next line's first non-space.
    let mut reopen_pending = false;
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '\n' {
            if !reopen_pending && !open.is_empty() {
                out.push_str(&open.close());
                reopen_pending = true;
            }
            out.push('\n');
            rest = &rest[1..];
            continue;
        }
        if c == ' ' {
            out.push(' ');
            rest = &rest[1..];
            continue;
        }
        if reopen_pending {
            out.push_str(&open.reopen());
            reopen_pending = false;
        }
        let len = if c == '\x1b' { escape_len(rest) } else { c.len_utf8() };
        let (piece, after) = rest.split_at(len);
        if piece.starts_with("\x1b[") && piece.ends_with('m') {
            open.apply_sgr(piece);
        } else if piece.starts_with("\x1b]8;") {
            open.apply_link(piece);
        }
        out.push_str(piece);
        rest = after;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_text_ends_with_a_reset() {
        assert_eq!(styled(DIM, "x"), "\x1b[2mx\x1b[0m");
        assert_eq!(styled("", 3), "3\x1b[0m");
    }

    #[test]
    fn strip_removes_csi_sequences() {
        assert_eq!(strip("\x1b[1mhello\x1b[0m"), "hello");
        assert_eq!(strip("\x1b[38;5;200mcolor\x1b[0m"), "color");
        assert_eq!(strip("plain"), "plain");
    }

    #[test]
    fn strip_removes_string_sequences_up_to_either_terminator() {
        assert_eq!(strip("text\x1b_Ga=t;\x1b\\more"), "textmore");
        assert_eq!(strip("a\x1b]0;title\x07b"), "ab");
        // Cut off inside a sequence.
        assert_eq!(strip("a\x1b]0;title"), "a");
        assert_eq!(strip("a\x1b"), "a");
    }

    #[test]
    fn visible_len_counts_columns_not_escapes() {
        assert_eq!(visible_len("\x1b[1m世界\x1b[0m!"), 5);
        assert_eq!(visible_len("\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\"), 4);
        assert_eq!(visible_len("\x1b_Gm=0;abcd\x1b\\"), "Gm=0;abcd".len());
    }
    #[test]
    fn style_open_at_a_line_break_is_ended_and_started_again() {
        assert_eq!(
            style_lines_separately("\x1b[1mbold\nstill\x1b[22m after"),
            "\x1b[1mbold\x1b[0m\n\x1b[1mstill\x1b[22m after"
        );
    }

    #[test]
    fn styles_start_again_after_the_indent() {
        assert_eq!(style_lines_separately("\x1b[3ma\n  b\x1b[23m"), "\x1b[3ma\x1b[0m\n  \x1b[3mb\x1b[23m");
    }

    #[test]
    fn hyperlink_open_at_a_line_break_is_ended_and_started_again() {
        let open = "\x1b]8;;http://x\x1b\\";
        assert_eq!(
            style_lines_separately(&format!("{open}two\nwords{LINK_END} end")),
            format!("{open}two{LINK_END}\n{open}words{LINK_END} end")
        );
    }

    #[test]
    fn closed_styles_are_not_started_again() {
        let text = "\x1b[1mbold\x1b[22m and \x1b[2mdim\x1b[0m\nnext";
        assert_eq!(style_lines_separately(text), text);
        // Nested: only the style still open carries over.
        assert_eq!(
            style_lines_separately("\x1b[1ma \x1b[3mb\x1b[23m\nc\x1b[22m"),
            "\x1b[1ma \x1b[3mb\x1b[23m\x1b[0m\n\x1b[1mc\x1b[22m"
        );
    }

    #[test]
    fn switching_off_part_of_a_combined_sequence_is_kept() {
        assert_eq!(
            style_lines_separately("\x1b[1;34mx\x1b[22m\ny"),
            "\x1b[1;34mx\x1b[22m\x1b[0m\n\x1b[1;34m\x1b[22my"
        );
    }

    #[test]
    fn blank_lines_inside_a_style_stay_blank() {
        assert_eq!(style_lines_separately("\x1b[2ma\n\nb\x1b[0m"), "\x1b[2ma\x1b[0m\n\n\x1b[2mb\x1b[0m");
    }

    #[test]
    fn other_sequences_pass_through() {
        let image = "\x1b_Ga=T,m=0;AAAA\x1b\\\n\x1b]1337;File=inline=1:AA\x07\nx";
        assert_eq!(style_lines_separately(image), image);
        assert_eq!(style_lines_separately("cut \x1b[1"), "cut \x1b[1");
        // Unreadable codes are played again as they are.
        assert_eq!(style_lines_separately("\x1b[4:3mx\ny"), "\x1b[4:3mx\x1b[0m\n\x1b[4:3my");
    }
}
