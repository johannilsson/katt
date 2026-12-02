use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use syntect::util::as_24_bit_terminal_escaped;

thread_local! {
    static SYNTAX_SET: SyntaxSet = SyntaxSet::load_defaults_newlines();
    static THEME_SET: ThemeSet = ThemeSet::load_defaults();
}

/// Names of the built-in syntax highlighting themes, sorted alphabetically.
pub fn theme_names() -> Vec<String> {
    THEME_SET.with(|ts| {
        let mut names: Vec<String> = ts.themes.keys().cloned().collect();
        names.sort();
        names
    })
}

/// Validate a `--theme` value, returning an error that lists the available
/// themes when the name is unknown (instead of silently using the default).
pub fn parse_theme(name: &str) -> Result<String, String> {
    let names = theme_names();
    if names.iter().any(|n| n == name) {
        Ok(name.to_string())
    } else {
        Err(format!("unknown theme '{name}'; available themes: {}", names.join(", ")))
    }
}

/// Syntax-highlight `code` for the given language using ANSI 24-bit color.
/// Falls back to plain text if the language is unknown.
pub fn highlight_code(code: &str, lang: &str, theme_name: &str) -> String {
    SYNTAX_SET.with(|ss| {
        THEME_SET.with(|ts| {
            let syntax = if lang.is_empty() {
                ss.find_syntax_plain_text()
            } else {
                ss.find_syntax_by_token(lang)
                    .unwrap_or_else(|| ss.find_syntax_plain_text())
            };

            let theme = ts
                .themes
                .get(theme_name)
                .or_else(|| ts.themes.get("base16-ocean.dark"))
                .or_else(|| ts.themes.values().next())
                .expect("no themes loaded");

            let mut highlighter = HighlightLines::new(syntax, theme);
            let mut output = String::new();

            for line in syntect::util::LinesWithEndings::from(code) {
                match highlighter.highlight_line(line, ss) {
                    Ok(ranges) => {
                        output.push_str(&as_24_bit_terminal_escaped(&ranges, false));
                    }
                    Err(_) => {
                        output.push_str(line);
                    }
                }
            }

            // Reset ANSI at end
            output.push_str("\x1b[0m");
            output
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_names_include_default_and_are_sorted() {
        let names = theme_names();
        assert!(names.iter().any(|n| n == "base16-ocean.dark"));
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }

    #[test]
    fn parse_theme_accepts_known_theme() {
        assert_eq!(parse_theme("base16-ocean.dark").unwrap(), "base16-ocean.dark");
        assert_eq!(parse_theme("InspiredGitHub").unwrap(), "InspiredGitHub");
    }

    #[test]
    fn parse_theme_rejects_unknown_theme_and_lists_options() {
        for bad in ["", "nope", "Base16-Ocean.Dark", "base16-ocean"] {
            let err = parse_theme(bad).unwrap_err();
            assert!(err.contains(&format!("'{bad}'")), "{err}");
            assert!(err.contains("base16-ocean.dark"), "{err}");
        }
    }
}
