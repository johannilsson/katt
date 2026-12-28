use anyhow::{Context, Result};
use image::DynamicImage;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::process::Command;
use std::rc::Rc;

use crate::render::Config;
use crate::render::images::render_dynamic_image;

/// Which kind of diagram (and so which renderer) a code block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagramKind {
    Mermaid,
    PlantUml,
}

/// Outcome of rendering one diagram: the image, or an error message.
pub type DiagramResult = std::result::Result<Rc<DynamicImage>, String>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct DiagramKey {
    kind: DiagramKind,
    source: String,
}

impl DiagramKey {
    fn new(kind: DiagramKind, source: &str) -> Self {
        Self { kind, source: source.to_string() }
    }
}

/// Rendered diagrams, keyed by kind and source text.
///
/// Rendering a diagram can mean starting an external process (`mmdc`, or a
/// JVM for `plantuml`), which is slow. The pager re-renders the whole document on
/// every resize or file change, so results are kept here and only new or
/// edited diagrams are rendered again. Failures are kept too, so a broken
/// diagram is reported once rather than on every re-render.
///
/// Cloning is cheap and shares the same store, so every `Config` cloned from
/// the original sees the same cache.
#[derive(Clone, Default)]
pub struct DiagramCache {
    entries: Rc<RefCell<HashMap<DiagramKey, DiagramResult>>>,
    /// Set once the PlantUML server has proved unreachable, so later diagrams
    /// go straight to the local `plantuml` instead of waiting on it again.
    plantuml_server_down: Rc<Cell<bool>>,
}

impl DiagramCache {
    pub fn plantuml_server_down(&self) -> bool {
        self.plantuml_server_down.get()
    }

    pub fn set_plantuml_server_down(&self) {
        self.plantuml_server_down.set(true);
    }

    pub fn contains(&self, kind: DiagramKind, source: &str) -> bool {
        self.entries.borrow().contains_key(&DiagramKey::new(kind, source))
    }

    /// Cache the outcome of rendering `source`. A failure is reported on stderr
    /// here, so once per diagram.
    pub fn insert(&self, kind: DiagramKind, source: &str, result: DiagramResult) {
        if let Err(e) = &result {
            eprintln!("katt: {} render failed: {e}", kind.name());
        }
        self.entries.borrow_mut().insert(DiagramKey::new(kind, source), result);
    }

    /// Return the cached result for `source`, rendering it with `render` on a
    /// miss.
    pub fn get_or_render(
        &self,
        kind: DiagramKind,
        source: &str,
        render: impl FnOnce() -> Result<DynamicImage>,
    ) -> DiagramResult {
        if let Some(result) = self.entries.borrow().get(&DiagramKey::new(kind, source)) {
            return result.clone();
        }
        let result = render().map(Rc::new).map_err(|e| format!("{e:#}"));
        self.insert(kind, source, result.clone());
        result
    }
}

impl DiagramKind {
    fn name(self) -> &'static str {
        match self {
            DiagramKind::Mermaid => "mermaid",
            DiagramKind::PlantUml => "plantuml",
        }
    }
}

/// Check that a renderer's `binary` exists and is executable.
pub fn ensure_available(binary: &str) -> Result<()> {
    Command::new("which")
        .arg(binary)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| ())
        .with_context(|| format!("'{binary}' not found on PATH"))
}

/// Display a rendered diagram at its natural size, scaled down only if it is
/// wider than the terminal (see ADR-0003). It takes at least one column.
pub fn display_diagram(img: &DynamicImage, config: &Config) -> Result<String> {
    let natural_cols = img.width() / crate::terminal::cell_size().width();
    let display_cols = natural_cols.clamp(1, u32::from(config.width.max(1))) as u16;
    render_dynamic_image(img, config, Some(display_cols))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use std::cell::Cell;

    fn tiny() -> DynamicImage {
        DynamicImage::new_rgba8(2, 2)
    }

    #[test]
    fn renders_once_per_source() {
        let cache = DiagramCache::default();
        let calls = Cell::new(0);
        for _ in 0..3 {
            let r = cache.get_or_render(DiagramKind::PlantUml, "A -> B", || {
                calls.set(calls.get() + 1);
                Ok(tiny())
            });
            assert!(r.is_ok());
        }
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn failures_are_cached() {
        let cache = DiagramCache::default();
        let calls = Cell::new(0);
        for _ in 0..2 {
            let r = cache.get_or_render(DiagramKind::Mermaid, "graph TD", || {
                calls.set(calls.get() + 1);
                bail!("boom")
            });
            assert_eq!(r.unwrap_err(), "boom");
        }
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn kinds_and_sources_are_separate_keys() {
        let cache = DiagramCache::default();
        cache.insert(DiagramKind::Mermaid, "x", Ok(Rc::new(tiny())));
        assert!(cache.contains(DiagramKind::Mermaid, "x"));
        assert!(!cache.contains(DiagramKind::PlantUml, "x"));
        assert!(!cache.contains(DiagramKind::Mermaid, "y"));
    }

    #[test]
    fn clones_share_the_cache() {
        let cache = DiagramCache::default();
        let clone = cache.clone();
        clone.insert(DiagramKind::PlantUml, "x", Err("bad".into()));
        assert!(cache.contains(DiagramKind::PlantUml, "x"));
    }
}
