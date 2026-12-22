use anyhow::{bail, Context, Result};
use resvg::usvg::Tree;
use image::{DynamicImage, GenericImageView};
use std::path::Path;
use crate::render::Config;
use crate::render::svg;
use crate::terminal::{detect_image_protocol, Background, ImageProtocol};

/// Render an image (by URL or file path) to an ANSI/terminal-graphics string.
pub fn render_image(url: &str, _alt: &str, base_dir: Option<&Path>, config: &Config) -> Result<String> {
    let img = load_image(url, base_dir, config.background)?;
    let (img_px_w, _) = img.dimensions();
    let cell_px = crate::terminal::cell_pixel_width();
    let natural_cols = img_px_w / cell_px.max(1);
    let max_cols = if natural_cols > config.width as u32 {
        Some(config.width)
    } else {
        None
    };
    render_dynamic_image(&img, config, max_cols)
}

/// Render an already-decoded DynamicImage to a terminal graphics string.
///
/// `max_cols`: `Some(n)` forces the image to exactly n columns (scales up or down);
/// `None` lets the terminal display at natural pixel size.
///
/// When `config.kitty_store` is `Some`, the image is stored in the store and a
/// sentinel placeholder is returned instead of a live escape sequence.  This
/// allows the Kitty pager to reconstruct an image-aware document after rendering.
pub fn render_dynamic_image(img: &DynamicImage, config: &Config, max_cols: Option<u16>) -> Result<String> {
    if let Some(store) = &config.kitty_store {
        let rgba = img.to_rgba8();
        let (pw, ph) = rgba.dimensions();
        let cols = max_cols.unwrap_or(0);
        let id = store.borrow_mut().push(rgba.into_raw(), pw, ph, max_cols);
        return Ok(format!("\x00KITTY:{id}:{cols}:{pw}:{ph}\x00\n"));
    }
    match detect_image_protocol(config.image_protocol.as_deref()) {
        ImageProtocol::ITerm2 => iterm2_encode(img, max_cols),
        ImageProtocol::Kitty => kitty_encode(img, max_cols),
        ImageProtocol::Sixel | ImageProtocol::Blocks => Ok(blocks_encode(img, max_cols.unwrap_or(config.width) as u32)),
    }
}

/// Encode image as an iTerm2 OSC 1337 inline image escape sequence.
fn iterm2_encode(img: &DynamicImage, max_cols: Option<u16>) -> Result<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let mut buf = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .context("failed to encode image as PNG for iTerm2")?;
    let b64 = STANDARD.encode(&buf);
    let width_param = match max_cols {
        Some(cols) => format!("width={cols};"),
        None => String::new(),
    };
    Ok(format!(
        "\x1b]1337;File=inline=1;{width_param}preserveAspectRatio=1:{b64}\x07\n"
    ))
}

/// Encode image as a Kitty terminal graphics protocol APC sequence.
///
/// Sends raw RGBA pixel data chunked in 4096-byte base64 blocks.
/// If `max_cols` is Some, `c={cols}` tells Kitty to scale to that many columns.
/// If `max_cols` is None, `c=` is omitted and Kitty displays at natural pixel size.
fn kitty_encode(img: &DynamicImage, max_cols: Option<u16>) -> Result<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let b64 = STANDARD.encode(rgba.as_raw());

    let cols_param = match max_cols {
        Some(cols) => format!(",c={cols}"),
        None => String::new(),
    };

    let mut out = String::new();
    let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
    let total = chunks.len();

    for (i, chunk) in chunks.iter().enumerate() {
        let chunk_str = std::str::from_utf8(chunk).unwrap();
        let more = if i + 1 < total { 1 } else { 0 };
        if i == 0 {
            out.push_str(&format!(
                "\x1b_Ga=T,f=32,s={w},v={h}{cols_param},q=2,m={more};{chunk_str}\x1b\\"
            ));
        } else {
            out.push_str(&format!("\x1b_Gm={more};{chunk_str}\x1b\\"));
        }
    }
    out.push('\n');
    Ok(out)
}

