//! SVG files shown directly (`katt *.svg`), and the CSS katt resolves itself
//! because resvg doesn't support it.

use anyhow::Result;
use image::{DynamicImage, Rgba, RgbaImage};
use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use crate::render::images::{parse_svg, rasterize_tree, render_dynamic_image};
use crate::render::Config;
use crate::terminal::Background;

/// CSS pixels shown per terminal column. A cell is about 8 px wide at normal
/// text sizes, so an SVG takes the space it would next to 16 px text.
const CSS_PX_PER_COL: f32 = 8.0;

/// Pixels rasterized per CSS pixel, so SVGs stay sharp on HiDPI terminals.
const SCALE: f32 = 3.0;

/// SVGs whose longer side is under this many CSS pixels are enlarged to it;
/// an icon would otherwise be two or three columns wide.
const MIN_SIDE: f32 = 128.0;

/// Limits for the rasterized image. Kitty refuses images over 10000 px on a
/// side, and the area limit keeps one image under 64 MiB.
const MAX_SIDE: f32 = 10_000.0;
const MAX_AREA: f32 = 4096.0 * 4096.0;

/// A rasterized SVG file and the columns it is shown at.
pub struct SvgImage {
    image: DynamicImage,
    cols: u16,
}

/// Outcome of rasterizing an SVG file: the image, or an error message.
pub type SvgResult = std::result::Result<Rc<SvgImage>, String>;

/// Render an SVG file's content, or the reason it can't be rendered.
pub fn render_svg_file(name: &str, content: &str, config: &Config) -> String {
    if !config.images {
        return note(&format!("image: {name}"));
    }
    let result = config.diagram_cache.svgs.get_or_insert_with((content.to_string(), config.width), || {
        rasterize(content, config.background, config.width).map(Rc::new).map_err(|e| format!("{e:#}"))
    });
    result
        .and_then(|svg| {
            render_dynamic_image(&svg.image, config, Some(svg.cols))
                .map_err(|e| format!("{e:#}"))
        })
        .unwrap_or_else(|e| note(&format!("SVG not rendered: {e}")))
}

fn note(text: &str) -> String {
    format!("\x1b[2m[{}]\x1b[0m\n\n", super::markdown::sanitize_control_chars(text))
}

fn rasterize(content: &str, background: Background, max_cols: u16) -> Result<SvgImage> {
    let tree = parse_svg(adapt_css(content, background).as_bytes(), background)?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let (cols, scale) = layout(w, h, max_cols);
    let mut image = rasterize_tree(&tree, scale)?.into_rgba8();
    if !follows_background(content) && blends_in(&image, background) {
        add_backing(&mut image, background);
    }
    Ok(SvgImage { image: DynamicImage::ImageRgba8(image), cols })
}

/// Columns to show a `w`×`h` CSS pixel SVG at, and the scale to rasterize it
/// at. One wider than `max_cols` is rasterized smaller, as the pixels lost when
/// the terminal scales it down would only slow things down.
fn layout(w: f32, h: f32, max_cols: u16) -> (u16, f32) {
    let enlarge = (MIN_SIDE / w.max(h)).max(1.0);
    let cols = (w * enlarge / CSS_PX_PER_COL).ceil().clamp(1.0, max_cols.max(1) as f32) as u16;
    let scale = (SCALE * enlarge)
        .min(SCALE * CSS_PX_PER_COL * max_cols.max(1) as f32 / w)
        .min(MAX_SIDE / w.max(h))
        .min((MAX_AREA / (w * h)).sqrt());
    (cols, scale)
}

/// Whether an SVG picks its own colours for light and dark backgrounds.
fn follows_background(svg: &str) -> bool {
    let svg = svg.to_ascii_lowercase();
    svg.contains("prefers-color-scheme") || svg.contains("currentcolor")
}

/// Whether much of what is drawn directly on the terminal background is too
/// close to it to be seen, e.g. a black icon on a dark terminal.
///
/// Looks only at the outlines (opaque pixels next to a transparent one): what
/// is inside a filled shape is seen against that shape.
fn blends_in(image: &RgbaImage, background: Background) -> bool {
    let (w, h) = image.dimensions();
    let clear = |x: u32, y: u32| image.get_pixel(x, y)[3] < 128;
    let (mut outline, mut hidden) = (0u64, 0u64);
    for (x, y, px) in image.enumerate_pixels() {
        if px[3] < 128 {
            continue;
        }
        let on_outline = (x > 0 && clear(x - 1, y))
            || (x + 1 < w && clear(x + 1, y))
            || (y > 0 && clear(x, y - 1))
            || (y + 1 < h && clear(x, y + 1));
        if !on_outline {
            continue;
        }
        outline += 1;
        let luma = (299 * px[0] as u32 + 587 * px[1] as u32 + 114 * px[2] as u32) / 1000;
        hidden += match background {
            Background::Dark => luma < 60,
            Background::Light => luma > 215,
        } as u64;
    }
    hidden * 4 > outline
}

