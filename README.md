# katt

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo/katt-dark.svg">
  <img src="docs/logo/katt-light.svg" alt="The katt cat" width="160" align="right">
</picture>

`cat` for Markdown. Render formatted Markdown in the terminal, with syntax
highlighting, tables, inline images, and real Mermaid and PlantUML diagrams.

![katt rendering headings, inline styles, a block quote, a highlighted Rust code block, a table and a task list](docs/screenshots/formatting.png)

```bash
katt README.md
cat notes.md | katt
katt --pager long-doc.md
katt --pager diagrams/*.svg      # SVG, Mermaid and PlantUML files work too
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
- **SVG, Mermaid and PlantUML files** (`.svg`, `.mmd`, `.puml`) shown directly,
  as many as you like on one page
- **Built-in pagers** that keep images intact while you scroll, and reload when the file changes
- Word-wraps to the terminal width

![katt rendering a Mermaid flowchart inline in the terminal](docs/screenshots/mermaid.png)

## Install

Install from [crates.io](https://crates.io/crates/katt) with a recent Rust toolchain:

```bash
cargo install katt
```

To load images from `http(s)://` URLs, enable the `network-images` feature:

```bash
cargo install katt --features network-images
```

To build from source instead:

```bash
git clone https://github.com/johannilsson/katt
cd katt
cargo install --path .
```

### Mermaid diagrams

