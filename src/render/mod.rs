use anyhow::Result;
use std::cell::RefCell;
use std::rc::Rc;

use crate::input::{Source, SourceKind};

mod markdown;
mod code;
mod images;
mod diagrams;
mod mermaid;
mod plantuml;
mod plantuml_server;
mod links;
mod svg;

pub use markdown::render_document;
pub use code::parse_theme;
pub use diagrams::DiagramCache;
use diagrams::DiagramKind;

/// In-progress store that accumulates images captured during Kitty-pager rendering.
///
/// When `Config::kitty_store` is `Some`, `render_dynamic_image` stores RGBA data
/// here instead of emitting Kitty escape sequences, and returns a sentinel string
/// so that `build_kitty_document` can reconstruct the image positions.
pub struct KittyImageStore {
    pub images: Vec<crate::kitty_pager::KittyImage>,
    next_id: u32,
}

impl KittyImageStore {
    pub fn new() -> Self {
        Self { images: Vec::new(), next_id: 1 }
    }

    /// Add an image and return its assigned ID.
    pub fn push(
        &mut self,
        rgba_data: Vec<u8>,
        pixel_width: u32,
        pixel_height: u32,
        display_cols: Option<u16>,
    ) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.images.push(crate::kitty_pager::KittyImage {
            id,
            rgba_data,
            pixel_width,
            pixel_height,
            display_cols,
        });
        id
    }
}

/// Rendering configuration passed through the pipeline.
#[derive(Clone)]
pub struct Config {
    pub width: u16,
    pub images: bool,
    pub mermaid: bool,
    /// Render Mermaid with this `mmdc` instead of the built-in renderer.
    pub mermaid_binary: Option<String>,
    pub plantuml: bool,
    pub plantuml_binary: String,
    /// Base URL of a PlantUML server to render with before trying `plantuml`.
    pub plantuml_server: Option<String>,
    pub theme: String,
    /// The terminal background; Mermaid diagrams are drawn to match it.
    pub background: crate::terminal::Background,
    pub image_protocol: Option<String>,
    /// When `Some`, images are captured into the store instead of being encoded
    /// as escape sequences.  Used by the Kitty pager path.
    pub kitty_store: Option<Rc<RefCell<KittyImageStore>>>,
    /// Rendered mermaid/PlantUML diagrams, shared by every clone of this
    /// config so re-renders (pager resize, file change) reuse them.
    pub diagram_cache: DiagramCache,
}

#[cfg(test)]
impl Config {
    /// A config with images and diagrams off.
    pub fn for_tests(width: u16) -> Self {
        Self {
            width,
            images: false,
            mermaid: false,
            mermaid_binary: None,
            plantuml: false,
            plantuml_binary: String::new(),
            plantuml_server: None,
            theme: String::new(),
            background: crate::terminal::Background::Dark,
            image_protocol: None,
            kitty_store: None,
            diagram_cache: Default::default(),
        }
    }
}

/// Render all sources to a single ANSI string.
/// Multiple files are separated by a dim header line. An image doesn't say
/// which file it is, so among several files it gets a header even if first.
pub fn render_all(sources: &[Source], config: &Config) -> Result<String> {
    let mut output = String::new();

    // All PlantUML files together, so the JVM starts once.
    if config.plantuml {
        let diagrams: Vec<String> = sources
            .iter()
            .filter(|s| s.kind() == SourceKind::PlantUml)
            .flat_map(|s| plantuml::split_diagrams(&diagram_text(&s.content)))
            .collect();
        plantuml::prerender(&diagrams, config);
    }

    for (i, source) in sources.iter().enumerate() {
        if i > 0 || (sources.len() > 1 && source.kind() != SourceKind::Markdown) {
            // Separator between files
            output.push_str(&separator(&source.name, config.width as usize));
        }

        if let Some(reason) = &source.stale {
            output.push_str(&format!("\x1b[2m[{reason}; showing the last version]\x1b[0m\n\n"));
        }
        output.push_str(&render_source(source, config)?);
    }

    config.diagram_cache.prune();
    Ok(output)
}

/// Render one source by its kind.
fn render_source(source: &Source, config: &Config) -> Result<String> {
    let blocks = match source.kind() {
        SourceKind::Markdown => {
            return render_document(&source.content, source.base_dir.as_deref(), config);
        }
        SourceKind::Svg => vec![svg::render_svg_file(&source.name, &source.content, config)],
        SourceKind::Mermaid => {
            let code = diagram_text(&source.content);
            vec![if config.mermaid {
                markdown::render_diagram(DiagramKind::Mermaid, &code, config, 0)
            } else {
                markdown::render_code_block(&code, "mermaid", config, 0)
            }]
        }
        SourceKind::PlantUml => {
            let code = diagram_text(&source.content);
            if config.plantuml {
                plantuml::split_diagrams(&code)
                    .iter()
                    .map(|diagram| markdown::render_diagram(DiagramKind::PlantUml, diagram, config, 0))
                    .collect()
            } else {
                vec![markdown::render_code_block(&code, "plantuml", config, 0)]
            }
        }
    };
    // End each with a blank line, like the blocks of a document.
    Ok(blocks
        .into_iter()
        .map(|block| if block.ends_with("\n\n") { block } else { block + "\n" })
        .collect())
}

