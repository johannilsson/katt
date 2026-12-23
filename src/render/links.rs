use crate::ansi;

/// `label` as an OSC 8 hyperlink to `url`.
fn hyperlink(url: &str, label: &str) -> String {
    format!("\x1b]8;;{url}\x1b\\{label}\x1b]8;;\x1b\\")
}

/// Wrap text in an OSC 8 hyperlink escape sequence.
/// This makes links clickable in terminals that support OSC 8
/// (iTerm2, Kitty, WezTerm, GNOME Terminal, etc.)
pub fn osc8_link(url: &str, label: &str) -> String {
    format!("{}{}", hyperlink(url, label), ansi::styled(ansi::DIM, format!(" (→ {url})")))
}

/// Like [`osc8_link`], but omits the "(→ url)" suffix when the visible link
/// text already is the URL (autolinks such as `<https://x.com>` or
/// `<me@x.com>`), where repeating it would only add noise.
pub fn osc8_link_for(url: &str, label: &str, plain_label: &str) -> String {
    // A link with no destination (`[text]()`) has nothing to open or show.
    if url.is_empty() {
        return label.to_string();
    }
    let same = plain_label == url || url.strip_prefix("mailto:") == Some(plain_label);
    if same {
        hyperlink(url, label)
    } else {
        osc8_link(url, label)
    }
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
    fn suffix_omitted_for_mailto_autolink() {
        let s = osc8_link_for("mailto:me@x.com", "me@x.com", "me@x.com");
        assert!(!s.contains('→'));
    }
}
