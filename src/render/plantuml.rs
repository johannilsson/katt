use anyhow::{bail, Context, Result};
use image::DynamicImage;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::rc::Rc;

use crate::render::{Config, PlantUml};
use crate::render::diagrams::{ensure_available, DiagramKind, DiagramResult};
use crate::render::plantuml_server::{self, ServerError};
use crate::terminal::Background;

/// Arguments shared by every PlantUML invocation. `-pipe` reads diagrams from
/// stdin and writes PNGs to stdout. PlantUML renders PNGs with its own Java2D
/// font stack and an opaque background, so text stays readable whatever the
/// terminal's colours. `-Sdpi=192` renders at 2× scale for HiDPI terminals,
/// matching the mermaid pipeline (see ADR-0003).
const BASE_ARGS: [&str; 5] = ["-tpng", "-pipe", "-charset", "UTF-8", "-Sdpi=192"];

/// Arguments that match the diagram to the terminal background. On a dark
/// terminal, `-darkmode` draws light lines and text on a dark background
/// instead of a white card. PlantUML 1.2023.13 and later understand it (the
/// `--dark-mode` spelling only arrived later); older versions ignore it and
/// render light, as before.
fn background_args(background: Background) -> &'static [&'static str] {
    match background {
        Background::Dark => &["-darkmode"],
        Background::Light => &[],
    }
}

/// Line PlantUML prints after each diagram in batch mode (`-pipedelimitor`).
const DELIMITER: &str = "--katt-plantuml-diagram-end-7f3a9c--";

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Fence languages rendered as PlantUML diagrams.
pub fn is_plantuml_lang(lang: &str) -> bool {
    matches!(lang.to_ascii_lowercase().as_str(), "plantuml" | "puml")
}

/// Render one PlantUML diagram to an image.
/// Without a server, requires `plantuml.binary` to be available on PATH.
pub fn render_plantuml(source: &str, plantuml: &PlantUml, config: &Config) -> Result<DynamicImage> {
    if let Some(result) = render_on_server(source, plantuml, config) {
        return result.map_err(anyhow::Error::msg);
    }

    let binary = &plantuml.binary;
    ensure_available(binary)?;

    let output = run_plantuml(binary, config.background, &[], wrap_source(source))?;

    // On a syntax error PlantUML still writes an "error" PNG but exits non-zero;
    // treat that as a failure so the source is shown instead.
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("plantuml failed: {}", stderr.trim());
    }

    image::load_from_memory(&output.stdout).context("failed to load PlantUML PNG output")
}

/// Render every PlantUML diagram in `sources` that is not cached yet with a
/// single `plantuml` process, so the JVM starts once per document instead of
/// once per diagram, and store the results in the diagram cache.
///
/// With fewer than two uncached diagrams there is nothing to gain, and if the
/// batch output can't be matched up with the diagrams (an older PlantUML, a
/// block holding several diagrams, a crash), nothing is cached: each diagram
/// is then rendered on its own as the document is rendered.
pub fn prerender(sources: &[String], plantuml: &PlantUml, config: &Config) {
    let cache = &config.diagram_cache;
    let mut pending: Vec<&str> = Vec::new();
    for source in sources {
        if !cache.contains(DiagramKind::PlantUml, source) && !pending.contains(&source.as_str()) {
            pending.push(source);
        }
    }

    // With a server, render there; whatever is left (the server went down)
    // is batched locally below.
    let mut local: Vec<&str> = Vec::new();
    for source in pending {
        match render_on_server(source, plantuml, config) {
            Some(result) => cache.insert(DiagramKind::PlantUml, source, result.map(Rc::new)),
            None => local.push(source),
        }
    }

    if local.len() < 2 || ensure_available(&plantuml.binary).is_err() {
        return;
    }

    let input: String = local.iter().map(|s| wrap_source(s)).collect();
    let args = ["-pipedelimitor", DELIMITER, "-pipeNoStderr"];
    // The exit status is not checked: it is non-zero if any one diagram has an
    // error, and each diagram's own outcome is read from its output instead.
    let Ok(output) = run_plantuml(&plantuml.binary, config.background, &args, input) else {
        return;
    };
    let Some(results) = split_batch_output(&output.stdout, local.len()) else {
        return;
    };
    for (source, result) in local.into_iter().zip(results) {
        cache.insert(DiagramKind::PlantUml, source, result);
    }
}