/// A diagram file's text as a code block in a document would have it: without
/// a byte order mark or terminal control characters.
fn diagram_text(content: &str) -> String {
    markdown::sanitize_control_chars(content.trim_start_matches('\u{feff}'))
}

/// Dim separator line naming the next source, sized to the terminal width.
/// Width is measured in characters, not bytes, so non-ASCII names line up.
fn separator(name: &str, width: usize) -> String {
    let header = format!(" {name} ");
    let dashes = "─".repeat((width.saturating_sub(header.chars().count()) / 2).max(4));
    format!("\x1b[2m{dashes}{header}{dashes}\x1b[0m\n\n")
}

/// Build a `KittyDocument` from a rendered ANSI string and the image store.
///
/// The `rendered` string contains sentinel tokens of the form
/// `\x00KITTY:{id}:{cols}:{pw}:{ph}\x00\n` at the position of each image.
/// This function splits the string on those sentinels and builds a
/// `Vec<DocItem>` interleaving text and image items.
pub fn build_kitty_document(
    rendered: &str,
    store: &KittyImageStore,
) -> crate::kitty_pager::KittyDocument {
    use crate::kitty_pager::{DocItem, KittyDocument};

    let mut items = Vec::new();
    let mut remaining = rendered;

    while let Some(start) = remaining.find("\x00KITTY:") {
        // Text before the sentinel.
        let text_part = &remaining[..start];
        if !text_part.is_empty() {
            items.push(DocItem::Text(text_part.to_string()));
        }

        // Find the closing \x00 after "KITTY:..."
        let after_marker = &remaining[start + 1..]; // skip the opening \x00
        if let Some(end) = after_marker.find('\x00') {
            let sentinel = &after_marker[..end]; // "KITTY:{id}:{cols}:{pw}:{ph}"
            remaining = &after_marker[end + 1..]; // skip closing \x00
            // Skip the trailing newline emitted by the sentinel format.
            if remaining.starts_with('\n') {
                remaining = &remaining[1..];
            }

            if let Some(img) = parse_sentinel(sentinel, store) {
                items.push(DocItem::Image(img));
            }
        } else {
            break;
        }
    }

    if !remaining.is_empty() {
        items.push(DocItem::Text(remaining.to_string()));
    }

    KittyDocument { items }
}