/// Fill the transparent parts with a colour that contrasts with the terminal.
fn add_backing(image: &mut RgbaImage, background: Background) {
    let backing = match background {
        Background::Dark => Rgba([255, 255, 255, 255]),
        Background::Light => Rgba([30, 30, 30, 255]),
    };
    for px in image.pixels_mut() {
        let mut under = backing;
        image::Pixel::blend(&mut under, px);
        *px = under;
    }
}

/// The text and page colours an SVG that follows its surroundings gets: what
/// `currentColor` / `CanvasText` and `Canvas` stand for.
pub fn surrounding_colors(background: Background) -> (&'static str, &'static str) {
    match background {
        Background::Dark => ("#e6e6e6", "#1e1e1e"),
        Background::Light => ("#1e1e1e", "#ffffff"),
    }
}

/// Whether the root element has a `color` attribute.
pub fn has_color_attribute(svg: &[u8]) -> bool {
    let svg = String::from_utf8_lossy(svg);
    svg.split_once("<svg")
        .and_then(|(_, rest)| rest.split_once('>'))
        .is_some_and(|(tag, _)| tag.split_whitespace().any(|attr| attr.starts_with("color=")))
}

/// Resolve the CSS that resvg doesn't support and SVGs with a light and a dark
/// look rely on: `@media (prefers-color-scheme: ..)`, by the terminal
/// background, and `var(--x)`, for variables set on the root element. resvg
/// skips both, which leaves shapes black or missing.
pub fn adapt_css(svg: &str, background: Background) -> Cow<'_, str> {
    if !svg.contains("var(") && !svg.contains("prefers-color-scheme") {
        return Cow::Borrowed(svg);
    }
    let mut vars = HashMap::new();
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some((before, css, after)) = split_style(rest) {
        let css = resolve_media(&strip_comments(css), background);
        collect_vars(&css, &mut vars);
        out.push_str(before);
        out.push_str(&css);
        rest = after;
    }
    out.push_str(rest);
    Cow::Owned(substitute_vars(&out, &vars, background, 0))
}

/// Split at the first `<style>` element: up to and including its start tag,
/// its content, and the rest from its end tag.
fn split_style(svg: &str) -> Option<(&str, &str, &str)> {
    let start = svg.find("<style")?;
    let open = start + svg[start..].find('>')? + 1;
    let close = open + svg[open..].find("</style")?;
    Some((&svg[..open], &svg[open..close], &svg[close..]))
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start..].find("*/").map_or("", |end| &rest[start + end + 2..]);
    }
    out + rest
}

/// Split at the first `{..}` block: what precedes it, its content, and the
/// rest. Nested blocks are part of the content.
fn split_block(css: &str) -> Option<(&str, &str, &str)> {
    let open = css.find('{')?;
    let mut depth = 0;
    for (i, c) in css[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            let close = open + i;
            return Some((&css[..open], &css[open + 1..close], &css[close + 1..]));
        }
    }
    None
}

/// Replace `prefers-color-scheme` media blocks with their rules if they match
/// the background, and drop them if not. Everything else is kept as it is.
fn resolve_media(css: &str, background: Background) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some((prelude, body, after)) = split_block(rest) {
        let query: String = prelude.to_ascii_lowercase().split_whitespace().collect();
        // Statements such as `@import ..;` can stand before the block's own rule.
        let rule = query.rsplit(';').next().unwrap_or_default();
        let wanted = match rule {
            q if !q.contains("@media") || q.contains("@medianot") => None,
            q if q.contains("prefers-color-scheme:dark") => Some(Background::Dark),
            q if q.contains("prefers-color-scheme:light") => Some(Background::Light),
            _ => None,
        };
        match wanted {
            Some(wanted) => {
                out.push_str(&prelude[..prelude.rfind('@').unwrap_or(0)]);
                if wanted == background {
                    out.push_str(body);
                }
            }
            None => out.push_str(&rest[..rest.len() - after.len()]),
        }
        rest = after;
    }
    out + rest
}

/// Add the custom properties set on the root element to `vars`; later ones win.
fn collect_vars(css: &str, vars: &mut HashMap<String, String>) {
    let mut rest = css;
    while let Some((prelude, body, after)) = split_block(rest) {
        let selectors = prelude.rsplit([';', '[']).next().unwrap_or_default();
        if selectors.split(',').any(|s| matches!(s.trim(), "svg" | ":root" | "*")) {
            for declaration in body.split(';') {
                if let Some((name, value)) = declaration.split_once(':') {
                    if name.trim().starts_with("--") {
                        vars.insert(name.trim().to_string(), value.trim().to_string());
                    }
                }
            }
        }
        rest = after;
    }
}

