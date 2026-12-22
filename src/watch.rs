//! Change detection for the pager: while paging, the files shown are polled
//! so edits made to them show up live.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::input::Source;

/// How often the pagers check for changes while idle.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// What identifies a version of a file. Editors that save by renaming a temp
/// file over the original change both, so mtime and length are enough.
type Stamp = Option<(SystemTime, u64)>;

pub struct Watcher {
    files: Vec<(PathBuf, Stamp)>,
}

impl Watcher {
    pub fn new(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let files = paths
            .into_iter()
            .map(|p| {
                let stamp = stamp(&p);
                (p, stamp)
            })
            .collect();
        Self { files }
    }

    /// Watches every file source. `None` when there is nothing to watch,
    /// e.g. only stdin.
    pub fn for_sources(sources: &[Source]) -> Option<Self> {
        let paths: Vec<PathBuf> = sources.iter().filter_map(|s| s.path.clone()).collect();
        (!paths.is_empty()).then(|| Self::new(paths))
    }

    /// Whether any watched file changed since the last call.
    pub fn changed(&mut self) -> bool {
        let mut changed = false;
        for (path, old) in &mut self.files {
            let new = stamp(path);
            if new != *old {
                *old = new;
                changed = true;
            }
        }
        changed
    }
}

fn stamp(path: &Path) -> Stamp {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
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
        Source { name: "x".into(), content: String::new(), base_dir: None, path, stale: None }
    }

    #[test]
    fn for_sources_watches_the_file_sources() {
        let dir = tempfile::tempdir().unwrap();
        let md = dir.path().join("a.md");
        fs::write(&md, "x").unwrap();

        let mut w = Watcher::for_sources(&[source(Some(md.clone())), source(None)]).unwrap();
        assert_eq!(w.files.len(), 1);
        assert!(!w.changed());
        fs::write(&md, "changed").unwrap();
        assert!(w.changed());
    }

    #[test]
    fn for_sources_has_nothing_to_watch_for_stdin() {
        assert!(Watcher::for_sources(&[source(None)]).is_none());
    }
}
