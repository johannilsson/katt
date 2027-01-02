use crate::ansi;

/// `label` as an OSC 8 hyperlink to `url`.
fn hyperlink(url: &str, label: &str) -> String {
    format!("\x1b]8;;{}\x1b\\{label}\x1b]8;;\x1b\\", encode_whitespace(url))
}

/// Percent-encode whitespace, which a URL may not contain. Word wrapping would
/// also break the line there, inside the escape sequence.
fn encode_whitespace(url: &str) -> String {
    let mut encoded = String::with_capacity(url.len());
    for c in url.chars() {
        if c.is_whitespace() {
            for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        } else {
            encoded.push(c);
        }
    }
    encoded
}

/// Wrap text in an OSC 8 hyperlink escape sequence.
/// This makes links clickable in terminals that support OSC 8
/// (iTerm2, Kitty, WezTerm, GNOME Terminal, etc.)
pub fn osc8_link(url: &str, label: &str) -> String {
    format!("{}{}", hyperlink(url, label), ansi::styled(ansi::DIM, url_note(url)))
}

/// The " (→ url)" note shown after a link's text, so the destination can be
/// read where the link can't be clicked.
pub fn url_note(url: &str) -> String {
    format!(" (→ {url})")
}

/// Whether a link's destination should be shown after its text: not when the
/// visible text already is the URL (autolinks such as `<https://x.com>` or
/// `<me@x.com>`, or bare `www.x.com`, which only gains an `http://`), where
/// repeating it would only add noise, nor when there is no destination
/// (`[text]()`).
pub fn shows_url(url: &str, plain_label: &str) -> bool {
    let same = plain_label == url
        || url.strip_prefix("mailto:") == Some(plain_label)
        || (plain_label.starts_with("www.") && url.strip_prefix("http://") == Some(plain_label));
    !url.is_empty() && !same
}

/// `label` as a clickable link to `url`, without the "(→ url)" suffix, for
/// text that stays plain, such as a heading. Without a destination
/// (`[text]()`) it is just `label`.
pub fn osc8_label(url: &str, label: &str) -> String {
    if url.is_empty() {
        label.to_string()
    } else {
        hyperlink(url, label)
    }
}

/// Like [`osc8_link`], but omits the "(→ url)" suffix when [`shows_url`] says
/// it would add nothing.
pub fn osc8_link_for(url: &str, label: &str, plain_label: &str) -> String {
    if shows_url(url, plain_label) { osc8_link(url, label) } else { osc8_label(url, label) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_shown_when_label_differs() {
        let s = osc8_link_for("http://a", "x", "x");
        assert!(s.contains("(→ http://a)"));
    }

    #[test]
    fn suffix_omitted_when_label_is_url() {
        let s = osc8_link_for("http://a", "http://a", "http://a");
        assert!(!s.contains('→'));
        assert!(s.contains("\x1b]8;;http://a\x1b\\http://a\x1b]8;;\x1b\\"));
    }

    #[test]
    fn empty_url_renders_label_only() {
        assert_eq!(osc8_link_for("", "text", "text"), "text");
    }

    #[test]
    fn whitespace_is_encoded_in_the_target_but_not_in_the_text() {
        let s = osc8_link_for("http://a/b c\u{3000}d", "x", "x");
        assert!(s.starts_with("\x1b]8;;http://a/b%20c%E3%80%80d\x1b\\x"), "{s:?}");
        assert!(s.contains("(→ http://a/b c\u{3000}d)"), "{s:?}");
    }

    #[test]
    fn suffix_omitted_for_www_autolink() {
        let s = osc8_link_for("http://www.x.com/a", "www.x.com/a", "www.x.com/a");
        assert!(!s.contains('→'), "{s:?}");
        assert!(s.contains("\x1b]8;;http://www.x.com/a\x1b\\www.x.com/a\x1b]8;;\x1b\\"), "{s:?}");
    }

    #[test]
    fn suffix_shown_when_only_the_scheme_differs_from_a_non_www_label() {
        // Only `www.` text gets an implied scheme; other text that matches the
        // URL minus its scheme still shows where it goes.
        let s = osc8_link_for("http://x.com", "x.com", "x.com");
        assert!(s.contains("(→ http://x.com)"), "{s:?}");
    }

    #[test]
    fn label_link_has_no_suffix() {
        assert_eq!(osc8_label("http://a", "x"), "\x1b]8;;http://a\x1b\\x\x1b]8;;\x1b\\");
        assert_eq!(osc8_label("", "x"), "x");
    }

    #[test]
    fn suffix_omitted_for_mailto_autolink() {
        let s = osc8_link_for("mailto:me@x.com", "me@x.com", "me@x.com");
        assert!(!s.contains('→'));
    }
}
