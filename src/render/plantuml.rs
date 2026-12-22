use anyhow::{bail, Context, Result};
use image::DynamicImage;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::rc::Rc;

use crate::render::Config;
use crate::render::diagrams::{DiagramKind, DiagramResult};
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

/// The diagrams in a PlantUML file: each `@startXXX`..`@endXXX` block, or the
/// whole file if it has none. Text outside the blocks is ignored, as PlantUML
/// does.
pub fn split_diagrams(source: &str) -> Vec<String> {
    let mut diagrams: Vec<String> = Vec::new();
    let mut inside = false;
    for line in source.lines() {
        let tag = line.trim_start().to_ascii_lowercase();
        if !inside && tag.starts_with("@start") {
            inside = true;
            diagrams.push(String::new());
        }
        if let (true, Some(diagram)) = (inside, diagrams.last_mut()) {
            diagram.push_str(line);
            diagram.push('\n');
        }
        inside &= !tag.starts_with("@end");
    }
    if diagrams.is_empty() {
        diagrams.push(source.to_string());
    }
    diagrams
}

/// Render one PlantUML diagram to an image.
/// Requires `plantuml` to be available on PATH (or `config.plantuml_binary`).
pub fn render_plantuml(source: &str, config: &Config) -> Result<DynamicImage> {
    match render_on_server(source, config) {
        Some(Ok(img)) => return Ok(img),
        Some(Err(e)) => bail!("plantuml server: {e}"),
        None => {}
    }

    let binary = &config.plantuml_binary;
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
pub fn prerender(sources: &[String], config: &Config) {
    let cache = &config.diagram_cache;
    let mut pending: Vec<&str> = Vec::new();
    for source in sources {
        if !cache.contains(DiagramKind::PlantUml, source) && !pending.contains(&source.as_str()) {
            pending.push(source);
        }
    }

    // With a server, render there; whatever is left (the server went down)
    // is batched locally below.
    if config.plantuml_server.is_some() {
        pending.retain(|source| match render_on_server(source, config) {
            Some(result) => {
                let result = result.map(Rc::new).map_err(|e| format!("plantuml server: {e}"));
                if let Err(e) = &result {
                    eprintln!("katt: plantuml render failed: {e}");
                }
                cache.insert(DiagramKind::PlantUml, source, result);
                false
            }
            None => true,
        });
    }

    if pending.len() < 2 || ensure_available(&config.plantuml_binary).is_err() {
        return;
    }

    let input: String = pending.iter().map(|s| wrap_source(s)).collect();
    let args = ["-pipedelimitor", DELIMITER, "-pipeNoStderr"];
    // The exit status is not checked: it is non-zero if any one diagram has an
    // error, and each diagram's own outcome is read from its output instead.
    let Ok(output) = run_plantuml(&config.plantuml_binary, config.background, &args, input) else {
        return;
    };
    let Some(results) = split_batch_output(&output.stdout, pending.len()) else {
        return;
    };
    for (source, result) in pending.iter().zip(results) {
        if let Err(e) = &result {
            eprintln!("katt: plantuml render failed: {e}");
        }
        cache.insert(DiagramKind::PlantUml, source, result);
    }
}

/// Render on the configured PlantUML server. `None` means "render locally
/// instead": no server is configured, or it is unreachable (reported once,
/// after which it isn't tried again this run). A diagram the server rejects
/// is `Some(Err(..))`, as rendering it locally would fail the same way.
fn render_on_server(source: &str, config: &Config) -> Option<std::result::Result<DynamicImage, String>> {
    let server = config.plantuml_server.as_deref()?;
    let cache = &config.diagram_cache;
    if cache.plantuml_server_down() {
        return None;
    }
    match plantuml_server::fetch(server, &wrap_source(source)) {
        Ok(img) => Some(Ok(img)),
        Err(ServerError::Diagram(e)) => Some(Err(e)),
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
    while let Some(pos) = find(rest, DELIMITER.as_bytes()) {
        chunks.push(&rest[..pos]);
        rest = &rest[pos + DELIMITER.len()..];
        // `println` ends the delimiter with "\n", or "\r\n" on Windows.
        rest = rest.strip_prefix(b"\r").unwrap_or(rest);
        rest = rest.strip_prefix(b"\n").unwrap_or(rest);
    }
    if chunks.len() != expected || !rest.iter().all(u8::is_ascii_whitespace) {
        return None;
    }
    Some(chunks.into_iter().map(parse_chunk).collect())
}

fn parse_chunk(chunk: &[u8]) -> DiagramResult {
    match find(chunk, PNG_SIGNATURE) {
        Some(start) => image::load_from_memory_with_format(&chunk[start..], image::ImageFormat::Png)
            .map(Rc::new)
            .map_err(|e| format!("failed to load PlantUML PNG output: {e}")),
        None => {
            let text = String::from_utf8_lossy(chunk);
            let text = text.trim();
            Err(if text.is_empty() {
                "plantuml failed: syntax error".to_string()
            } else {
                format!("plantuml failed: {}", text.lines().collect::<Vec<_>>().join(" "))
            })
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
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

/// Check if the binary exists and is executable.
fn ensure_available(binary: &str) -> Result<()> {
    Command::new("which")
        .arg(binary)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| ())
        .with_context(|| format!("'{binary}' not found on PATH"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    pub(crate) fn test_config(binary: &str) -> Config {
        Config {
            width: 80,
            images: true,
            mermaid: false,
            mermaid_binary: None,
            plantuml: true,
            plantuml_binary: binary.into(),
            plantuml_server: None,
            theme: String::new(),
            background: crate::terminal::Background::Dark,
            image_protocol: Some("blocks".into()),
            kitty_store: None,
            diagram_cache: Default::default(),
        }
    }

    fn png(width: u32) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(width, 1)
            .write_to(&mut buf, image::ImageFormat::Png)
            .unwrap();
        buf.into_inner()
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
    fn splits_a_file_into_its_diagrams() {
        let file = "notes\n@startuml one\nA -> B\n@enduml\n\nmore\n  @StartMindmap\n* x\n@endmindmap\n";
        assert_eq!(
            split_diagrams(file),
            ["@startuml one\nA -> B\n@enduml\n", "  @StartMindmap\n* x\n@endmindmap\n"]
        );
        // Without tags, or an end tag, nothing is lost.
        assert_eq!(split_diagrams("A -> B\n"), ["A -> B\n"]);
        assert_eq!(split_diagrams("@startuml\nA -> B"), ["@startuml\nA -> B\n"]);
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
        let config = test_config("katt-no-such-plantuml-binary");
        let err = render_plantuml("Alice -> Bob", &config).unwrap_err();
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
        let config = test_config("katt-no-such-plantuml-binary");
        prerender(&["A -> B".to_string()], &config);
        assert!(!config.diagram_cache.contains(DiagramKind::PlantUml, "A -> B"));
    }

    /// End-to-end check with a fake `plantuml` that replays canned batch
    /// output and counts how often it is started.
    #[cfg(unix)]
    #[test]
    fn prerender_runs_plantuml_once_for_many_diagrams() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let canned = dir.path().join("out.bin");
        let calls = dir.path().join("calls");
        let args = dir.path().join("args");
        let (a, b) = (png(3), png(5));
        std::fs::write(&canned, batch(&[&a, b"ERROR\n1\nbad\n", &b], "\n")).unwrap();

        let script = dir.path().join("plantuml");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho x >> '{calls}'\necho \"$@\" > '{args}'\ncat > /dev/null\ncat '{canned}'\nexit 200\n",
                calls = calls.display(),
                args = args.display(),
                canned = canned.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let config = test_config(script.to_str().unwrap());
        let sources: Vec<String> = ["A -> B", "oops", "C -> D", "A -> B"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        prerender(&sources, &config);

        assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
        let args = std::fs::read_to_string(&args).unwrap();
        assert!(args.contains("-pipedelimitor") && args.contains(DELIMITER), "{args}");
        assert!(args.contains("-pipeNoStderr"), "{args}");
        // The test config is for a dark terminal.
        assert!(args.contains("-darkmode"), "{args}");

        let cache = &config.diagram_cache;
        let get = |s: &str| cache.get_or_render(DiagramKind::PlantUml, s, || bail!("not cached"));
        assert_eq!(get("A -> B").unwrap().width(), 3);
        assert!(get("oops").unwrap_err().contains("bad"));
        assert_eq!(get("C -> D").unwrap().width(), 5);

        // Everything is cached now: a second pass starts no process.
        prerender(&sources, &config);
        assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
    }

    #[cfg(feature = "plantuml-server")]
    mod server {
        use super::*;
        use crate::render::plantuml_server::tests::{http_response, serve};

        fn server_config(base: &str, binary: &str) -> Config {
            let mut config = test_config(binary);
            config.plantuml_server = Some(base.to_string());
            config
        }

        #[test]
        fn server_renders_without_local_plantuml() {
            let (base, handle) = serve(vec![
                http_response("200 OK", &[], &png(3)),
                http_response("200 OK", &[], &png(5)),
            ]);
            let config = server_config(&base, "katt-no-such-plantuml-binary");
            prerender(&["A -> B".into(), "C -> D".into()], &config);
            assert_eq!(handle.join().unwrap().len(), 2);
            let get = |s: &str| {
                config.diagram_cache.get_or_render(DiagramKind::PlantUml, s, || bail!("not cached"))
            };
            assert_eq!(get("A -> B").unwrap().width(), 3);
            assert_eq!(get("C -> D").unwrap().width(), 5);
            assert!(!config.diagram_cache.plantuml_server_down());
        }

        #[test]
        fn diagram_rejected_by_server_is_not_retried_locally() {
            let (base, handle) = serve(vec![http_response(
                "400 ERROR",
                &["X-PlantUML-Diagram-Error: Syntax Error?"],
                b"",
            )]);
            let config = server_config(&base, "katt-no-such-plantuml-binary");
            let err = render_plantuml("oops", &config).unwrap_err();
            assert_eq!(err.to_string(), "plantuml server: Syntax Error?");
            assert!(!config.diagram_cache.plantuml_server_down());
            handle.join().unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn unreachable_server_falls_back_to_one_local_batch() {
            use std::os::unix::fs::PermissionsExt;

            let dir = tempfile::tempdir().unwrap();
            let canned = dir.path().join("out.bin");
            let calls = dir.path().join("calls");
            let (a, b) = (png(3), png(5));
            std::fs::write(&canned, batch(&[&a, &b], "\n")).unwrap();
            let script = dir.path().join("plantuml");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\necho x >> '{}'\ncat > /dev/null\ncat '{}'\n",
                    calls.display(),
                    canned.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

            // Nothing listens on this port.
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let config = server_config(&format!("http://127.0.0.1:{port}"), script.to_str().unwrap());
            prerender(&["A -> B".into(), "C -> D".into()], &config);

            assert!(config.diagram_cache.plantuml_server_down());
            assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
            let get = |s: &str| {
                config.diagram_cache.get_or_render(DiagramKind::PlantUml, s, || bail!("not cached"))
            };
            assert_eq!(get("A -> B").unwrap().width(), 3);
            assert_eq!(get("C -> D").unwrap().width(), 5);
        }
    }
}
