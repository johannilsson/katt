# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Commands

```bash
# Build
cargo build
cargo build --release

# Run
cargo run -- README.md
cargo run -- --pager README.md
cat README.md | cargo run

# Build with network image support
cargo build --features network-images

# Build without PlantUML server support (and without ureq)
cargo build --no-default-features

# Check / lint
cargo check
cargo clippy --all-features --all-targets -- -D warnings   # what CI runs

# Tests
cargo test
```

## Architecture

`katt` is a terminal markdown renderer. The data flow is:

```
files/stdin → input::collect() → [Source] → render::render_all() → ANSI string → pager or stdout
```

**`src/input.rs`** — Collects input sources from file paths or stdin into `Source` structs (name, content, base_dir for resolving relative image paths).

**`src/render/`** — The rendering pipeline:
- `mod.rs` — `Config` struct passed through the whole pipeline; `render_all()` joins multiple sources with separator lines
- `markdown.rs` — Core: walks the `comrak` AST recursively via `render_node()` / `render_inline()`. Dispatches to specialized renderers for code blocks (mermaid, PlantUML or syntax-highlighted), images, links, tables
- `code.rs` — Syntax highlighting via `syntect`
- `images.rs` — Image loading (local/SVG/remote) + `rasterize_svg()` (resvg → tiny-skia → DynamicImage) + `render_dynamic_image()`, which returns the image as escape sequences for `Config::image_output`: a terminal protocol, or, for the Kitty pager, a sentinel (`image_sentinel()`) naming an image kept in a `KittyImageStore`.
- `mermaid.rs` — `mmdc` from PATH if there is one (temp `.mmd` → `mmdc -b transparent -s 3` → PNG), and the built-in renderer if `mmdc` is missing or fails: `mermaid-rs-renderer` (pure Rust) → SVG with a transparent background → `images::rasterize_svg()` at 3× scale. `--mermaid-binary` / `MMDC_PATH` uses that `mmdc` only, with no fallback. If rendering fails, the diagram becomes a code block with a hint (see ADR-0007).
- `plantuml.rs` — Shells out to `plantuml -tpng -pipe` (source on stdin, PNG on stdout; `@startuml`/`@enduml` added if missing). Handles ` ```plantuml ` and ` ```puml ` fences. `prerender()` batches all uncached diagrams of a document into one `plantuml` run (`-pipedelimitor`/`-pipeNoStderr`), falling back to one run per diagram if the output can't be split (see ADR-0004).
- `plantuml_server.rs` — `--plantuml-server`: `GET <base>/png/<encoded>` (deflate + PlantUML base64), `skinparam dpi 192` injected for `@startuml`. `ServerError::Diagram` (server rejected it) vs `Unavailable` (fall back to local `plantuml`; server marked down for the run). HTTP via `ureq` behind the default `plantuml-server` feature (see ADR-0005).
- `diagrams.rs` — `DiagramCache` (source → image or error, shared by every clone of `Config`, so pager re-renders don't render diagrams again) and `display_diagram()` (natural-size display).
- `links.rs` — OSC 8 hyperlink escape sequences
- `svg_theme.rs` — Specific to SVG files made by [Diagrams](https://markupartist.com/diagrams/) (same author): draws them in the terminal's colours (`Config::theme_colors`) by copying their `var(--…)` rules with the colours filled in, as resvg doesn't resolve CSS variables. Relies on how Diagrams writes its styles; other SVGs are untouched.

**`src/ansi.rs`** — SGR constants and `styled()`, and reading past escape sequences: `strip()`, `visible_len()`.

**`src/kitty_graphics.rs`** — `transmit()`: pixel data as Kitty graphics escape sequences, for inline images and for the pager.

**`src/terminal.rs`** — Terminal width/height detection, TTY check, background detection (OSC 11 query, then `$COLORFGBG`, then dark; `--background` overrides), and image protocol detection. Protocol priority: Kitty (`$TERM=xterm-kitty`) → iTerm2/WezTerm (`$TERM_PROGRAM`) → Unicode blocks fallback. Overridable via `--image-protocol`. Also queries the theme's colours (OSC 10, 11 and 4) for `svg_theme.rs`, unless `--background` is given.

**`src/kitty_pager/`** — katt's own fullscreen pager for Kitty/Ghostty: keeps images in place while scrolling via the Kitty graphics protocol (crossterm event loop). Used instead of `minus` when the Kitty protocol is active. See `docs/kitty-pager.md`.

**`src/watch.rs`** — `Watcher` polls the source files; `LiveView` renders again for either pager when a file changes or the terminal is resized.

**`src/pager.rs`** — Wraps `minus::page_all()`. The embedded pager (rather than spawning `less`) is critical: it preserves terminal graphics escape sequences (Kitty/iTerm2 protocols) that external pagers would strip.

**`src/main.rs`** — CLI parsing via `clap` (derive API). The pager runs only with `--pager`; otherwise the rendered output goes to stdout.

## Development guidelines

- For every code change, write unit tests covering the affected logic.
- Run `cargo test` after changes to confirm all tests pass.
- Keep clippy at zero warnings, with `--all-features` and with `--no-default-features`.

## Rust style

`[lints]` in `Cargo.toml` checks the mechanical rules: all of clippy's `pedantic` group, bar the
lints allowed there, each with why. These are the ones it cannot check:

- Types hold only what can be true. When some fields apply to only some kinds, use an enum
  with a variant per kind (`EntryKind`), not fields that other kinds leave empty or fill with a
  default.
- A flag with two meanings is a two-variant enum (`SearchDirection::Forward`), not a `bool`
  argument. A state is an enum (`InputMode`), not `0`/`1`/`2`.
- A value from a fixed set is parsed into its enum once, where it enters (`Background`), not
  passed on as a string.
- Name what a struct field or type alias holds: use a small struct, not a positional tuple such
  as `(String, u32, u32, bool)`. A plain size `(w, h)` is fine.
- Write each measurement or rule once. Arithmetic or an escape sequence that appears twice, such
  as a border's width or how an image is chunked, becomes a function both places call, tests
  included.
- Unwrap something the code guarantees with `expect("why it holds")`, never a bare `unwrap()`
  outside tests. Never use `unwrap_or_default()` or another fallback to cover what cannot
  happen: it would render wrong output in silence. A fallback is for what can happen, such as a
  terminal that does not answer.
- No pointer arithmetic to find offsets: keep track of them while splitting.
- A closure passed to `map` computes a value and does not change outer variables; use a loop or
  a fold for that.
- Identical impls that differ only in their type come from a `macro_rules!` or default methods,
  not copies.
- To silence a lint on one item, use `#[expect(clippy::…, reason = "…")]`, not `#[allow]`. A
  lint allowed for the whole crate goes in `[lints]`, with a comment saying why. A product name
  that `doc_markdown` takes for code goes in `clippy.toml`.
- `unsafe` is denied. The libc calls in `src/terminal.rs` are the exception: each has an
  `#[expect(unsafe_code, reason = "…")]` and a `// SAFETY:` comment. Prefer a safe crate already
  in use (`crossterm`, `terminal_size`) to adding another.

## Key design decisions

- **Embedded pager**: `minus` is used instead of spawning `less -R` so that terminal graphics escape sequences survive pagination intact (see ADR-0001).
- **Mermaid**: `mmdc` is preferred when it is on PATH, because its output matches mermaid.js (see ADR-0007). Without it, `mermaid-rs-renderer` renders in-process, so diagrams work without Node/Chromium (see ADR-0006). The theme follows the terminal background (`dark`, or `default` on light), for both renderers.
- **Background**: Detected once at startup, before any pager owns the terminal. It picks the Mermaid theme and the default `--theme` (`base16-ocean.dark` / `base16-ocean.light`); an explicit `--theme` always wins.
- **PlantUML**: Shelled out to the `plantuml` CLI, piped via stdin/stdout, PNG at `-Sdpi=192`, one batched JVM per document (see ADR-0004). `-darkmode` on dark terminals (older PlantUML ignores it); server-rendered diagrams stay light, as dark mode is CLI-only. `--no-plantuml` / `--plantuml-binary` (`PLANTUML_PATH`).
- **Diagram cache**: Rendered mermaid/PlantUML diagrams (and failures) are cached by source in `Config::diagram_cache`, so resizes and file reloads only render new or edited diagrams.
- **PlantUML server**: Opt-in via `--plantuml-server` / `PLANTUML_SERVER`, never a default URL (diagrams would leave the machine). katt doesn't start or manage the server (see ADR-0005).
- **Network images**: Behind the `network-images` feature flag (enables `ureq`). Off by default.
- **Rendering returns text**: `render_all()` can't fail and prints nothing to stdout. What can't be rendered is shown as its source or alt text, with the reason on stderr.
