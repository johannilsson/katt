use std::cell::RefCell;
use std::rc::Rc;

use crate::ansi;
use crate::input::Source;
use crate::kitty_pager::{DocItem, KittyDocument, KittyImage};
use crate::terminal::{Background, ImageProtocol};

mod markdown;
mod code;
mod images;
mod diagrams;
mod mermaid;
mod plantuml;
mod plantuml_server;
mod links;
#[cfg(feature = "annotations")]
pub mod annotations;

pub use markdown::render_document;
pub use code::parse_theme;
pub use diagrams::DiagramCache;

/// In-progress store that accumulates images captured during Kitty-pager rendering.
///
/// With `ImageOutput::Store`, `render_dynamic_image` stores RGBA data
/// here instead of emitting Kitty escape sequences, and returns a sentinel string
/// so that `build_kitty_document` can reconstruct the image positions.
pub struct KittyImageStore {
    pub images: Vec<KittyImage>,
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
        self.images.push(KittyImage {
            id,
            rgba_data,
            pixel_width,
            pixel_height,
            display_cols,
        });
        id
    }

    /// The image whose id a sentinel gives as `id`.
    fn get(&self, id: &str) -> Option<&KittyImage> {
        let id: u32 = id.parse().ok()?;
        self.images.iter().find(|image| image.id == id)
    }
}

/// Where rendered images go.
#[derive(Clone)]
pub enum ImageOutput {
    /// Into the text, as this protocol's escape sequences.
    Terminal(ImageProtocol),
    /// Into the store, with a sentinel in the text. Used by the Kitty pager.
    Store(Rc<RefCell<KittyImageStore>>),
}

/// What renders Mermaid diagrams.
#[derive(Clone, Debug, PartialEq)]
pub enum MermaidRenderer {
    BuiltIn,
    /// This `mmdc` binary.
    Mmdc(String),
}

/// What renders PlantUML diagrams.
#[derive(Clone, Debug, PartialEq)]
pub struct PlantUml {
    /// The local `plantuml`.
    pub binary: String,
    /// Base URL of a PlantUML server to try before `binary`.
    pub server: Option<String>,
}

/// Rendering configuration passed through the pipeline.
#[derive(Clone)]
pub struct Config {
    pub width: u16,
    pub images: bool,
    /// `None` shows Mermaid diagrams as their source.
    pub mermaid: Option<MermaidRenderer>,
    /// `None` shows PlantUML diagrams as their source.
    pub plantuml: Option<PlantUml>,
    /// Name of the syntax highlighting theme, one that `parse_theme` accepts.
    pub theme: String,
    /// The terminal background; diagrams are drawn to match it.
    pub background: Background,
    pub image_output: ImageOutput,
    /// Draw each file's pending Folio annotations over it (`--annotations`).
    #[cfg(feature = "annotations")]
    pub annotations: bool,
    /// The annotations of the document being rendered, set per source by `render_all`.
    #[cfg(feature = "annotations")]
    pub overlay: Option<Rc<annotations::Overlay>>,
    /// Rendered mermaid/PlantUML diagrams, shared by every clone of this
    /// config so re-renders (pager resize, file change) reuse them.
    pub diagram_cache: DiagramCache,
}

#[cfg(test)]
impl Config {
    /// Text only, on a dark terminal of `width` columns: no images, and
    /// diagrams as their source.
    fn text_only(width: u16) -> Self {
        Self {
            width,
            images: false,
            mermaid: None,
            plantuml: None,
            theme: "base16-ocean.dark".to_string(),
            background: Background::Dark,
            image_output: ImageOutput::Terminal(ImageProtocol::Blocks),
            #[cfg(feature = "annotations")]
            annotations: false,
            #[cfg(feature = "annotations")]
            overlay: None,
            diagram_cache: DiagramCache::default(),
        }
    }
}

/// The pending annotations of `source`, when `--annotations` is on and it is
/// a file with a sidecar. A sidecar that can't be read is reported, not fatal.
#[cfg(feature = "annotations")]
fn load_overlay(source: &Source, config: &Config) -> Option<Rc<annotations::Overlay>> {
    let path = source.path.as_deref().filter(|_| config.annotations)?;
    match annotations::Overlay::load(path, &source.content) {
        Ok(overlay) => overlay.map(Rc::new),
        Err(e) => {
            eprintln!("katt: cannot read annotations for {}: {e}", source.name);
            None
        }
    }
}