/// Render on the configured PlantUML server. `None` means "render locally
/// instead": no server is configured, or it is unreachable (reported once,
/// after which it isn't tried again this run). A diagram the server rejects
/// is `Some(Err(..))`, as rendering it locally would fail the same way.
fn render_on_server(source: &str, plantuml: &PlantUml, config: &Config) -> Option<std::result::Result<DynamicImage, String>> {
    let server = plantuml.server.as_deref()?;
    let cache = &config.diagram_cache;
    if cache.plantuml_server_down() {
        return None;
    }
    match plantuml_server::fetch(server, &wrap_source(source)) {
        Ok(img) => Some(Ok(img)),
        Err(ServerError::Diagram(e)) => Some(Err(format!("plantuml server: {e}"))),
        Err(ServerError::Unavailable(e)) => {
            eprintln!("katt: plantuml server {server} unavailable ({e}); using local plantuml");
            cache.set_plantuml_server_down();
            None
        }
    }
}

/// Split the stdout of a batch run into one result per diagram.
///
/// PlantUML writes, for each diagram, its PNG (or, with `-pipeNoStderr`, the
/// error text in place of the image) followed by the delimiter line. Returns
/// `None` unless there are exactly `expected` diagrams.
fn split_batch_output(stdout: &[u8], expected: usize) -> Option<Vec<DiagramResult>> {
    let mut chunks = Vec::new();
    let mut rest = stdout;
    while let Some((chunk, after)) = split_once(rest, DELIMITER.as_bytes()) {
        chunks.push(chunk);
        // `println` ends the delimiter with "\n", or "\r\n" on Windows.
        rest = after.strip_prefix(b"\r").unwrap_or(after);
        rest = rest.strip_prefix(b"\n").unwrap_or(rest);
    }
    if chunks.len() != expected || !rest.iter().all(u8::is_ascii_whitespace) {
        return None;
    }
    Some(chunks.into_iter().map(parse_chunk).collect())
}

fn parse_chunk(chunk: &[u8]) -> DiagramResult {
    // PlantUML may print a notice before the image.
    if let Some(start) = chunk.windows(PNG_SIGNATURE.len()).position(|w| w == PNG_SIGNATURE) {
        image::load_from_memory_with_format(&chunk[start..], image::ImageFormat::Png)
            .map(Rc::new)
            .map_err(|e| format!("failed to load PlantUML PNG output: {e}"))
    } else {
        let text = String::from_utf8_lossy(chunk);
        let text = text.trim();
        Err(if text.is_empty() {
            "plantuml failed: syntax error".to_string()
        } else {
            format!("plantuml failed: {}", text.lines().collect::<Vec<_>>().join(" "))
        })
    }
}

/// `haystack` before and after the first `needle` in it.
fn split_once<'a>(haystack: &'a [u8], needle: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    let start = haystack.windows(needle.len()).position(|w| w == needle)?;
    let (before, rest) = haystack.split_at(start);
    Some((before, &rest[needle.len()..]))
}

/// Run plantuml with `input` on stdin and collect its output.
fn run_plantuml(binary: &str, background: Background, extra_args: &[&str], input: String) -> Result<Output> {
    let mut child = Command::new(binary)
        .args(BASE_ARGS)
        .args(background_args(background))
        .args(extra_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to run '{binary}'"))?;

    // Write stdin from another thread: PlantUML writes each image as soon as
    // it has read that diagram, so with many diagrams it would block on a full
    // stdout pipe while we block writing the rest of stdin.
    let mut stdin = child.stdin.take().context("failed to open plantuml stdin")?;
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));

    let output = child
        .wait_with_output()
        .with_context(|| format!("failed to run '{binary}'"))?;
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("plantuml stdin writer panicked"))?
        .context("failed to write PlantUML source")?;
    Ok(output)
}

