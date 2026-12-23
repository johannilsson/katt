//! Change detection for the pager: while paging, the markdown files (and, with
//! `--annotations`, their Folio sidecars) are polled so edits show up live.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::input::{self, Source};

/// How often the pagers check for changes while idle.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// What identifies a version of a file. Editors, and Folio, save by renaming a
/// temp file over the original, which changes both, so mtime and length are enough.
#[derive(PartialEq)]
struct Stamp {
    modified: SystemTime,
    len: u64,
}

struct WatchedFile {
    path: PathBuf,
    /// The version last seen; `None` while the file can't be read.
    stamp: Option<Stamp>,
}

/// Which files a view of some sources is kept in step with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watched {
    Sources,
    /// The sources, and the Folio sidecar of each, which may not exist yet.
    #[cfg(feature = "annotations")]
    SourcesAndSidecars,
}

impl Watched {
    fn paths(self, source: &Path) -> Vec<PathBuf> {
        match self {
            Self::Sources => vec![source.to_path_buf()],
            #[cfg(feature = "annotations")]
            Self::SourcesAndSidecars => vec![source.to_path_buf(), folio::location::folio_path(source)],
        }
    }
}

pub struct Watcher {
    files: Vec<WatchedFile>,
}

impl Watcher {
    pub fn new(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let files = paths
            .into_iter()
            .map(|path| WatchedFile { stamp: Stamp::of(&path), path })
            .collect();
        Self { files }
    }

    /// Watches the files that `watched` names for every file source. `None`
    /// when there is nothing to watch, e.g. only stdin.
    pub fn for_sources(sources: &[Source], watched: Watched) -> Option<Self> {
        let paths: Vec<PathBuf> =
            sources.iter().filter_map(|s| s.path.as_deref()).flat_map(|p| watched.paths(p)).collect();
        (!paths.is_empty()).then(|| Self::new(paths))
    }

    /// Whether any watched file changed since the last call.
    pub fn changed(&mut self) -> bool {
        let mut changed = false;
        for file in &mut self.files {
            let new = Stamp::of(&file.path);
            if new != file.stamp {
                file.stamp = new;
                changed = true;
            }
        }
        changed
    }
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self { modified: meta.modified().ok()?, len: meta.len() })
    }
}

/// The width a paged document is rendered at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidthMode {
    /// As `--width` says, whatever the size of the terminal.
    Pinned,
    /// The terminal's width, followed as it is resized.
    FollowsTerminal,
}

/// The sources on screen in a pager, kept in step with their files and with
/// the width of the terminal.
pub struct LiveView {
    sources: Vec<Source>,
    watcher: Option<Watcher>,
    width_mode: WidthMode,
    rendered_width: u16,
}

impl LiveView {
    /// Starts watching `sources`, which are about to be rendered at `width`.
    pub fn new(sources: Vec<Source>, width: u16, width_mode: WidthMode, watched: Watched) -> Self {
        Self { watcher: Watcher::for_sources(&sources, watched), sources, width_mode, rendered_width: width }
    }

    /// What `render` makes of the sources as they are now.
    pub fn render<T>(&self, render: impl FnOnce(&[Source], u16) -> T) -> T {
        render(&self.sources, self.rendered_width)
    }

    /// Render again if a file changed or the terminal was resized. `None` when
    /// what is on screen is still current, or a changed file can't be read.
    pub fn refresh<T>(&mut self, terminal_width: u16, render: impl FnOnce(&[Source], u16) -> T) -> Option<T> {
        let file_changed = self.watcher.as_mut().is_some_and(Watcher::changed);
        let width = match self.width_mode {
            WidthMode::Pinned => self.rendered_width,
            WidthMode::FollowsTerminal => terminal_width.max(1),
        };
        if !file_changed && width == self.rendered_width {
            return None;
        }
        if file_changed {
            input::reload(&mut self.sources).ok()?;
        }
        self.rendered_width = width;
        Some(self.render(render))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_files_report_no_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();

        let mut w = Watcher::new([path]);
        assert!(!w.changed());
        assert!(!w.changed());
    }

    #[test]
    fn a_rewritten_file_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();

