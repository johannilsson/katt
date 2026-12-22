# ADR-0007: Showing SVG and Diagram Files Directly

**Date**: 2026-12-22
**Status**: Accepted

## Context

katt could already draw SVG, Mermaid and PlantUML, but only inside a Markdown
document. `katt logo.svg` parsed the SVG as Markdown and printed its title.
Tools that write SVG files, such as
[diagrams](https://github.com/johannilsson/diagrams), need a quick way to look at
the result in the terminal.

SVGs made for the web often adapt to their surroundings with CSS variables,
`@media (prefers-color-scheme)` and `currentColor`. resvg supports neither
`var()` nor media queries: affected shapes turn black or disappear.

## Decision

**Choose the renderer per source.** `Source::kind()` goes by file extension
(`.svg`, `.mmd`/`.mermaid`, `.puml`/`.plantuml`); anything else is Markdown, as
before. Stdin is Markdown unless the input is an SVG document from start to end.
Kinds can be mixed. Everything after rendering (pagers, reload, resize) is shared.

**Limit it to what katt draws inside Markdown.** Source code, HTML and PDF have
better tools.

**Resolve the CSS before parsing.** `svg::adapt_css()` keeps or drops
`prefers-color-scheme` blocks by the terminal background and substitutes
variables set on the root element. It works on the text and leaves SVGs that use
neither untouched. `currentColor` gets a default through usvg's style sheet
option. SVG images in Markdown get the same treatment.

**Size by CSS pixels, not device pixels.** 8 CSS px is one column, so an SVG has
the same size relative to text on any display. It is rasterized at 3x the size
shown (so again when the terminal is resized) and capped
at 10000 px per side (Kitty's limit) and 16.8 MP. The columns are computed before
the cap, so a large SVG gets less sharp, not smaller.

**Add a backing only when needed.** If over a quarter of the outline against
transparent pixels is close to the terminal background, the image gets a
contrasting backing. SVGs that handle dark mode themselves never do.

**Contain errors to one file.** An SVG that doesn't parse shows the reason in its
place. A file that can't be re-read keeps its last content with a note, where
reload used to give up on all files.

## Consequences

**Benefits**:
- Live preview of any tool that writes SVG: `katt --pager out/*.svg`
- Several `.puml` files share one JVM start

**Trade-offs**:
- `adapt_css()` is not a CSS engine. Variables set on other elements than the
  root are not resolved, and their shapes look as resvg draws them.
- The shell expands `*.svg`, so files added later aren't picked up.
- PlantUML `!include` paths are relative to the working directory, as diagrams
  are piped to `plantuml`, and included files aren't watched.
- iTerm2 and WezTerm show no images in the pager (see Paging in the README).
