use anyhow::{bail, Context, Result};
use image::DynamicImage;
use resvg::usvg::{Size, Tree};
use std::path::Path;
use crate::ansi;
use crate::kitty_graphics::{transmit, Transmission};
use crate::render::{image_sentinel, svg_theme, Config, ImageOutput};
use crate::terminal::{CellSize, ImageProtocol, ThemeColors};

/// How an SVG file is sized and drawn, by the terminal's pixel density.
struct SvgScaling {
    /// Pixels on screen per SVG pixel.
    display: f32,
    /// Pixels drawn per pixel on screen, in each direction.
    oversampling: f32,
}

impl SvgScaling {
    fn for_cell(cell: CellSize) -> Self {
        if cell.is_hidpi() {
            // The size a browser shows it at, drawn pixel for pixel.
            Self { display: 2.0, oversampling: 1.0 }
        } else {
            // Oversampled, as a HiDPI terminal may report its cells in logical
            // points.
            Self { display: 1.0, oversampling: 2.0 }
        }
    }
}

/// The longest side an SVG file is drawn at. Kitty rejects images over 10000
/// pixels on a side.
const SVG_MAX_SIDE: f32 = 8192.0;

/// The most pixels an SVG file is drawn at: 64 MB as RGBA.
const SVG_MAX_PIXELS: f32 = 16.0 * 1024.0 * 1024.0;

/// An image as loaded, before its size on screen is known.
enum LoadedImage {
    Bitmap(DynamicImage),
    /// Not drawn yet, so that it can be drawn at the size it is shown at.
    Svg(Box<Tree>),
}

/// Render an image (by URL or file path) to an ANSI/terminal-graphics string.
pub fn render_image(url: &str, base_dir: Option<&Path>, config: &Config) -> Result<String> {
    let cell = crate::terminal::cell_size();
    match load_image(url, base_dir, config.theme_colors.as_ref())? {
        LoadedImage::Bitmap(img) => {
            let natural_cols = img.width() / cell.width();
            let max_cols = (natural_cols > u32::from(config.width)).then_some(config.width);
            render_dynamic_image(&img, config, max_cols)
        }
        LoadedImage::Svg(tree) => render_svg(&tree, config, cell),
    }
}

/// Render an SVG at its natural size, doubled on HiDPI terminals, scaled down
/// only if it is then wider than the terminal. It is drawn for the size it is
/// shown at.
fn render_svg(tree: &Tree, config: &Config, cell: CellSize) -> Result<String> {
    if matches!(config.image_output, ImageOutput::Terminal(ImageProtocol::Sixel | ImageProtocol::Blocks)) {
        // Blocks show one pixel per column, so a size in cells means nothing.
        return render_dynamic_image(&rasterize_tree(tree, svg_scale(tree.size(), tree.size().width()))?, config, None);
    }
    let scaling = SvgScaling::for_cell(cell);
    let cols = svg_cols(tree.size().width() * scaling.display, config.width, cell);
    let shown_width = (u32::from(cols) * cell.width()) as f32;
    let img = rasterize_tree(tree, svg_scale(tree.size(), shown_width * scaling.oversampling))?;
    render_dynamic_image(&img, config, Some(cols))
}

/// The columns an SVG `width` pixels wide on screen takes: the nearest whole number, at
/// least one and at most `max_cols`.
fn svg_cols(width: f32, max_cols: u16, cell: CellSize) -> u16 {
    (width / cell.width() as f32).round().clamp(1.0, f32::from(max_cols.max(1))) as u16
}

/// The scale that draws an SVG of `size` `target_width` pixels wide, or as
/// near to it as the limits on a drawn SVG's size allow.
fn svg_scale(size: Size, target_width: f32) -> f32 {
    let (width, height) = (size.width(), size.height());
    (target_width / width)
        .min(SVG_MAX_SIDE / width.max(height))
        .min((SVG_MAX_PIXELS / width / height).sqrt())
}

