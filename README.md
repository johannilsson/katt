# mdcat

`cat` for Markdown. Render formatted Markdown in the terminal, with syntax
highlighting, tables, inline images, and real Mermaid and PlantUML diagrams.

![mdcat rendering headings, inline styles, a block quote, a highlighted Rust code block, a table and a task list](docs/screenshots/formatting.png)

```bash
mdcat README.md
cat notes.md | mdcat
mdcat --pager long-doc.md
```

## Features

- **GitHub Flavored Markdown**: headings, emphasis, strikethrough, block
  quotes, tables with column alignment, task lists, nested and ordered lists,
  and footnotes
- **Syntax highlighting** for fenced code blocks, via
  [syntect](https://github.com/trishume/syntect)
- **Clickable links** using OSC 8 hyperlinks, with the URL shown alongside
- **Inline images** (PNG, JPEG, GIF, WebP and SVG) using the best protocol
  your terminal supports
- **Mermaid diagrams** rendered as images, not ASCII art
- **PlantUML diagrams** (` ```plantuml ` / ` ```puml ` fences) rendered as images too
- **Built-in pagers** that keep images intact while you scroll, and reload when the file changes
- Word-wraps to the terminal width

![mdcat rendering a Mermaid flowchart inline in the terminal](docs/screenshots/mermaid.png)

## Install

mdcat is not on crates.io yet. Build it from source with a recent Rust toolchain:

```bash
git clone https://github.com/johannilsson/mdcat
cd mdcat
cargo install --path .
```

To load images from `http(s)://` URLs, enable the `network-images` feature:

```bash
cargo install --path . --features network-images

# With Folio annotations (--annotations)
cargo install --path . --features annotations
```

### Mermaid diagrams (optional)

Mermaid support uses [mermaid-cli](https://github.com/mermaid-js/mermaid-cli):

```bash
npm install -g @mermaid-js/mermaid-cli
```

If `mmdc` isn't on your `PATH`, diagrams are shown as code blocks with an
install hint. Use `--mermaid-binary` or `MMDC_PATH` to point at a binary
somewhere else.

### PlantUML diagrams (optional)

PlantUML support uses the [`plantuml`](https://plantuml.com/download) command
(it needs Java, and Graphviz for most diagram types other than sequence diagrams):

```bash
brew install plantuml        # macOS
sudo apt install plantuml    # Debian/Ubuntu
```

Fence the diagram with `plantuml` or `puml`. The `@startuml`/`@enduml` lines
are optional; they're added if missing. If `plantuml` isn't on your `PATH`,
diagrams are shown as code blocks with an install hint. Use
`--plantuml-binary` or `PLANTUML_PATH` to point at a binary somewhere else.

All PlantUML diagrams in a document are rendered with a single `plantuml`
run, and rendered diagrams are cached, so resizing the pager or editing the
file only renders new or changed diagrams.

#### Using a PlantUML server

Each `plantuml` run starts a JVM (about a second). If you render PlantUML
often, keep a server running and point mdcat at it:

```bash
plantuml -picoweb:8080 &                                    # built-in server
docker run -d -p 8080:8080 plantuml/plantuml-server:jetty   # or the official image

mdcat --plantuml-server http://localhost:8080 doc.md        # or set PLANTUML_SERVER
```

If the server can't be reached, mdcat falls back to the local `plantuml`.
mdcat only contacts a server you configure. A public server such as
`https://www.plantuml.com/plantuml` works too, but it receives your diagrams'
contents. Server support is a default Cargo feature (`plantuml-server`);
build with `--no-default-features` to leave it, and its HTTP client, out.

## Terminal support

mdcat detects your terminal and picks an image protocol automatically:

| Terminal         | Images                      | Pager                          |
|------------------|-----------------------------|--------------------------------|
| Kitty, Ghostty   | Kitty graphics protocol     | Image-aware pager              |
| iTerm2, WezTerm  | iTerm2 inline images        | Text pager, images shown as alt text |
| Anything else    | Unicode half-block approximation | Text pager                |

Override detection with `--image-protocol kitty|iterm2|blocks`, or turn
images off with `--no-images`.

## Folio annotations

Built with the `annotations` feature, `mdcat --annotations FILE.md` shows the pending
annotations from the file's [Folio](https://github.com/johannilsson/folio) sidecar
(`.folio/…`) over the text: the changes drawn in place and numbered, each comment and its
replies under the paragraph, heading or table it belongs to. It only reads the sidecar;
accept and reject them with `folio` or the Folio app.

In the pager the sidecar is followed too: when it changes, mdcat re-renders, so new
comments and edits show up without restarting.

## Paging

Pass `--pager` to scroll through long documents. You can also symlink
`mdless` to `mdcat`, and pager mode turns on automatically when invoked under
that name:

```bash
ln -s "$(which mdcat)" ~/.local/bin/mdless
mdless README.md
```

In Kitty and Ghostty, mdcat uses its own pager
([`kitty-pager`](kitty-pager/README.md)), which keeps images and diagrams in
place as you scroll. Keys: `j`/`k` or arrows to scroll, `Ctrl-D`/`Ctrl-B` for
half pages, `PgDn`/`PgUp`, `g`/`G` for top and bottom, and `q` to quit.

In other terminals, mdcat uses the [minus](https://github.com/arijit79/minus)
pager, which supports `/` search. Graphics escape sequences don't survive
that pager, so images and diagrams fall back to their alt text or source.

Either pager follows the files you are reading: when one changes on disk, mdcat
re-renders and keeps your scroll position. Input piped through stdin isn't
watched.

Both pagers also follow the terminal's size: resize the window and text, tables,
rules and images are laid out again for the new width once you stop resizing.
Pass `--width` to keep a fixed width instead.

## Options

| Option                      | Description                                                   |
|-----------------------------|---------------------------------------------------------------|
| `--pager`                   | Page the output                                               |
| `--width <N>`               | Wrap at `N` columns instead of `$COLUMNS` or the detected width (the pager then stops following resizes) |
| `--theme <NAME>`            | Syntax highlighting theme (default `base16-ocean.dark`)       |
| `--no-images`               | Don't render images                                           |
| `--no-mermaid`              | Show Mermaid blocks as code                                   |
| `--mermaid-binary <PATH>`   | Path to `mmdc` (`MMDC_PATH`)                                  |
| `--no-plantuml`             | Show PlantUML blocks as code                                  |
| `--plantuml-binary <PATH>`  | Path to `plantuml` (`PLANTUML_PATH`)                          |
| `--plantuml-server <URL>`  | Render PlantUML via a server (`PLANTUML_SERVER`)              |
| `--image-protocol <NAME>`   | `auto`, `kitty`, `iterm2` or `blocks`                         |

Built-in themes: `base16-ocean.dark`, `base16-eighties.dark`,
`base16-mocha.dark`, `base16-ocean.light`, `InspiredGitHub`,
`Solarized (dark)` and `Solarized (light)`.

Run `mdcat --help` for the full list.

## Development

```bash
cargo build
cargo test
cargo clippy --all-features -- -D warnings
cargo run -- test.md
```

Design decisions are recorded in [`docs/adr`](docs/adr).

The screenshots are generated from the Markdown in
[`docs/screenshots`](docs/screenshots) by replaying mdcat's output in
xterm.js inside headless Chromium. To regenerate them (needs Node and `mmdc`):

```bash
cargo build --release
cd docs/screenshots
npm ci
npx playwright install chromium
npm run shoot
```

## License

MIT
