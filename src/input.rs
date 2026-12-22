use anyhow::{Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct Source {
    pub name: String,
    pub content: String,
    /// Directory of the source file, for resolving relative image paths.
    pub base_dir: Option<PathBuf>,
    /// The file it was read from; `None` for stdin.
    pub path: Option<PathBuf>,
    /// Why the file couldn't be read again, if `content` is an older version.
    pub stale: Option<String>,
}

/// What a source contains, and so how it is rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Markdown,
    Svg,
    Mermaid,
    PlantUml,
}

impl SourceKind {
    /// The kind a file's extension stands for; Markdown if it isn't a known one.
    fn of_path(path: &Path) -> Self {
        let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
        match extension.to_str() {
            Some("svg") => Self::Svg,
            Some("mmd" | "mermaid") => Self::Mermaid,
            Some("puml" | "plantuml") => Self::PlantUml,
            _ => Self::Markdown,
        }
    }
}

impl Source {
    pub fn kind(&self) -> SourceKind {
        match &self.path {
            Some(path) => SourceKind::of_path(path),
            None if is_svg(&self.content) => SourceKind::Svg,
            None => SourceKind::Markdown,
        }
    }
}

/// Whether piped input is an SVG document, from start to end: Markdown can
/// start with inline SVG too.
fn is_svg(content: &str) -> bool {
    let content = content.trim_start_matches('\u{feff}').trim();
    (content.starts_with("<svg") || (content.starts_with("<?xml") && content.contains("<svg")))
        && content.ends_with("</svg>")
        && content.matches("</svg>").count() == content.matches("<svg").count()
}

/// Collect all input sources from the given file paths.
/// If `files` is empty (or contains "-"), reads from stdin.
pub fn collect(files: Vec<PathBuf>) -> Result<Vec<Source>> {
    if files.is_empty() || files == vec![PathBuf::from("-")] {
        let mut content = String::new();
        std::io::stdin()
            .read_to_string(&mut content)
            .context("failed to read stdin")?;
        return Ok(vec![Source {
            name: "<stdin>".to_string(),
            content,
            base_dir: std::env::current_dir().ok(),
            path: None,
            stale: None,
        }]);
    }

    let mut sources = Vec::new();
    for path in &files {
        if path == &PathBuf::from("-") {
            let mut content = String::new();
            std::io::stdin()
                .read_to_string(&mut content)
                .context("failed to read stdin")?;
            sources.push(Source {
                name: "<stdin>".to_string(),
                content,
                base_dir: std::env::current_dir().ok(),
                path: None,
                stale: None,
            });
        } else {
            let content = read_text(path)?;
            let base_dir = path.parent().map(|p| p.to_path_buf());
            sources.push(Source {
                name: path.display().to_string(),
                content,
                base_dir,
                path: Some(path.clone()),
                stale: None,
            });
        }
    }
    Ok(sources)
}

/// Read a file as text. SVG goes to a parser that reports what is wrong with
/// it, so one that isn't UTF-8 doesn't stop the other files from being shown.
fn read_text(path: &Path) -> Result<String> {
    let read = match SourceKind::of_path(path) {
        SourceKind::Svg => std::fs::read(path).map(|data| String::from_utf8_lossy(&data).into_owned()),
        _ => std::fs::read_to_string(path),
    };
    read.with_context(|| format!("failed to read '{}'", path.display()))
}

