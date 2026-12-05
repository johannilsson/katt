use anyhow::{bail, Context, Result};
use std::io::Write;
use std::process::{Command, Stdio};
use crate::render::Config;
use crate::render::images::render_dynamic_image;

/// Fence languages rendered as PlantUML diagrams.
pub fn is_plantuml_lang(lang: &str) -> bool {
    matches!(lang.to_ascii_lowercase().as_str(), "plantuml" | "puml")
}

/// Render a PlantUML diagram source string to a terminal image string.
/// Requires `plantuml` to be available on PATH (or `config.plantuml_binary`).
pub fn render_plantuml(source: &str, config: &Config) -> Result<String> {
    let binary = &config.plantuml_binary;
    if which(binary).is_err() {
        bail!("'{binary}' not found on PATH");
    }

    // `-pipe` reads the diagram from stdin and writes the PNG to stdout, so no
    // temp files are needed. PlantUML renders PNGs with its own Java2D font
    // stack and an opaque white background, so text stays readable on both
    // dark and light terminals. `-Sdpi=192` renders at 2× scale for HiDPI
    // terminals, matching the mermaid pipeline (see ADR-0003).
    let mut child = Command::new(binary)
        .args(["-tpng", "-pipe", "-charset", "UTF-8", "-Sdpi=192"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to run '{binary}'"))?;

    {
        let mut stdin = child.stdin.take().context("failed to open plantuml stdin")?;
        stdin
            .write_all(wrap_source(source).as_bytes())
            .context("failed to write PlantUML source")?;
    } // stdin dropped here so plantuml sees EOF

    let output = child
        .wait_with_output()
        .with_context(|| format!("failed to run '{binary}'"))?;

    // On a syntax error PlantUML still writes an "error" PNG but exits non-zero;
    // treat that as a failure so the source is shown instead.
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("plantuml failed: {}", stderr.trim());
    }

    let img = image::load_from_memory(&output.stdout)
        .context("failed to load PlantUML PNG output")?;

    let cell_px = crate::terminal::cell_pixel_width();
    let natural_cols = (img.width() / cell_px).min(u16::MAX as u32) as u16;
    let display_cols = natural_cols.min(config.width);
    render_dynamic_image(&img, config, Some(display_cols))
}

/// PlantUML needs `@startuml`/`@enduml` (or another `@startXXX` block). Many
/// markdown authors omit them inside a `plantuml` fence, so add them if absent.
fn wrap_source(source: &str) -> String {
    let has_start = source
        .lines()
        .any(|l| l.trim_start().to_ascii_lowercase().starts_with("@start"));
    if has_start {
        source.to_string()
    } else {
        format!("@startuml\n{}\n@enduml\n", source.trim_end())
    }
}

/// Check if the binary exists and is executable.
fn which(binary: &str) -> Result<()> {
    Command::new("which")
        .arg(binary)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| ())
        .context("plantuml not found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_plantuml_fence_languages() {
        assert!(is_plantuml_lang("plantuml"));
        assert!(is_plantuml_lang("puml"));
        assert!(is_plantuml_lang("PlantUML"));
        assert!(!is_plantuml_lang("mermaid"));
        assert!(!is_plantuml_lang("uml"));
        assert!(!is_plantuml_lang(""));
    }

    #[test]
    fn wraps_source_without_start_tag() {
        let wrapped = wrap_source("Alice -> Bob: hi\n");
        assert_eq!(wrapped, "@startuml\nAlice -> Bob: hi\n@enduml\n");
    }

    #[test]
    fn keeps_source_with_start_tag() {
        let src = "@startuml\nAlice -> Bob: hi\n@enduml\n";
        assert_eq!(wrap_source(src), src);
    }

    #[test]
    fn keeps_other_diagram_kinds() {
        let src = "  @startmindmap\n* root\n@endmindmap\n";
        assert_eq!(wrap_source(src), src);
    }

    #[test]
    fn missing_binary_is_an_error() {
        let config = Config {
            width: 80,
            images: true,
            mermaid: false,
            mermaid_binary: String::new(),
            plantuml: true,
            plantuml_binary: "mdcat-no-such-plantuml-binary".into(),
            theme: String::new(),
            image_protocol: None,
            kitty_store: None,
        };
        let err = render_plantuml("Alice -> Bob", &config).unwrap_err();
        assert!(err.to_string().contains("not found"));
    }
}