/// Encode image as Unicode half-block characters with truecolor ANSI.
///
/// Each terminal cell represents a 1×2 pixel block: the upper half-block (▀)
/// uses the foreground color for the top pixel and background for the bottom.
/// Scales the image to fit within `max_cols` character columns.
fn blocks_encode(img: &DynamicImage, max_cols: u32) -> String {
    use image::GenericImageView;

    let (orig_w, orig_h) = img.dimensions();
    if orig_w == 0 || orig_h == 0 {
        return String::new();
    }

    // Scale to terminal width; height halved because each cell covers 2 pixel rows
    let target_w = max_cols.min(orig_w);
    let target_h = ((orig_h as f64 * target_w as f64 / orig_w as f64) as u32).max(2);
    let target_h = (target_h + 1) & !1; // round up to even

    let scaled = img.resize_exact(target_w, target_h, image::imageops::FilterType::Lanczos3);
    let rgba = scaled.to_rgba8();
    let (w, h) = rgba.dimensions();

    let mut out = String::new();
    let mut row = 0u32;
    while row + 1 < h {
        for col in 0..w {
            let top = rgba.get_pixel(col, row);
            let bot = rgba.get_pixel(col, row + 1);
            out.push_str(&format!(
                "\x1b[38;2;{};{};{}m\x1b[48;2;{};{};{}m▀",
                top[0], top[1], top[2],
                bot[0], bot[1], bot[2],
            ));
        }
        out.push_str("\x1b[0m\n");
        row += 2;
    }
    out.push('\n');
    out
}

/// Load an image from a file path or URL.
fn load_image(url: &str, base_dir: Option<&Path>, background: Background) -> Result<DynamicImage> {
    if url.starts_with("http://") || url.starts_with("https://") {
        load_remote_image(url)
    } else if url.starts_with("data:") {
        bail!("data: URI images not yet supported")
    } else {
        load_local_image(url, base_dir, background)
    }
}

fn load_local_image(url: &str, base_dir: Option<&Path>, background: Background) -> Result<DynamicImage> {
    let path = url.strip_prefix("file://").unwrap_or(url);
    let path = Path::new(path);

    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(base) = base_dir {
        base.join(path)
    } else {
        path.to_path_buf()
    };

    if resolved.extension().map(|e| e.eq_ignore_ascii_case("svg")).unwrap_or(false) {
        let data = std::fs::read(&resolved)
            .with_context(|| format!("failed to read SVG '{}'", resolved.display()))?;
        // SVG text is UTF-8 almost without exception; anything else (such as
        // compressed SVG) goes to the parser untouched.
        let adapted = std::str::from_utf8(&data).map(|text| svg::adapt_css(text, background));
        let data = adapted.as_ref().map_or(data.as_slice(), |text| text.as_bytes());
        rasterize_tree(&parse_svg(data, background)?, 1.0)
    } else {
        image::open(&resolved)
            .with_context(|| format!("failed to open image '{}'", resolved.display()))
    }
}

/// The system fonts, with the generic families pointed at installed fonts.
///
/// fontdb maps `sans-serif` to Arial and `serif` (usvg's last resort) to Times
/// New Roman. Without them, as on many Linux systems, text such as Mermaid
/// labels (`"Open Sans", sans-serif`) is silently left out.
fn system_fonts() -> resvg::usvg::fontdb::Database {
    let mut db = resvg::usvg::fontdb::Database::new();
    db.load_system_fonts();
    let installed: Vec<String> = db
        .faces()
        .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
        .collect();
    if let Some(family) = pick_family(&installed, &["Arial", "Helvetica", "DejaVu Sans", "Liberation Sans", "Noto Sans"]) {
        db.set_sans_serif_family(family);
    }
    if let Some(family) = pick_family(&installed, &["Times New Roman", "Times", "DejaVu Serif", "Liberation Serif", "Noto Serif"]) {
        db.set_serif_family(family);
    }
    if let Some(family) = pick_family(&installed, &["Courier New", "Menlo", "DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono"]) {
        db.set_monospace_family(family);
    }
    db
}

/// The first `preferred` family that is installed, else any installed one.
fn pick_family(installed: &[String], preferred: &[&str]) -> Option<String> {
    preferred
        .iter()
        .find(|want| installed.iter().any(|name| name == *want))
        .map(|want| want.to_string())
        .or_else(|| installed.first().cloned())
}

/// Rasterize an SVG at `scale` times its natural size. Diagrams use a scale
/// above 1 so they stay sharp on HiDPI terminals (see ADR-0003).
pub fn rasterize_svg(svg_data: &[u8], scale: f32) -> Result<DynamicImage> {
    rasterize_tree(&parse_svg_with(svg_data, None)?, scale)
}

/// Parse an SVG, giving `currentColor` a colour that is readable on the
/// terminal background unless the SVG sets one itself.
pub fn parse_svg(svg_data: &[u8], background: Background) -> Result<Tree> {
    let (ink, _) = svg::surrounding_colors(background);
    // As a style sheet, the colour would beat a `color` attribute.
    parse_svg_with(svg_data, (!svg::has_color_attribute(svg_data)).then_some(ink))
}

