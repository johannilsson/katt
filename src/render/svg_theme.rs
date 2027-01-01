//! Draws SVG files made by [Diagrams](https://markupartist.com/diagrams/) in
//! the terminal's colours.
//!
//! Such a file takes its colours from CSS variables, which resvg does not
//! resolve. The rules that use them are copied with the variables filled in.
//!
//! This is specific to Diagrams and relies on how it writes its styles. Both
//! projects have the same author, so a change there is followed here.

use crate::terminal::{Rgb, ThemeColors};

/// Opens the block of rules that use the colour variables.
const VARIABLE_RULES: &str = "@supports (fill:var(--ink)){";

/// `svg` with its colours replaced by the terminal's. An SVG not made by
/// Diagrams is returned as it is.
pub fn apply(svg: Vec<u8>, colors: &ThemeColors) -> Vec<u8> {
    match std::str::from_utf8(&svg).ok().and_then(|text| themed(text, colors)) {
        Some(themed) => themed.into_bytes(),
        None => svg,
    }
}

fn themed(svg: &str, colors: &ThemeColors) -> Option<String> {
    if !svg.contains("var(--diagrams-ink,") {
        return None;
    }
    let start = svg.find(VARIABLE_RULES)? + VARIABLE_RULES.len();
    let end = start + svg[start..].find("\n}")?;
    let ink = colors.foreground;
    let mut rules = svg[start..end].to_string();
    for (name, color) in [
        ("ink", ink),
        ("bg", colors.background),
        ("accent", colors.blue),
        ("good", colors.green),
        ("bad", colors.red),
        ("warn", colors.yellow),
    ] {
        rules = rules
            .replace(&format!("var(--{name})"), &hex(color))
            .replace(&format!("var(--{name}-text)"), &hex(text_color(color, ink)));
    }
    // After the file's own rules, so these win.
    let style_end = end + svg[end..].find("</style>")?;
    Some(format!("{}{rules}\n{}", &svg[..style_end], &svg[style_end..]))
}

/// The colour of text in a tone: Diagrams mixes 55% of the tone with the ink,
/// so that it stays legible.
fn text_color(tone: Rgb, ink: Rgb) -> Rgb {
    let mix = |tone: u8, ink: u8| (f32::from(tone) * 0.55 + f32::from(ink) * 0.45).round() as u8;
    Rgb { r: mix(tone.r, ink.r), g: mix(tone.g, ink.g), b: mix(tone.b, ink.b) }
}

fn hex(Rgb { r, g, b }: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: ThemeColors = ThemeColors {
        foreground: Rgb { r: 200, g: 200, b: 200 },
        background: Rgb { r: 1, g: 2, b: 3 },
        red: Rgb { r: 255, g: 0, b: 0 },
        green: Rgb { r: 0, g: 255, b: 0 },
        yellow: Rgb { r: 255, g: 255, b: 0 },
        blue: Rgb { r: 0, g: 0, b: 255 },
    };

    /// The shape of what `diagrams render` writes, cut down.
    const DIAGRAM: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" class="d" width="10" height="10">
<style>
.d{--ink:var(--diagrams-ink,#16191d);--accent:var(--diagrams-accent,#0a5cff);}
.d .box{fill:#0a5cff}
@supports (fill:var(--ink)){
.d .box{fill:var(--accent)}
.d .lbl{fill:var(--accent-text)}
.d .ko{fill:var(--bg)}
}
</style>
<rect class="box" width="10" height="10"/>
</svg>"#;

    fn apply_to(svg: &str) -> String {
        String::from_utf8(apply(svg.as_bytes().to_vec(), &COLORS)).expect("apply keeps UTF-8")
    }

    #[test]
    fn a_diagram_gets_rules_with_the_terminal_colors_last() {
        let themed = apply_to(DIAGRAM);
        assert!(
            themed.contains("\n.d .box{fill:#0000ff}\n.d .lbl{fill:#5a5ae6}\n.d .ko{fill:#010203}\n</style>"),
            "{themed}"
        );
    }

    #[test]
    fn resvg_draws_a_diagram_in_the_terminal_colors() {
        let drawn = |svg: &[u8]| {
            let img = crate::render::images::rasterize_svg(svg, 1.0).expect("valid SVG");
            img.to_rgba8().get_pixel(5, 5).0
        };
        assert_eq!(drawn(DIAGRAM.as_bytes()), [0x0a, 0x5c, 0xff, 255]);
        assert_eq!(drawn(apply_to(DIAGRAM).as_bytes()), [0, 0, 255, 255]);
    }

    #[test]
    fn another_svg_is_left_alone() {
        let svg = "<svg><style>.a{fill:var(--ink)}</style></svg>";
        assert_eq!(apply_to(svg), svg);
    }

    #[test]
    fn bytes_that_are_not_text_are_left_alone() {
        assert_eq!(apply(vec![0xff, 0x00], &COLORS), vec![0xff, 0x00]);
    }
}