        let mut w = Watcher::new([path.clone()]);
        // A different length is enough even when the mtime granularity is coarse.
        fs::write(&path, "one two").unwrap();
        assert!(w.changed());
        assert!(!w.changed());
    }

    #[test]
    fn a_file_appearing_or_disappearing_is_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");

        let mut w = Watcher::new([path.clone()]);
        assert!(!w.changed());
        fs::write(&path, "{}").unwrap();
        assert!(w.changed());
        fs::remove_file(&path).unwrap();
        assert!(w.changed());
    }

    fn source(path: Option<PathBuf>) -> Source {
        Source { name: "x".into(), content: String::new(), base_dir: None, path }
    }

    #[test]
    fn for_sources_watches_the_file_sources() {
        let dir = tempfile::tempdir().unwrap();
        let md = dir.path().join("a.md");
        fs::write(&md, "x").unwrap();

        let mut w = Watcher::for_sources(&[source(Some(md.clone())), source(None)], Watched::Sources).unwrap();
        assert_eq!(w.files.len(), 1);
        assert!(!w.changed());
        fs::write(&md, "changed").unwrap();
        assert!(w.changed());
    }

    #[cfg(feature = "annotations")]
    #[test]
    fn for_sources_watches_files_and_their_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let md = dir.path().join("a.md");
        fs::write(&md, "x").unwrap();

        let mut w = Watcher::for_sources(&[source(Some(md.clone()))], Watched::SourcesAndSidecars).unwrap();
        assert_eq!(w.files.len(), 2);
        assert!(!w.changed());
        // The sidecar lives under a `.folio` directory that may not exist yet.
        let sidecar = folio::location::folio_path(&md);
        fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
        fs::write(sidecar, "{}").unwrap();
        assert!(w.changed());
    }

    /// The content and width a refresh renders, for a view of one file.
    fn refreshed(view: &mut LiveView, terminal_width: u16) -> Option<(String, u16)> {
        view.refresh(terminal_width, |sources, width| (sources[0].content.clone(), width))
    }

    fn view_of(path: &Path, width: u16, mode: WidthMode) -> LiveView {
        LiveView::new(input::collect(&[path.to_path_buf()]).unwrap(), width, mode, Watched::Sources)
    }

    #[test]
    fn a_view_follows_the_terminal_width() {
        let mut view = LiveView::new(vec![source(None)], 80, WidthMode::FollowsTerminal, Watched::Sources);
        assert_eq!(refreshed(&mut view, 80), None);
        assert_eq!(refreshed(&mut view, 120), Some((String::new(), 120)));
        assert_eq!(refreshed(&mut view, 120), None);
        assert_eq!(refreshed(&mut view, 60), Some((String::new(), 60)));
        // A terminal that reports no width still gets a column.
        assert_eq!(refreshed(&mut view, 0), Some((String::new(), 1)));
    }

    #[test]
    fn a_pinned_view_ignores_the_terminal_width() {
        let mut view = LiveView::new(vec![source(None)], 50, WidthMode::Pinned, Watched::Sources);
        assert_eq!(refreshed(&mut view, 120), None);
        assert_eq!(view.render(|_, width| width), 50);
    }

    #[test]
    fn a_view_is_rendered_again_when_its_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut pinned = view_of(&path, 50, WidthMode::Pinned);
        let mut following = view_of(&path, 50, WidthMode::FollowsTerminal);

        fs::write(&path, "one two").unwrap();
        assert_eq!(refreshed(&mut pinned, 120), Some(("one two".to_string(), 50)));
        assert_eq!(refreshed(&mut following, 120), Some(("one two".to_string(), 120)));
        assert_eq!(refreshed(&mut pinned, 120), None);

        // While the file can't be read, the last version stays on screen.
        fs::remove_file(&path).unwrap();
        assert_eq!(refreshed(&mut pinned, 120), None);
        assert_eq!(pinned.render(|sources, _| sources[0].content.clone()), "one two");
    }

    #[test]
    fn for_sources_has_nothing_to_watch_for_stdin() {
        assert!(Watcher::for_sources(&[source(None)], Watched::Sources).is_none());
    }
}
