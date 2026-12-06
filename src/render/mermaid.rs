use anyhow::{bail, Context, Result};
use std::process::Command;
use image::DynamicImage;
use crate::render::Config;
use crate::terminal::Background;

/// Fence languages rendered as Mermaid diagrams. Case-insensitive, like
/// `plantuml::is_plantuml_lang`, so a ` ```Mermaid ` fence is a diagram too.
pub fn is_mermaid_lang(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("mermaid")
}

/// Render a Mermaid diagram source string to an image.
/// Requires `mmdc` (mermaid-cli) to be available on PATH.
pub fn render_mermaid(source: &str, config: &Config) -> Result<DynamicImage> {
    // Check if mmdc is available
    let mmdc = &config.mermaid_binary;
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
            "-t", mermaid_theme(config.background),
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
}