/// PlantUML needs `@startuml`/`@enduml` (or another `@startXXX` block). Many
/// markdown authors omit them inside a `plantuml` fence, so add them if absent.
fn wrap_source(source: &str) -> String {
    let has_start = source
        .lines()
        .any(|l| l.trim_start().to_ascii_lowercase().starts_with("@start"));
    let body = source.trim_end();
    if has_start {
        format!("{body}\n")
    } else {
        format!("@startuml\n{body}\n@enduml\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::plantuml_server::tests::png;

    /// `render_plantuml` and `prerender` as a document with this config runs them.
    struct Fixture {
        plantuml: PlantUml,
        config: Config,
    }

    impl Fixture {
        fn new(binary: &str, server: Option<String>) -> Self {
            Self { plantuml: PlantUml { binary: binary.to_string(), server }, config: Config::text_only(80) }
        }

        fn render(&self, source: &str) -> Result<DynamicImage> {
            render_plantuml(source, &self.plantuml, &self.config)
        }

        fn prerender(&self, sources: &[&str]) {
            let sources: Vec<String> = sources.iter().map(ToString::to_string).collect();
            prerender(&sources, &self.plantuml, &self.config);
        }

        /// The cached result for `source`, which must be there.
        fn cached(&self, source: &str) -> DiagramResult {
            self.config.diagram_cache.get_or_render(DiagramKind::PlantUml, source, || bail!("not cached"))
        }
    }

    const MISSING_BINARY: &str = "katt-no-such-plantuml-binary";

    /// A `plantuml` that replays canned output, and records how it is started.
    #[cfg(unix)]
    struct FakePlantUml {
        dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl FakePlantUml {
        fn new(output: &[u8]) -> Self {
            use std::os::unix::fs::PermissionsExt;

            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("output"), output).unwrap();
            let script = dir.path().join("plantuml");
            // The exit status of a batch with an error in it.
            let source = format!("#!/bin/sh\ncd '{}'\necho \"$@\" >> calls\ncat > /dev/null\ncat output\nexit 200\n", dir.path().display());
            std::fs::write(&script, source).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { dir }
        }

        fn binary(&self) -> String {
            self.dir.path().join("plantuml").to_str().unwrap().to_string()
        }

        /// The arguments of each run so far.
        fn calls(&self) -> Vec<String> {
            let calls = std::fs::read_to_string(self.dir.path().join("calls")).unwrap();
            calls.lines().map(str::to_string).collect()
        }
    }

    fn batch(chunks: &[&[u8]], newline: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend_from_slice(chunk);
            out.extend_from_slice(DELIMITER.as_bytes());
            out.extend_from_slice(newline.as_bytes());
        }
        out
    }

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
    fn wrapped_source_always_ends_with_newline() {
        // Diagrams are concatenated in batch mode; each must end its last line.
        assert_eq!(wrap_source("@startuml\nA -> B\n@enduml"), "@startuml\nA -> B\n@enduml\n");
    }

    #[test]
    fn dark_terminals_get_dark_mode() {
        assert_eq!(background_args(Background::Dark), ["-darkmode"]);
        assert!(background_args(Background::Light).is_empty());
    }

    #[test]
    fn missing_binary_is_an_error() {
        let err = Fixture::new(MISSING_BINARY, None).render("Alice -> Bob").unwrap_err();
        assert!(err.to_string().contains("not found"));
    }

    #[test]
    fn splits_batch_output_into_images() {
        let (a, b) = (png(3), png(5));
        let out = batch(&[&a, &b], "\n");
        let results = split_batch_output(&out, 2).unwrap();
        assert_eq!(results[0].as_ref().unwrap().width(), 3);
        assert_eq!(results[1].as_ref().unwrap().width(), 5);
    }

    #[test]
    fn splits_batch_output_with_crlf_delimiters() {
        let (a, b) = (png(3), png(5));
        let out = batch(&[&a, &b], "\r\n");
        let results = split_batch_output(&out, 2).unwrap();
        assert_eq!(results[1].as_ref().unwrap().width(), 5);
    }

    #[test]
    fn batch_error_text_becomes_that_diagrams_error() {
        let a = png(3);
        let out = batch(&[b"ERROR\n2\nSyntax Error?\n", &a], "\n");
        let results = split_batch_output(&out, 2).unwrap();
        assert_eq!(results[0].as_ref().unwrap_err(), "plantuml failed: ERROR 2 Syntax Error?");
        assert!(results[1].is_ok());
    }

    #[test]
    fn empty_error_chunk_is_a_syntax_error() {
        let out = batch(&[b""], "\n");
        let results = split_batch_output(&out, 1).unwrap();
        assert!(results[0].as_ref().unwrap_err().contains("syntax error"));
    }

    #[test]
    fn text_before_png_is_skipped() {
        let a = png(4);
        let chunk = [b"some info\n".as_slice(), &a].concat();
        let out = batch(&[&chunk], "\n");
        let results = split_batch_output(&out, 1).unwrap();
        assert_eq!(results[0].as_ref().unwrap().width(), 4);
    }

    #[test]
    fn mismatched_batch_output_is_rejected() {
        let (a, b) = (png(3), png(5));
        // One source block holding two diagrams yields an extra image.
        assert!(split_batch_output(&batch(&[&a, &b], "\n"), 1).is_none());
        // A PlantUML that ignores -pipedelimitor writes no delimiters at all.
        assert!(split_batch_output(&[a.clone(), b.clone()].concat(), 2).is_none());
        // Output cut off after the last delimiter.
        let mut out = batch(&[&a], "\n");
        out.extend_from_slice(&b[..10]);
        assert!(split_batch_output(&out, 2).is_none());
    }

    #[test]
    fn prerender_skips_single_diagram() {
        // One diagram gains nothing from batching; it must not be cached here
        // (the binary doesn't exist, so a batch attempt would cache nothing anyway,
        // but this checks the early return without needing a binary).
        let fixture = Fixture::new(MISSING_BINARY, None);
        fixture.prerender(&["A -> B"]);
        assert!(!fixture.config.diagram_cache.contains(DiagramKind::PlantUml, "A -> B"));
    }

    #[cfg(unix)]
    #[test]
    fn prerender_runs_plantuml_once_for_many_diagrams() {
        let fake = FakePlantUml::new(&batch(&[&png(3), b"ERROR\n1\nbad\n", &png(5)], "\n"));
        let fixture = Fixture::new(&fake.binary(), None);
        let sources = ["A -> B", "oops", "C -> D", "A -> B"];
        fixture.prerender(&sources);

        let calls = fake.calls();
        assert_eq!(calls.len(), 1);
        // The test config is for a dark terminal.
        for arg in ["-pipedelimitor", DELIMITER, "-pipeNoStderr", "-darkmode"] {
            assert!(calls[0].contains(arg), "{calls:?}");
        }
        assert_eq!(fixture.cached("A -> B").unwrap().width(), 3);
        assert!(fixture.cached("oops").unwrap_err().contains("bad"));
        assert_eq!(fixture.cached("C -> D").unwrap().width(), 5);

        // Everything is cached now: a second pass starts no process.
        fixture.prerender(&sources);
        assert_eq!(fake.calls().len(), 1);
    }

    #[cfg(feature = "plantuml-server")]
    mod server {
        use super::*;
        use crate::render::plantuml_server::tests::{http_response, serve};

        #[test]
        fn server_renders_without_local_plantuml() {
            let (base, handle) = serve(vec![
                http_response("200 OK", &[], &png(3)),
                http_response("200 OK", &[], &png(5)),
            ]);
            let fixture = Fixture::new(MISSING_BINARY, Some(base));
            fixture.prerender(&["A -> B", "C -> D"]);
            assert_eq!(handle.join().unwrap().len(), 2);
            assert_eq!(fixture.cached("A -> B").unwrap().width(), 3);
            assert_eq!(fixture.cached("C -> D").unwrap().width(), 5);
            assert!(!fixture.config.diagram_cache.plantuml_server_down());
        }

        #[test]
        fn diagram_rejected_by_server_is_not_retried_locally() {
            let (base, handle) = serve(vec![http_response(
                "400 ERROR",
                &["X-PlantUML-Diagram-Error: Syntax Error?"],
                b"",
            )]);
            let fixture = Fixture::new(MISSING_BINARY, Some(base));
            let err = fixture.render("oops").unwrap_err();
            assert_eq!(err.to_string(), "plantuml server: Syntax Error?");
            assert!(!fixture.config.diagram_cache.plantuml_server_down());
            handle.join().unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn unreachable_server_falls_back_to_one_local_batch() {
            let fake = FakePlantUml::new(&batch(&[&png(3), &png(5)], "\n"));
            // Nothing listens on this port.
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let fixture = Fixture::new(&fake.binary(), Some(format!("http://127.0.0.1:{port}")));
            fixture.prerender(&["A -> B", "C -> D"]);

            assert!(fixture.config.diagram_cache.plantuml_server_down());
            assert_eq!(fake.calls().len(), 1);
            assert_eq!(fixture.cached("A -> B").unwrap().width(), 3);
            assert_eq!(fixture.cached("C -> D").unwrap().width(), 5);
        }
    }
}