fn parse_svg_with(svg_data: &[u8], color: Option<&str>) -> Result<Tree> {
    use resvg::usvg::{FontdbResolver, Options, Resolvers};
    use std::sync::LazyLock;

    // Loading system fonts scans every font file, so do it once per run (and
    // only once an SVG actually contains text).
    static FONTS: LazyLock<FontdbResolver> = LazyLock::new(|| FontdbResolver::new(system_fonts));

    let resolvers = Resolvers { font: &*FONTS, ..Resolvers::default() };
    let mut options = Options::default();
    if let Some(color) = color {
        options.style_sheet = Some(format!("svg{{color:{color}}}"));
    }
    Tree::from_data(svg_data, &options, &resolvers).context("failed to parse SVG")
}

/// Rasterize a parsed SVG at `scale` times its natural size.
pub fn rasterize_tree(tree: &Tree, scale: f32) -> Result<DynamicImage> {
    use resvg::tiny_skia::{Pixmap, Transform};

    let size = tree.size();
    let width = (size.width() * scale).ceil() as u32;
    let height = (size.height() * scale).ceil() as u32;

    let mut pixmap = Pixmap::new(width, height)
        .context("failed to create pixmap")?;

    resvg::render(tree, Transform::from_scale(scale, scale), &mut pixmap.as_mut());

    // tiny-skia stores premultiplied alpha; the image crate expects straight.
    let mut rgba_data = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.pixels() {
        let c = px.demultiply();
        rgba_data.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    let img = image::RgbaImage::from_raw(width, height, rgba_data)
        .context("failed to convert pixmap to image")?;

    Ok(DynamicImage::ImageRgba8(img))
}

#[cfg(feature = "network-images")]
fn load_remote_image(url: &str) -> Result<DynamicImage> {
    let reader = ureq::get(url)
        .call()
        .with_context(|| format!("failed to fetch image '{url}'"))?
        .into_body()
        .into_reader();

    let mut buf = Vec::new();
    use std::io::Read;
    reader.take(50 * 1024 * 1024).read_to_end(&mut buf)?; // 50MB limit

    image::load_from_memory(&buf)
        .context("failed to decode remote image")
}

#[cfg(not(feature = "network-images"))]
fn load_remote_image(url: &str) -> Result<DynamicImage> {
    bail!("network image support not compiled in (build with --features network-images): {url}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="4"><rect x="0" y="0" width="5" height="4" fill="#ff0000" fill-opacity="0.5"/></svg>"##;

    #[test]
    fn rasterize_svg_scales_size() {
        let one = rasterize_svg(SQUARE, 1.0).unwrap();
        assert_eq!((one.width(), one.height()), (10, 4));
        let three = rasterize_svg(SQUARE, 3.0).unwrap();
        assert_eq!((three.width(), three.height()), (30, 12));
    }

    #[test]
    fn rasterize_svg_keeps_straight_alpha() {
        let img = rasterize_svg(SQUARE, 1.0).unwrap().to_rgba8();
        let filled = img.get_pixel(1, 1);
        // Half-transparent red stays full red with half alpha, not the
        // premultiplied (128, 0, 0, 128).
        assert_eq!(filled[0], 255);
        assert!((filled[3] as i32 - 128).abs() <= 1, "{filled:?}");
        assert_eq!(img.get_pixel(8, 1)[3], 0);
    }

    #[test]
    fn rasterize_svg_draws_text_with_system_fonts() {
        // Without a font resolver usvg drops text silently, leaving the
        // labels of Mermaid diagrams blank.
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="30"><text x="2" y="22" font-family="sans-serif" font-size="20" fill="#000000">Katt</text></svg>"##;
        let img = rasterize_svg(svg, 1.0).unwrap().to_rgba8();
        assert!(img.pixels().any(|p| p[3] > 0), "text was not drawn");
    }

    #[test]
    fn pick_family_prefers_the_first_installed_choice() {
        let installed = ["Noto Sans".to_string(), "DejaVu Sans".to_string()];
        assert_eq!(pick_family(&installed, &["Arial", "DejaVu Sans", "Noto Sans"]).as_deref(), Some("DejaVu Sans"));
    }

    #[test]
    fn pick_family_falls_back_to_any_installed_font() {
        let installed = ["Cantarell".to_string()];
        assert_eq!(pick_family(&installed, &["Arial"]).as_deref(), Some("Cantarell"));
        assert_eq!(pick_family(&[], &["Arial"]), None);
    }

    #[test]
    fn rasterize_svg_rejects_garbage() {
        assert!(rasterize_svg(b"not svg", 1.0).is_err());
    }
}