fn parse_sentinel(sentinel: &str, store: &KittyImageStore) -> Option<crate::kitty_pager::KittyImage> {
    // sentinel = "KITTY:{id}:{cols}:{pw}:{ph}"
    let rest = sentinel.strip_prefix("KITTY:")?;
    let mut parts = rest.splitn(4, ':');
    let id: u32 = parts.next()?.parse().ok()?;
    let cols: u16 = parts.next()?.parse().ok()?;

    let img = store.images.iter().find(|i| i.id == id)?;
    Some(crate::kitty_pager::KittyImage {
        id: img.id,
        rgba_data: img.rgba_data.clone(),
        pixel_width: img.pixel_width,
        pixel_height: img.pixel_height,
        display_cols: if cols == 0 { None } else { Some(cols) },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separator_counts_chars_not_bytes() {
        // "ååååå" is 5 chars but 10 bytes; both lines must have equal visible width.
        let ascii = separator("aaaaa", 40);
        let wide = separator("ååååå", 40);
        let count = |s: &str| s.chars().filter(|c| *c == '─').count();
        assert_eq!(count(&ascii), count(&wide));
    }

    #[test]
    fn separator_has_minimum_dashes() {
        let s = separator("a-very-long-file-name.md", 10);
        assert_eq!(s.chars().filter(|c| *c == '─').count(), 8);
    }

    #[test]
    fn separator_fits_on_one_line() {
        for name in ["a.svg", "ab.svg", "some/longer/path.svg"] {
            let line = separator(name, 60);
            let visible = line.trim_start_matches("\x1b[2m").trim_end().trim_end_matches("\x1b[0m");
            assert!((59..=60).contains(&visible.chars().count()), "{visible:?}");
        }
    }

    fn source(name: &str, content: &str) -> Source {
        Source {
            name: name.into(),
            content: content.into(),
            base_dir: None,
            path: Some(name.into()),
            stale: None,
        }
    }

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="80"><rect width="160" height="80" fill="#ff0000"/></svg>"##;

    #[test]
    fn several_images_are_all_named_and_one_is_not() {
        let config = Config::for_tests(40);
        let (a, b) = (separator("a.svg", 40), separator("b.svg", 40));
        let both = render_all(&[source("a.svg", SVG), source("b.svg", SVG)], &config).unwrap();
        assert!(both.starts_with(&a), "{both:?}");
        assert!(both.contains(&b), "{both:?}");
        let one = render_all(&[source("a.svg", SVG)], &config).unwrap();
        assert!(!one.contains('─'), "{one:?}");
    }

    #[test]
    fn a_leading_markdown_file_has_no_header() {
        let config = Config::for_tests(40);
        let out = render_all(&[source("a.md", "hi"), source("b.md", "ho")], &config).unwrap();
        assert!(!out.contains("a.md") && out.contains("b.md"), "{out:?}");
    }

    #[test]
    fn a_broken_svg_leaves_the_others() {
        let store = Rc::new(RefCell::new(KittyImageStore::new()));
        let config = Config { images: true, kitty_store: Some(Rc::clone(&store)), ..Config::for_tests(40) };
        let out = render_all(&[source("a.svg", "<svg"), source("b.svg", SVG)], &config).unwrap();
        assert!(out.contains("SVG not rendered"), "{out:?}");
        assert_eq!(store.borrow().images.len(), 1);
    }

    #[test]
    fn mermaid_files_are_drawn_or_shown_as_code() {
        let file = source("a.mmd", "\u{feff}flowchart LR\n  A --> B\n");
        let off = render_all(std::slice::from_ref(&file), &Config::for_tests(40)).unwrap();
        assert!(off.contains("mermaid") && off.contains("flowchart LR"), "{off:?}");

        let store = Rc::new(RefCell::new(KittyImageStore::new()));
        let config = Config { mermaid: true, kitty_store: Some(Rc::clone(&store)), ..Config::for_tests(40) };
        let on = render_all(&[file], &config).unwrap();
        assert_eq!(store.borrow().images.len(), 1, "{on:?}");
        assert!(on.ends_with("\n\n"));
    }

    #[test]
    fn each_diagram_of_a_plantuml_file_is_rendered() {
        let file = source("a.puml", "@startuml\nA -> B\n@enduml\n@startuml\nC -> D\n@enduml\n");
        let config = Config {
            plantuml: true,
            plantuml_binary: "katt-no-such-plantuml-binary".into(),
            ..Config::for_tests(80)
        };
        let out = render_all(&[file], &config).unwrap();
        assert_eq!(out.matches("Install plantuml").count(), 2, "{out:?}");
    }

    #[test]
    fn diagram_files_cannot_inject_escape_sequences() {
        let files = [source("a.mmd", "x\x1b[2Jy"), source("a.puml", "x\x1b[2Jy")];
        let out = render_all(&files, &Config::for_tests(80)).unwrap();
        assert!(!out.contains("\x1b[2J"), "{out:?}");
    }

    #[test]
    fn a_stale_source_says_so_above_its_last_content() {
        let mut file = source("a.md", "old text");
        file.stale = Some("failed to read 'a.md'".into());
        let out = render_all(&[file], &Config::for_tests(80)).unwrap();
        let notice = out.find("failed to read 'a.md'; showing the last version").unwrap();
        assert!(notice < out.find("old text").unwrap(), "{out:?}");
    }

    fn make_store_with_image()-> KittyImageStore {
        let mut store = KittyImageStore::new();
        store.push(vec![0u8; 4 * 10 * 10], 10, 10, Some(20));
        store
    }

    #[test]
    fn build_kitty_document_text_only() {
        let store = KittyImageStore::new();
        let doc = build_kitty_document("hello\nworld", &store);
        assert_eq!(doc.items.len(), 1);
        match &doc.items[0] {
            crate::kitty_pager::DocItem::Text(s) => assert_eq!(s, "hello\nworld"),
            _ => panic!("expected Text"),
        }
    }

    #[test]
    fn build_kitty_document_parses_sentinel() {
        let store = make_store_with_image();
        // The image was assigned id=1, cols=20.
        let rendered = "before\n\x00KITTY:1:20:10:10\x00\nafter";
        let doc = build_kitty_document(rendered, &store);
        assert_eq!(doc.items.len(), 3);
        match &doc.items[0] {
            crate::kitty_pager::DocItem::Text(s) => assert_eq!(s, "before\n"),
            _ => panic!("expected Text"),
        }
        match &doc.items[1] {
            crate::kitty_pager::DocItem::Image(img) => {
                assert_eq!(img.id, 1);
                assert_eq!(img.display_cols, Some(20));
            }
            _ => panic!("expected Image"),
        }
        match &doc.items[2] {
            crate::kitty_pager::DocItem::Text(s) => assert_eq!(s, "after"),
            _ => panic!("expected Text"),
        }
    }

    #[test]
    fn build_kitty_document_zero_cols_means_none() {
        let mut store = KittyImageStore::new();
        store.push(vec![0u8; 4], 1, 1, None);
        let rendered = "\x00KITTY:1:0:1:1\x00\n";
        let doc = build_kitty_document(rendered, &store);
        assert_eq!(doc.items.len(), 1);
        match &doc.items[0] {
            crate::kitty_pager::DocItem::Image(img) => assert_eq!(img.display_cols, None),
            _ => panic!("expected Image"),
        }
    }
}
