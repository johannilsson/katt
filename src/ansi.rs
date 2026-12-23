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
/// The terminal's own text colour, what coloured spans go back to by default.
pub const DEFAULT_FG: &str = "\x1b[39m";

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
}
