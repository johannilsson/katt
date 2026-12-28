use anyhow::{bail, Context, Result};
use std::process::Command;
use image::DynamicImage;
use mermaid_rs_renderer::{render_with_options, RenderOptions, Theme};
use crate::render::images::rasterize_svg;
use crate::render::Config;
use crate::terminal::Background;

/// The `mmdc` used when it is on PATH and no `--mermaid-binary` is given.
const DEFAULT_MMDC: &str = "mmdc";

/// Scale the built-in renderer's SVG is rasterized at, matching `mmdc -s 3`
/// so diagrams stay sharp on HiDPI terminals (see ADR-0003).
const BUILTIN_SCALE: f32 = 3.0;

/// Fence languages rendered as Mermaid diagrams. Case-insensitive, like
/// `plantuml::is_plantuml_lang`, so a ` ```Mermaid ` fence is a diagram too.
pub fn is_mermaid_lang(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("mermaid")
}

/// Which renderer draws a diagram (see ADR-0007).
#[derive(Debug, PartialEq, Eq)]
enum Renderer<'a> {
    /// `--mermaid-binary`: this `mmdc` only.
    Mmdc(&'a str),
    /// `mmdc` from PATH, then the built-in renderer if it fails.
    MmdcThenBuiltin(&'a str),
    /// No `mmdc` available.
    Builtin,
}

fn choose_renderer(mermaid_binary: Option<&str>, mmdc_on_path: bool) -> Renderer<'_> {
    match mermaid_binary {
        Some(mmdc) => Renderer::Mmdc(mmdc),
        None if mmdc_on_path => Renderer::MmdcThenBuiltin(DEFAULT_MMDC),
        None => Renderer::Builtin,
    }
}

/// Render a Mermaid diagram source string to an image (see ADR-0007).
///
/// `mmdc` renders it when it is on PATH (or given with `--mermaid-binary`),
/// since its output matches mermaid.js. Otherwise the built-in renderer does,
/// so diagrams work without Node.
pub fn render_mermaid(source: &str, config: &Config) -> Result<DynamicImage> {
    let mmdc_on_path = config.mermaid_binary.is_none() && which_mmdc(DEFAULT_MMDC).is_ok();
    match choose_renderer(config.mermaid_binary.as_deref(), mmdc_on_path) {
        Renderer::Mmdc(mmdc) => render_mmdc(source, mmdc, config.background),
        Renderer::MmdcThenBuiltin(mmdc) => render_mmdc_then_builtin(source, mmdc, config.background),
        Renderer::Builtin => render_builtin(source, config.background),
    }
}

/// Render with `mmdc`, and with the built-in renderer if `mmdc` fails (for
/// example when Chromium can't start).
fn render_mmdc_then_builtin(source: &str, mmdc: &str, background: Background) -> Result<DynamicImage> {
    render_mmdc(source, mmdc, background).or_else(|e| {
        render_builtin(source, background)
            .with_context(|| format!("{mmdc} failed ({e:#}), and so did the built-in renderer"))
    })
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
        bail!("{}", mmdc_error(&stderr));
    }

    image::open(output_file.path()).context("failed to load Mermaid PNG output")
}

/// The line of `mmdc`'s stderr that says what went wrong. It starts with a
/// blank line and ends with a JavaScript stack trace.
fn mmdc_error(stderr: &str) -> &str {
    stderr.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("mmdc exited with an error")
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
    fn mmdc_on_path_is_preferred_over_builtin() {
        assert_eq!(choose_renderer(None, true), Renderer::MmdcThenBuiltin("mmdc"));
    }

    #[test]
    fn builtin_is_used_without_mmdc() {
        assert_eq!(choose_renderer(None, false), Renderer::Builtin);
    }

    #[test]
    fn mermaid_binary_is_used_alone() {
        assert_eq!(choose_renderer(Some("/opt/mmdc"), true), Renderer::Mmdc("/opt/mmdc"));
        assert_eq!(choose_renderer(Some("/opt/mmdc"), false), Renderer::Mmdc("/opt/mmdc"));
    }

    #[test]
    fn failing_mmdc_falls_back_to_builtin() {
        let img = render_mmdc_then_builtin("flowchart LR\n  A --> B", "katt-no-such-mmdc", Background::Dark).unwrap();
        assert!(img.to_rgba8().pixels().any(|p| p[3] == 255));
    }

    #[test]
    fn fallback_error_names_both_renderers() {
        let err = render_mmdc_then_builtin("this is not mermaid", "katt-no-such-mmdc", Background::Dark).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("katt-no-such-mmdc failed"), "{msg}");
        assert!(msg.contains("built-in renderer"), "{msg}");
    }

    #[test]
    fn mmdc_error_is_the_first_non_empty_line() {
        let stderr = "\nUnknownDiagramError: No diagram type detected\n\ndetectType (mermaid.js:1:2)\n    at x\n";
        assert_eq!(mmdc_error(stderr), "UnknownDiagramError: No diagram type detected");
        assert_eq!(mmdc_error("\n \n"), "mmdc exited with an error");
    }

    #[test]
    fn builtin_rejects_invalid_source() {
        assert!(render_builtin("this is not mermaid", Background::Dark).is_err());
    }
}