/// Render an already-decoded `DynamicImage` to a terminal graphics string.
///
/// `max_cols`: `Some(n)` forces the image to exactly n columns (scales up or down);
/// `None` lets the terminal display at natural pixel size.
///
/// With `ImageOutput::Store`, the image is stored in the store and a
/// sentinel placeholder is returned instead of a live escape sequence.  This
/// allows the Kitty pager to reconstruct an image-aware document after rendering.
pub fn render_dynamic_image(img: &DynamicImage, config: &Config, max_cols: Option<u16>) -> Result<String> {
    match &config.image_output {
        ImageOutput::Store(store) => {
            let rgba = img.to_rgba8();
            let (pw, ph) = rgba.dimensions();
            let id = store.borrow_mut().push(rgba.into_raw(), pw, ph, max_cols);
            Ok(image_sentinel(id))
        }
        ImageOutput::Terminal(ImageProtocol::ITerm2) => iterm2_encode(img, max_cols),
        ImageOutput::Terminal(ImageProtocol::Kitty) => Ok(kitty_encode(img, max_cols)),
        ImageOutput::Terminal(ImageProtocol::Sixel | ImageProtocol::Blocks) => Ok(blocks_encode(img, u32::from(max_cols.unwrap_or(config.width)))),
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

/// Encode image as Kitty graphics protocol APC sequences that draw it at the
/// cursor.
fn kitty_encode(img: &DynamicImage, max_cols: Option<u16>) -> String {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    transmit(rgba.as_raw(), w, h, Transmission::Display { cols: max_cols }) + "\n"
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
    let target_h = ((f64::from(orig_h) * f64::from(target_w) / f64::from(orig_w)) as u32).max(2);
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
        out.push_str(ansi::RESET);
        out.push('\n');
        row += 2;
    }
    out.push('\n');
    out
}

/// Load an image from a file path or URL.
fn load_image(url: &str, base_dir: Option<&Path>, colors: Option<&ThemeColors>) -> Result<LoadedImage> {
    if url.starts_with("http://") || url.starts_with("https://") {
        load_remote_image(url).map(LoadedImage::Bitmap)
    } else if url.starts_with("data:") {
        bail!("data: URI images not yet supported")
    } else {
        load_local_image(url, base_dir, colors)
    }
}

fn load_local_image(url: &str, base_dir: Option<&Path>, colors: Option<&ThemeColors>) -> Result<LoadedImage> {
    let path = url.strip_prefix("file://").unwrap_or(url);
    let path = Path::new(path);

    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(base) = base_dir {
        base.join(path)
    } else {
        path.to_path_buf()
    };

    if resolved.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        let data = std::fs::read(&resolved)
            .with_context(|| format!("failed to read SVG '{}'", resolved.display()))?;
        let data = match colors {
            Some(colors) => svg_theme::apply(data, colors),
            None => data,
        };
        parse_svg(&data).map(|tree| LoadedImage::Svg(Box::new(tree)))
    } else {
        image::open(&resolved)
            .map(LoadedImage::Bitmap)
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
        .map(ToString::to_string)
        .or_else(|| installed.first().cloned())
}

/// Rasterize an SVG at `scale` times its natural size. Diagrams use a scale
/// above 1 so they stay sharp on HiDPI terminals (see ADR-0003).
pub fn rasterize_svg(svg_data: &[u8], scale: f32) -> Result<DynamicImage> {
    rasterize_tree(&parse_svg(svg_data)?, scale)
}

fn parse_svg(svg_data: &[u8]) -> Result<Tree> {
    use resvg::usvg::{FontdbResolver, Options, Resolvers};
    use std::sync::LazyLock;

    // Loading system fonts scans every font file, so do it once per run (and
    // only once an SVG actually contains text).
    static FONTS: LazyLock<FontdbResolver> = LazyLock::new(|| FontdbResolver::new(system_fonts));

    let resolvers = Resolvers { font: &*FONTS, ..Resolvers::default() };
    Tree::from_data(svg_data, &Options::default(), &resolvers).context("failed to parse SVG")
}

fn rasterize_tree(tree: &Tree, scale: f32) -> Result<DynamicImage> {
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
    use std::io::Read;

    let reader = ureq::get(url)
        .call()
        .with_context(|| format!("failed to fetch image '{url}'"))?
        .into_body()
        .into_reader();

    let mut buf = Vec::new();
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
    use crate::render::KittyImageStore;
    use std::cell::RefCell;
    use std::rc::Rc;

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
        assert!((i32::from(filled[3]) - 128).abs() <= 1, "{filled:?}");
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
    fn kitty_encode_ends_the_line_after_the_image() {
        let out = kitty_encode(&DynamicImage::new_rgba8(1, 1), Some(7));
        assert_eq!(out, "\x1b_Ga=T,f=32,s=1,v=1,c=7,q=2,m=0;AAAAAA==\x1b\\\n");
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

    /// Render an SVG of `width` × `height` for the Kitty pager, on a terminal
    /// of 80 columns of `cell`: its size in pixels, and its columns.
    fn stored_svg(width: u32, height: u32, cell: CellSize) -> (u32, u32, Option<u16>) {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"/>"#);
        let store = Rc::new(RefCell::new(KittyImageStore::new()));
        let config = Config { image_output: ImageOutput::Store(store.clone()), ..Config::text_only(80) };
        render_svg(&parse_svg(svg.as_bytes()).unwrap(), &config, cell).unwrap();
        let store = store.borrow();
        let image = &store.images[0];
        (image.pixel_width, image.pixel_height, image.display_cols)
    }

    #[test]
    fn svg_is_drawn_at_twice_the_size_it_is_shown_at() {
        let cell = CellSize::new(10, 20).unwrap();
        assert_eq!(stored_svg(200, 100, cell), (400, 200, Some(20)));
        // Wider than the terminal: drawn for the 800 pixels there are.
        assert_eq!(stored_svg(3200, 1600, cell), (1600, 800, Some(80)));
        // Narrower than a column.
        assert_eq!(stored_svg(4, 4, cell), (20, 20, Some(1)));
    }

    #[test]
    fn svg_is_shown_at_double_size_on_hidpi() {
        let cell = CellSize::new(16, 32).unwrap();
        // 25 columns of 16 pixels, drawn pixel for pixel.
        assert_eq!(stored_svg(200, 100, cell), (400, 200, Some(25)));
        // Too wide once doubled: capped at the terminal's 1280 pixels.
        assert_eq!(stored_svg(1000, 500, cell), (1280, 640, Some(80)));
    }

    #[test]
    fn svg_size_is_limited() {
        let (width, height, cols) = stored_svg(100, 100_000, CellSize::new(10, 20).unwrap());
        assert!(height <= 8192 && width >= 1, "{width}x{height}");
        assert_eq!(cols, Some(10));

        let square = Size::from_wh(5000.0, 5000.0).unwrap();
        let side = 5000.0 * svg_scale(square, 8000.0);
        assert!((side - 4096.0).abs() < 1.0, "{side}");
    }

    #[test]
    fn svg_as_blocks_keeps_a_column_per_pixel() {
        let tree = parse_svg(SQUARE).unwrap();
        let out = render_svg(&tree, &Config::text_only(80), CellSize::new(10, 20).unwrap()).unwrap();
        assert_eq!(out.lines().next().unwrap().matches('▀').count(), 10);
    }

    #[test]
    fn rasterize_svg_rejects_garbage() {
        assert!(rasterize_svg(b"not svg", 1.0).is_err());
    }
}
