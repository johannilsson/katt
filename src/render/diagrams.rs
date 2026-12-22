use anyhow::Result;
use image::DynamicImage;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use crate::render::Config;
use crate::render::images::render_dynamic_image;
use crate::render::svg::SvgResult;

/// Which kind of diagram (and so which renderer) a code block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagramKind {
    Mermaid,
    PlantUml,
}

/// Outcome of rendering one diagram: the image, or an error message.
pub type DiagramResult = std::result::Result<Rc<DynamicImage>, String>;

/// Rendered results that a document's re-renders share. Cloning shares the store.
pub struct RenderCache<K, V> {
    /// Each result, and whether it was used since the last `prune`.
    entries: Rc<RefCell<HashMap<K, (V, bool)>>>,
}

impl<K, V> Clone for RenderCache<K, V> {
    fn clone(&self) -> Self {
        Self { entries: Rc::clone(&self.entries) }
    }
}

impl<K, V> Default for RenderCache<K, V> {
    fn default() -> Self {
        Self { entries: Rc::default() }
    }
}

impl<K: Eq + Hash, V: Clone> RenderCache<K, V> {
    fn contains(&self, key: &K) -> bool {
        self.entries.borrow().contains_key(key)
    }

    fn insert(&self, key: K, value: V) {
        self.entries.borrow_mut().insert(key, (value, true));
    }

    /// The result for `key`, made with `render` if it isn't there yet.
    pub fn get_or_insert_with(&self, key: K, render: impl FnOnce() -> V) -> V {
        if let Some((value, used)) = self.entries.borrow_mut().get_mut(&key) {
            *used = true;
            return value.clone();
        }
        let value = render();
        self.insert(key, value.clone());
        value
    }

    /// Drop the results that weren't used since the last call.
    fn prune(&self) {
        self.entries.borrow_mut().retain(|_, (_, used)| std::mem::take(used));
    }
}

/// Rendered diagrams, keyed by kind and source text, and SVG files, keyed by
/// content and terminal width.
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
    diagrams: RenderCache<(DiagramKind, String), DiagramResult>,
    pub svgs: RenderCache<(String, u16), SvgResult>,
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
        self.diagrams.contains(&(kind, source.to_string()))
    }

    pub fn insert(&self, kind: DiagramKind, source: &str, result: DiagramResult) {
        self.diagrams.insert((kind, source.to_string()), result);
    }

    /// Return the cached result for `source`, rendering it with `render` on a
    /// miss. A failure is reported on stderr once, when it is first rendered.
    pub fn get_or_render(
        &self,
        kind: DiagramKind,
        source: &str,
        render: impl FnOnce() -> Result<DynamicImage>,
    ) -> DiagramResult {
        self.diagrams.get_or_insert_with((kind, source.to_string()), || {
            let result = render().map(Rc::new).map_err(|e| format!("{e:#}"));
            if let Err(e) = &result {
                eprintln!("katt: {} render failed: {e}", kind.name());
            }
            result
        })
    }

    /// Drop what the last render didn't use. Every edit of a file open in the
    /// pager is a new entry, so old versions would pile up otherwise.
    pub fn prune(&self) {
        self.diagrams.prune();
        self.svgs.prune();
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

/// Display a rendered diagram at its natural size, scaled down only if it is
/// wider than the terminal (see ADR-0003).
pub fn display_diagram(img: &DynamicImage, config: &Config) -> Result<String> {
    let cell_px = crate::terminal::cell_pixel_width().max(1);
    let natural_cols = (img.width() / cell_px).min(u16::MAX as u32) as u16;
    let display_cols = natural_cols.min(config.width);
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
    fn prune_keeps_only_what_was_used_since_the_last_one() {
        let cache = DiagramCache::default();
        cache.insert(DiagramKind::Mermaid, "old", Ok(Rc::new(tiny())));
        cache.insert(DiagramKind::Mermaid, "kept", Ok(Rc::new(tiny())));
        cache.prune();
        assert!(cache.contains(DiagramKind::Mermaid, "old"));

        cache.get_or_render(DiagramKind::Mermaid, "kept", || bail!("cached")).unwrap();
        cache.prune();
        assert!(!cache.contains(DiagramKind::Mermaid, "old"));
        assert!(cache.contains(DiagramKind::Mermaid, "kept"));
    }

    #[test]
    fn clones_share_the_cache() {
        let cache = DiagramCache::default();
        let clone = cache.clone();
        clone.insert(DiagramKind::PlantUml, "x", Err("bad".into()));
        assert!(cache.contains(DiagramKind::PlantUml, "x"));
    }
}