Mermaid diagrams work out of the box: katt renders them itself with
[mermaid-rs-renderer](https://github.com/1jehuang/mermaid-rs-renderer), a
pure-Rust renderer, so you don't need Node or a browser.

If a diagram fails to render, katt shows it as a code block with the reason.
If [mermaid-cli](https://github.com/mermaid-js/mermaid-cli) (`mmdc`) is on
your `PATH`, katt tries it for diagrams the built-in renderer rejects. To
render every diagram with `mmdc`, for the closest match to mermaid.js, pass
`--mermaid-binary <PATH>` or set `MMDC_PATH`.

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
often, keep a server running and point katt at it:

```bash
plantuml -picoweb:8080 &                                    # built-in server
docker run -d -p 8080:8080 plantuml/plantuml-server:jetty   # or the official image

katt --plantuml-server http://localhost:8080 doc.md        # or set PLANTUML_SERVER
```

If the server can't be reached, katt falls back to the local `plantuml`.
katt only contacts a server you configure. A public server such as
`https://www.plantuml.com/plantuml` works too, but it receives your diagrams'
contents. Server support is a default Cargo feature (`plantuml-server`);
build with `--no-default-features` to leave it, and its HTTP client, out.

## SVG and diagram files

Besides Markdown, katt shows these files directly. Pass several, of any kind, to
get them on one page, each under its name:

| Extension             | Shown as                                            |
|-----------------------|-----------------------------------------------------|
| `.svg`                | The image                                           |
| `.mmd`, `.mermaid`    | The Mermaid diagram                                 |
| `.puml`, `.plantuml`  | Every `@start…`/`@end…` diagram in the file         |

```bash
katt icons/*.svg
katt --pager flow.mmd            # redrawn each time you save
diagrams render flow.toml | katt # an SVG on stdin is recognised
```

SVGs follow the terminal background: `prefers-color-scheme` and `currentColor`
work as in a browser, and a dark drawing with a transparent background gets a
light backing on a dark terminal (and the other way round). Small icons are
enlarged. A file that can't be drawn shows the reason, and the others are still
shown.

A PlantUML `!include` is resolved from the directory you run katt in, and the
pager doesn't watch included files.

## Terminal support

katt detects your terminal and picks an image protocol automatically:

| Terminal         | Images                      | Pager                          |
|------------------|-----------------------------|--------------------------------|
| Kitty, Ghostty   | Kitty graphics protocol     | Image-aware pager              |
| iTerm2, WezTerm  | iTerm2 inline images        | Text pager, images shown as alt text |
| Anything else    | Unicode half-block approximation | Text pager                |

Override detection with `--image-protocol kitty|iterm2|blocks`, or turn
images off with `--no-images`.

katt also asks the terminal for its background colour (falling back to
`$COLORFGBG`, then dark). Diagrams and code follow it: on a dark background,
Mermaid uses its dark theme and PlantUML its dark mode (PlantUML
1.2023.13 or later; diagrams from `--plantuml-server` stay light); on a light
background, both draw light and code is highlighted with `base16-ocean.light`.
Override with `--background dark|light`.

## Paging

Pass `--pager` to scroll through long documents.

In Kitty and Ghostty, katt uses its own pager
([details](https://github.com/johannilsson/katt/blob/main/docs/kitty-pager.md)), which keeps images and diagrams in
place as you scroll. Keys: `j`/`k` or arrows to scroll, `Ctrl-D`/`Ctrl-B` for
half pages, `PgDn`/`PgUp`, `g`/`G` for top and bottom, and `q` to quit.

In other terminals, katt uses the [minus](https://github.com/arijit79/minus)
pager, which supports `/` search. Graphics escape sequences don't survive
that pager, so images and diagrams fall back to their alt text or source.

Either pager follows the files you are reading: when one changes on disk, katt
re-renders and keeps your scroll position. If a file disappears, its last version
stays on screen with a note. Files created after katt started, even if they would
match a pattern like `*.svg`, aren't picked up. Input piped through stdin isn't
watched.

Both pagers also follow the terminal's size: resize the window and text, tables,
rules and images are laid out again for the new width once you stop resizing.
Pass `--width` to keep a fixed width instead.

## Options

| Option                      | Description                                                   |
|-----------------------------|---------------------------------------------------------------|
| `--pager`                   | Page the output                                               |
| `--width <N>`               | Wrap at `N` columns instead of `$COLUMNS` or the detected width (the pager then stops following resizes) |
| `--theme <NAME>`            | Syntax highlighting theme (default `base16-ocean.dark`, or `base16-ocean.light` on a light background) |
| `--background <BG>`         | `auto`, `dark` or `light`: the terminal background diagrams and code are coloured for |
| `--no-images`               | Don't render images                                           |
| `--no-mermaid`              | Show Mermaid blocks as code                                   |
| `--mermaid-binary <PATH>`   | Render Mermaid with `mmdc` instead of the built-in renderer (`MMDC_PATH`) |
| `--no-plantuml`             | Show PlantUML blocks as code                                  |
| `--plantuml-binary <PATH>`  | Path to `plantuml` (`PLANTUML_PATH`)                          |
| `--plantuml-server <URL>`  | Render PlantUML via a server (`PLANTUML_SERVER`)              |
| `--image-protocol <NAME>`   | `auto`, `kitty`, `iterm2` or `blocks`                         |

Built-in themes: `base16-ocean.dark`, `base16-eighties.dark`,
`base16-mocha.dark`, `base16-ocean.light`, `InspiredGitHub`,
`Solarized (dark)` and `Solarized (light)`.

Run `katt --help` for the full list.

### Shell completions

`katt completions <SHELL>` prints a completion script for `bash`, `zsh`,
`fish`, `powershell` or `elvish`, for example:

```bash
katt completions bash > ~/.local/share/bash-completion/completions/katt
katt completions zsh > ~/.zfunc/_katt     # with ~/.zfunc on $fpath
katt completions fish > ~/.config/fish/completions/katt.fish
```

## Development

```bash
cargo build
cargo test
cargo clippy --all-features -- -D warnings
cargo run -- test.md
```

Design decisions are recorded in [`docs/adr`](docs/adr).

The screenshots are generated from the Markdown in
[`docs/screenshots`](docs/screenshots) by replaying katt's output in
xterm.js inside headless Chromium. To regenerate them (needs Node and `mmdc`):

```bash
cargo build --release
cd docs/screenshots
npm ci
npx playwright install chromium
npm run shoot
```

## License

MIT, see [LICENSE](LICENSE).
