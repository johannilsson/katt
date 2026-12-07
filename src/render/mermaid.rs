use anyhow::{bail, Context, Result};
use std::process::Command;
use image::DynamicImage;
use mermaid_rs_renderer::{render_with_options, RenderOptions, Theme};
use crate::render::images::rasterize_svg;
use crate::render::Config;
use crate::terminal::Background;

/// The `mmdc` tried when the built-in renderer can't draw a diagram.
const DEFAULT_MMDC: &str = "mmdc";

/// Scale the built-in renderer's SVG is rasterized at, matching `mmdc -s 3`
/// so diagrams stay sharp on HiDPI terminals (see ADR-0003).
const BUILTIN_SCALE: f32 = 3.0;

/// Fence languages rendered as Mermaid diagrams. Case-insensitive, like
/// `plantuml::is_plantuml_lang`, so a ` ```Mermaid ` fence is a diagram too.
pub fn is_mermaid_lang(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("mermaid")
}

/// Render a Mermaid diagram source string to an image (see ADR-0006).
///
/// With `--mermaid-binary` set, `mmdc` renders it. Otherwise the built-in
/// renderer does, and `mmdc` is only tried, if it is on PATH, for diagrams the
/// built-in renderer rejects.
pub fn render_mermaid(source: &str, config: &Config) -> Result<DynamicImage> {
    if let Some(mmdc) = &config.mermaid_binary {
        return render_mmdc(source, mmdc, config.background);
    }
    match render_builtin(source, config.background) {
        Ok(img) => Ok(img),
        Err(e) if which_mmdc(DEFAULT_MMDC).is_ok() => render_mmdc(source, DEFAULT_MMDC, config.background)
            .with_context(|| format!("built-in renderer failed ({e:#}), and so did {DEFAULT_MMDC}")),
        Err(e) => Err(e),
    }
}

/// Render with the built-in pure-Rust renderer: Mermaid → SVG → resvg.
fn render_builtin(source: &str, background: Background) -> Result<DynamicImage> {
    let options = RenderOptions { theme: builtin_theme(background), ..RenderOptions::default() };
    let svg = render_with_options(source, options)?;
    rasterize_svg(svg.as_bytes(), BUILTIN_SCALE)
}

/// The built-in theme for the terminal background, matching the `mmdc` one,
/// drawn on a transparent background like `mmdc -b transparent`.
fn builtin_theme(background: Background) -> Theme {
    let mut theme = match background {
        Background::Dark => Theme::dark(),
        Background::Light => Theme::mermaid_default(),
    };
    theme.background = "transparent".to_string();
    theme
}

/// Render with `mmdc` (mermaid-cli).
fn render_mmdc(source: &str, mmdc: &str, background: Background) -> Result<DynamicImage> {
    if which_mmdc(mmdc).is_err() {
        bail!("'{mmdc}' not found on PATH");
    }

    // Write source to temp file
    let input_file = tempfile::Builder::new()
        .prefix("katt-mermaid-")
        .suffix(".mmd")
        .tempfile()
        .context("failed to create temp file for Mermaid input")?;

    std::fs::write(input_file.path(), source)
        .context("failed to write Mermaid source to temp file")?;

    // Create temp file for PNG output — mmdc uses Chromium to render, which
    // handles fonts correctly. This avoids resvg font issues with SVG output.
    let output_file = tempfile::Builder::new()
        .prefix("katt-mermaid-")
        .suffix(".png")
        .tempfile()
        .context("failed to create temp file for Mermaid output")?;

    // Run mmdc
    let status = Command::new(mmdc)
        .args([
            "-i", input_file.path().to_str().unwrap(),
            "-o", output_file.path().to_str().unwrap(),
            "-b", "transparent",
            "-t", mermaid_theme(background),
            "-s", "3",
        ])
        .output()
        .with_context(|| format!("failed to run '{mmdc}'"))?;

    if !status.status.success() {
        let stderr = String::from_utf8_lossy(&status.stderr);
        bail!("mmdc failed: {stderr}");
    }

    image::open(output_file.path()).context("failed to load Mermaid PNG output")
}

/// The mmdc theme for the terminal background: `dark` draws light lines and
/// text, `default` dark ones.
fn mermaid_theme(background: Background) -> &'static str {
    match background {
        Background::Dark => "dark",
        Background::Light => "default",
    }
}

/// Check if the mmdc binary exists and is executable.
fn which_mmdc(binary: &str) -> Result<()> {
    Command::new("which")
        .arg(binary)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| ())
        .context("mmdc not found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_mermaid_lang_ignores_case() {
        assert!(is_mermaid_lang("mermaid"));
        assert!(is_mermaid_lang("Mermaid"));
        assert!(is_mermaid_lang("MERMAID"));
        assert!(!is_mermaid_lang("mermaidjs"));
        assert!(!is_mermaid_lang(""));
    }

    #[test]
    fn mermaid_theme_follows_background() {
        assert_eq!(mermaid_theme(Background::Dark), "dark");
        assert_eq!(mermaid_theme(Background::Light), "default");
    }

    #[test]
    fn builtin_theme_follows_background_and_is_transparent() {
        let dark = builtin_theme(Background::Dark);
        let light = builtin_theme(Background::Light);
        assert_eq!(dark.background, "transparent");
        assert_eq!(light.background, "transparent");
        assert_eq!(dark.primary_color, Theme::dark().primary_color);
        assert_eq!(light.primary_color, Theme::mermaid_default().primary_color);
    }

    #[test]
    fn builtin_renders_flowchart() {
        let img = render_builtin("flowchart LR\n  A[Start] --> B[End]", Background::Dark).unwrap();
        assert!(img.width() > img.height(), "LR flowchart should be wide: {}x{}", img.width(), img.height());
        // Transparent background: the corner pixel is fully transparent.
        assert_eq!(img.to_rgba8().get_pixel(0, 0)[3], 0);
        // Something is drawn.
        assert!(img.to_rgba8().pixels().any(|p| p[3] == 255));
    }

    #[test]
    fn builtin_renders_at_scale() {
        let options = RenderOptions { theme: builtin_theme(Background::Light), ..RenderOptions::default() };
        let svg = render_with_options("flowchart LR\n  A --> B", options).unwrap();
        let one = rasterize_svg(svg.as_bytes(), 1.0).unwrap();
        let img = render_builtin("flowchart LR\n  A --> B", Background::Light).unwrap();
        // Each size is rounded up to whole pixels, so allow for rounding.
        let expected = one.width() as f32 * BUILTIN_SCALE;
        assert!((img.width() as f32 - expected).abs() <= BUILTIN_SCALE, "{} vs {expected}", img.width());
    }

    #[test]
    fn builtin_rejects_invalid_source() {
        assert!(render_builtin("this is not mermaid", Background::Dark).is_err());
    }
}