/// Render all sources to a single ANSI string.
/// Multiple files are separated by a dim header line.
pub fn render_all(sources: &[Source], config: &Config) -> String {
    let mut output = String::new();

    for (i, source) in sources.iter().enumerate() {
        if i > 0 {
            // Separator between files
            output.push_str(&separator(&source.name, usize::from(config.width)));
        }

        #[cfg(feature = "annotations")]
        let config = &Config { overlay: load_overlay(source, config), ..config.clone() };
        output.push_str(&render_document(&source.content, source.base_dir.as_deref(), config));
    }

    output
}

/// Dim separator line naming the next source, sized to the terminal width.
/// Width is measured in characters, not bytes, so non-ASCII names line up.
fn separator(name: &str, width: usize) -> String {
    let header = format!(" {name} ");
    let dashes = "─".repeat(width.saturating_sub(header.chars().count() + 2).max(4));
    let line = ansi::styled(ansi::DIM, format!("{dashes}{header}{dashes}"));
    format!("{line}\n\n")
}

/// Opens and closes a sentinel. Documents can't hold it: control characters are
/// replaced before they are parsed.
const SENTINEL_START: &str = "\x00KITTY:";
const SENTINEL_END: &str = "\x00\n";

/// Marks the place of the stored image `id` in rendered text.
fn image_sentinel(id: u32) -> String {
    format!("{SENTINEL_START}{id}{SENTINEL_END}")
}

/// Build a `KittyDocument` from a rendered ANSI string and the image store.
///
/// Splits the string on the sentinels that `image_sentinel` makes, and puts
/// the image each one names in its place.
pub fn build_kitty_document(rendered: &str, store: &KittyImageStore) -> KittyDocument {
    let mut items = Vec::new();
    let push_text = |items: &mut Vec<DocItem>, text: &str| {
        if !text.is_empty() {
            items.push(DocItem::Text(text.to_string()));
        }
    };

    let mut remaining = rendered;
    while let Some((text, rest)) = remaining.split_once(SENTINEL_START) {
        let Some((id, rest)) = rest.split_once(SENTINEL_END) else {
            break;
        };
        push_text(&mut items, text);
        items.extend(store.get(id).cloned().map(DocItem::Image));
        remaining = rest;
    }
    push_text(&mut items, remaining);

    KittyDocument { items }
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

    fn make_store_with_image() -> KittyImageStore {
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
            DocItem::Text(s) => assert_eq!(s, "hello\nworld"),
            DocItem::Image(_) => panic!("expected Text"),
        }
    }

    #[test]
    fn build_kitty_document_parses_sentinel() {
        let store = make_store_with_image();
        // The image was assigned id=1, cols=20.
        let rendered = format!("before\n{}after", image_sentinel(1));
        let doc = build_kitty_document(&rendered, &store);
        assert_eq!(doc.items.len(), 3);
        match &doc.items[0] {
            DocItem::Text(s) => assert_eq!(s, "before\n"),
            DocItem::Image(_) => panic!("expected Text"),
        }
        match &doc.items[1] {
            DocItem::Image(img) => {
                assert_eq!(img.id, 1);
                assert_eq!(img.display_cols, Some(20));
            }
            DocItem::Text(_) => panic!("expected Image"),
        }
        match &doc.items[2] {
            DocItem::Text(s) => assert_eq!(s, "after"),
            DocItem::Image(_) => panic!("expected Text"),
        }
    }

    #[test]
    fn build_kitty_document_keeps_an_image_at_natural_size() {
        let mut store = KittyImageStore::new();
        store.push(vec![0u8; 4], 1, 1, None);
        let doc = build_kitty_document(&image_sentinel(1), &store);
        assert_eq!(doc.items.len(), 1);
        match &doc.items[0] {
            DocItem::Image(img) => assert_eq!(img.display_cols, None),
            DocItem::Text(_) => panic!("expected Image"),
        }
    }
}