/// Replace every `var(--name)` and `var(--name, fallback)` whose value is
/// known. Values can use variables themselves; `depth` stops cycles.
fn substitute_vars(
    text: &str,
    vars: &HashMap<String, String>,
    background: Background,
    depth: usize,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("var(") {
        out.push_str(&rest[..start]);
        let args = &rest[start + 4..];
        let Some(end) = closing_paren(args) else {
            rest = &rest[start..];
            break;
        };
        let (name, fallback) = match args[..end].split_once(',') {
            Some((name, fallback)) => (name.trim(), Some(fallback.trim())),
            None => (args[..end].trim(), None),
        };
        let (ink, page) = surrounding_colors(background);
        match vars.get(name).map(String::as_str).or(fallback) {
            Some(value) if value.eq_ignore_ascii_case("canvas") => out.push_str(page),
            Some(value) if value.eq_ignore_ascii_case("canvastext") => out.push_str(ink),
            Some(value) if depth < 8 => {
                out.push_str(&substitute_vars(value, vars, background, depth + 1))
            }
            _ => out.push_str(&rest[start..start + 4 + end + 1]),
        }
        rest = &args[end + 1..];
    }
    out + rest
}

/// Position of the `)` that closes an already opened parenthesis.
fn closing_paren(s: &str) -> Option<usize> {
    let mut depth = 1;
    s.char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(i)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::KittyImageStore;
    use std::cell::RefCell;

    fn svg(w: u32, h: u32, body: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">{body}</svg>"#)
    }

    /// Colour at the centre of `content` rasterized for `background`.
    fn centre(content: &str, background: Background) -> [u8; 4] {
        let image = rasterize(content, background, 200).unwrap().image.to_rgba8();
        image.get_pixel(image.width() / 2, image.height() / 2).0
    }

    #[test]
    fn layout_uses_css_size() {
        assert_eq!(layout(640.0, 480.0, 200), (80, 3.0));
    }

    #[test]
    fn layout_enlarges_icons() {
        let (cols, scale) = layout(16.0, 16.0, 200);
        assert_eq!(cols, 16);
        assert_eq!(scale, 24.0);
        // Only until the longer side is large enough.
        assert_eq!(layout(2.0, 256.0, 200), (1, 3.0));
    }

    #[test]
    fn layout_rasterizes_for_the_width_shown() {
        // 1600 px is 200 columns; at 100 columns half the pixels are enough.
        assert_eq!(layout(1600.0, 400.0, 200), (200, 3.0));
        assert_eq!(layout(1600.0, 400.0, 100), (100, 1.5));
    }

    #[test]
    fn layout_limits_pixels_but_not_columns() {
        for (w, h) in [(1200.0, 6000.0), (1.0e6, 10.0), (1.0e6, 1.0e6)] {
            let (_, scale) = layout(w, h, 200);
            assert!(w.max(h) * scale <= MAX_SIDE * 1.001, "{w}x{h}");
            assert!(w * h * scale * scale <= MAX_AREA * 1.001, "{w}x{h}");
        }
        assert_eq!(layout(1200.0, 6000.0, 200).0, 150);
    }

    #[test]
    fn svg_is_clamped_to_the_terminal_width() {
        let store = Rc::new(RefCell::new(KittyImageStore::new()));
        let mut config = Config::for_tests(60);
        config.images = true;
        config.kitty_store = Some(Rc::clone(&store));
        render_svg_file("a.svg", &svg(160, 160, ""), &config);
        render_svg_file("b.svg", &svg(4000, 100, ""), &config);
        let cols: Vec<_> = store.borrow().images.iter().map(|i| i.display_cols).collect();
        assert_eq!(cols, [Some(20), Some(60)]);
    }

    #[test]
    fn broken_svg_shows_the_reason() {
        let mut config = Config::for_tests(80);
        config.images = true;
        let out = render_svg_file("a.svg", "<svg", &config);
        assert!(out.contains("[SVG not rendered: failed to parse SVG"), "{out:?}");
    }

    #[test]
    fn without_images_the_name_is_shown() {
        let out = render_svg_file("a\x1b.svg", &svg(10, 10, ""), &Config::for_tests(80));
        assert_eq!(out, "\x1b[2m[image: a\u{FFFD}.svg]\x1b[0m\n\n");
    }

    #[test]
    fn colour_scheme_and_variables_follow_the_background() {
        // The form https://github.com/johannilsson/diagrams writes.
        let svg = svg(200, 200, "<style>svg{--ink:#101010;--bg:#ffffff}\n\
            @media (prefers-color-scheme:dark){svg{--ink:#e0e0e0;--bg:#000000}}\n\
            .box{fill:var(--ink)}</style><rect class=\"box\" width=\"200\" height=\"200\"/>");
        assert_eq!(centre(&svg, Background::Light), [0x10, 0x10, 0x10, 255]);
        assert_eq!(centre(&svg, Background::Dark), [0xe0, 0xe0, 0xe0, 255]);
    }

    #[test]
    fn current_color_and_canvas_follow_the_background() {
        let ink = svg(200, 200, r#"<rect width="200" height="200" fill="currentColor"/>"#);
        assert_eq!(centre(&ink, Background::Dark), [0xe6, 0xe6, 0xe6, 255]);
        assert_eq!(centre(&ink, Background::Light), [0x1e, 0x1e, 0x1e, 255]);

        let page = svg(200, 200, "<style>svg{--ink:currentColor;--bg:Canvas}.b{fill:var(--bg)}</style>\
            <rect class=\"b\" width=\"200\" height=\"200\"/>");
        assert_eq!(centre(&page, Background::Dark), [0x1e, 0x1e, 0x1e, 255]);
    }

    #[test]
    fn an_svgs_own_color_beats_the_surrounding_one() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200" color="#ff0000"><rect width="200" height="200" fill="currentColor"/></svg>"##;
        for background in [Background::Dark, Background::Light] {
            assert_eq!(centre(svg, background), [255, 0, 0, 255]);
        }
    }

    #[test]
    fn plain_svgs_are_left_alone() {
        let svg = svg(10, 10, "<style>.a{fill:red}</style>");
        assert!(matches!(adapt_css(&svg, Background::Dark), Cow::Borrowed(_)));
    }

    #[test]
    fn media_blocks_match_the_background_only() {
        let css = "a{x:1}@media screen and ( prefers-color-scheme : light ){b{x:2}}c{x:3}";
        assert_eq!(resolve_media(css, Background::Light), "a{x:1}b{x:2}c{x:3}");
        assert_eq!(resolve_media(css, Background::Dark), "a{x:1}c{x:3}");
    }

    #[test]
    fn other_at_rules_are_kept() {
        for css in [
            "@media print{a{x:1}}b{x:2}",
            "@font-face{font-family:x}b{x:2}",
            "@import url(x.css);b{x:2}",
            "@media not (prefers-color-scheme:dark){a{x:1}}",
            "unclosed{",
        ] {
            assert_eq!(resolve_media(css, Background::Dark), css);
        }
        assert_eq!(
            resolve_media("@import url(x.css);@media (prefers-color-scheme:dark){a{x:1}}", Background::Dark),
            "@import url(x.css);a{x:1}"
        );
    }

    #[test]
    fn variables_use_fallbacks_nesting_and_survive_cycles() {
        let vars: HashMap<_, _> = [("--a", "var(--b)"), ("--b", "red"), ("--loop", "var(--loop)")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        let sub = |s: &str| substitute_vars(s, &vars, Background::Dark, 0);
        assert_eq!(sub("fill:var(--a);"), "fill:red;");
        assert_eq!(sub("fill:var( --none , rgb(1,2,3) );"), "fill:rgb(1,2,3);");
        assert_eq!(sub("fill:var(--none);x"), "fill:var(--none);x");
        assert_eq!(sub("fill:var(--loop)"), "fill:var(--loop)");
        assert_eq!(sub("fill:var(--a"), "fill:var(--a");
    }

    #[test]
    fn only_variables_on_the_root_are_collected() {
        let mut vars = HashMap::new();
        collect_vars(":root , .x{--a:1; fill:red}.y{--b:2}svg{--a: 3 }", &mut vars);
        assert_eq!(vars, HashMap::from([("--a".to_string(), "3".to_string())]));
    }

    #[test]
    fn dark_drawing_gets_a_light_backing_on_a_dark_terminal_only() {
        let icon = svg(100, 100, r#"<circle cx="50" cy="50" r="20"/>"#);
        let corner = |background| rasterize(&icon, background, 200).unwrap().image.to_rgba8().get_pixel(0, 0).0;
        assert_eq!(corner(Background::Dark), [255, 255, 255, 255]);
        assert_eq!(corner(Background::Light)[3], 0);
        assert_eq!(centre(&icon, Background::Dark), [0, 0, 0, 255]);
    }

    #[test]
    fn dark_shapes_inside_light_ones_need_no_backing() {
        let drawing = svg(100, 100, r#"<circle cx="50" cy="50" r="40" fill="white"/><circle cx="50" cy="50" r="30"/>"#);
        let image = rasterize(&drawing, Background::Dark, 200).unwrap().image.to_rgba8();
        assert_eq!(image.get_pixel(0, 0)[3], 0);
    }
}