/// Re-read the content of every file-backed source, leaving stdin sources as
/// they are. A file that can't be read, e.g. because it was deleted or caught
/// mid-write, keeps its previous content and is marked stale; the others are
/// still updated.
pub fn reload(sources: &mut [Source]) {
    for source in sources {
        let Some(path) = &source.path else { continue };
        match read_text(path) {
            Ok(content) => {
                source.content = content;
                source.stale = None;
            }
            Err(e) => source.stale = Some(format!("{e:#}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdin(content: &str) -> Source {
        Source {
            name: "<stdin>".into(),
            content: content.into(),
            base_dir: None,
            path: None,
            stale: None,
        }
    }

    #[test]
    fn kind_follows_the_file_extension() {
        for (name, kind) in [
            ("a.svg", SourceKind::Svg),
            ("dir.svg/A.SVG", SourceKind::Svg),
            ("a.mmd", SourceKind::Mermaid),
            ("a.mermaid", SourceKind::Mermaid),
            ("a.puml", SourceKind::PlantUml),
            ("a.plantuml", SourceKind::PlantUml),
            ("a.md", SourceKind::Markdown),
            ("a.svg/readme", SourceKind::Markdown),
            ("svg", SourceKind::Markdown),
        ] {
            assert_eq!(SourceKind::of_path(Path::new(name)), kind, "{name}");
        }
    }

    #[test]
    fn piped_svg_documents_are_recognised() {
        for svg in ["<svg></svg>\n", "\u{feff}<?xml version=\"1.0\"?>\n<svg><svg></svg></svg>"] {
            assert_eq!(stdin(svg).kind(), SourceKind::Svg, "{svg}");
        }
        for markdown in ["# Hi", "<svg></svg>\n\n# Hi", "", "<?xml?><a></a>", "<svg/> text </svg>\n<svg></svg></svg>"] {
            assert_eq!(stdin(markdown).kind(), SourceKind::Markdown, "{markdown}");
        }
    }

    #[test]
    fn svg_that_is_not_utf8_does_not_stop_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("latin1.svg");
        std::fs::write(&path, b"<svg>\xe5</svg>").unwrap();
        assert_eq!(collect(vec![path]).unwrap()[0].content, "<svg>\u{FFFD}</svg>");
    }

    #[test]
    fn reload_picks_up_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        std::fs::write(&path, "old").unwrap();
        let mut sources = collect(vec![path.clone()]).unwrap();

        std::fs::write(&path, "new").unwrap();
        reload(&mut sources);
        assert_eq!(sources[0].content, "new");
    }

    #[test]
    fn reload_keeps_stdin_sources() {
        let mut sources = vec![stdin("piped")];
        reload(&mut sources);
        assert_eq!(sources[0].content, "piped");
    }

    #[test]
    fn reload_failure_only_affects_that_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.md");
        let b = dir.path().join("b.md");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        let mut sources = collect(vec![a.clone(), b.clone()]).unwrap();

        std::fs::write(&a, "A2").unwrap();
        std::fs::remove_file(&b).unwrap();
        reload(&mut sources);
        assert_eq!(sources[0].content, "A2");
        assert_eq!(sources[0].stale, None);
        assert_eq!(sources[1].content, "B");
        assert!(sources[1].stale.as_ref().unwrap().contains(&b.display().to_string()));

        std::fs::write(&b, "B2").unwrap();
        reload(&mut sources);
        assert_eq!(sources[1].content, "B2");
        assert_eq!(sources[1].stale, None);
    }

    #[test]
    fn collect_reads_file_with_name_and_base_dir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        std::fs::write(&path, "# Hi\n").unwrap();

        let sources = collect(vec![path.clone()]).unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].name, path.display().to_string());
        assert_eq!(sources[0].content, "# Hi\n");
        assert_eq!(sources[0].base_dir.as_deref(), Some(dir.path()));
    }

    #[test]
    fn collect_preserves_order_of_multiple_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.md");
        let b = dir.path().join("b.md");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();

        let sources = collect(vec![b, a]).unwrap();
        let contents: Vec<_> = sources.iter().map(|s| s.content.as_str()).collect();
        assert_eq!(contents, ["B", "A"]);
    }

    #[test]
    fn collect_missing_file_error_names_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.md");

        let err = collect(vec![path.clone()]).err().expect("should fail");
        assert!(format!("{err:#}").contains(&path.display().to_string()));
    }

    #[test]
    fn collect_invalid_utf8_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.md");
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();

        assert!(collect(vec![path]).is_err());
    }
}
