# ADR-0004: PlantUML Rendering

**Date**: 2026-12-05
**Status**: Accepted

## Context

Mermaid diagrams are rendered as images (ADR-0002, ADR-0003). PlantUML is the
other diagram-as-code format commonly embedded in markdown (` ```plantuml ` or
` ```puml ` fences), and users want it rendered the same way.

## Decision

Shell out to the `plantuml` CLI, mirroring the mermaid approach:

```
PlantUML source (from code fence)
    → wrap in @startuml/@enduml if no @start… line is present
    → plantuml -tpng -pipe -charset UTF-8 -Sdpi=192   (source on stdin, PNG on stdout)
    → load PNG as DynamicImage (image crate)
    → display_cols = min(png_width_px / cell_px, terminal_width_cols)
    → encode via Kitty/iTerm2/blocks protocol
```

- **`-pipe` instead of temp files**: PlantUML reads stdin and writes stdout,
  so no temp files are needed (unlike `mmdc`).
- **PNG, not SVG**: same reason as ADR-0003 — PlantUML renders text with its
  own font stack; `resvg` would not resolve the fonts in its SVG output.
- **`-Sdpi=192`**: 2× the default 96 dpi, so `png_width / cell_px` maps to
  columns correctly on HiDPI terminals (same reasoning as mermaid's `-s`).
- **Default (white) background, no dark theme**: PlantUML PNGs have an opaque
  white background, so they are readable on dark and light terminals alike.
  Dark themes (`-darkmode`, `!theme`) depend on the PlantUML version installed.
  *Updated 2026-12-06:* with background detection, katt now passes `-darkmode`
  on dark terminals, keeping an opaque (dark) background. Tested: 1.2023.13 and
  1.2026.10 render dark with it; 1.2022.7 ignores it and renders white, as
  before; the newer `--dark-mode` spelling is ignored by 1.2023.13. There is
  no in-source equivalent, so `--plantuml-server` diagrams stay light.
- **Non-zero exit = failure**: on a syntax error PlantUML still emits an error
  image but exits non-zero; we show the source as a code block instead.
- **Graceful degradation**: if `plantuml` is missing or fails, the block is
  shown as code with an install hint, exactly like mermaid.

Flags: `--no-plantuml`, `--plantuml-binary <PATH>` (env `PLANTUML_PATH`).
As with mermaid, rendering is disabled in the `minus` pager when a graphics
protocol is active.

## Batching and caching

Each `plantuml` run starts a JVM, which costs roughly a second. Two measures
keep that off the per-diagram path:

- **One run per document.** Before rendering, `render_document` collects all
  PlantUML blocks not yet cached. With two or more, they are sent to a single
  `plantuml -pipe -pipedelimitor <marker> -pipeNoStderr` run. PlantUML writes
  each diagram's PNG followed by the marker line; with `-pipeNoStderr` a
  diagram with an error gets its error text in place of the image, so each
  diagram's outcome is known even though the exit status covers the whole run.
  If the output doesn't split into exactly one result per diagram (an older
  PlantUML without these flags, a block holding several `@start…` diagrams, a
  crash), nothing is cached and each diagram is rendered on its own as before.
  Stdin is written from a separate thread, as PlantUML writes images while
  still reading input and would otherwise deadlock on a full pipe.
- **A diagram cache.** Results (images and failures) are cached by source text
  in `Config::diagram_cache`, shared by every clone of the config. The pager
  re-renders the document on every resize and file change; only new or edited
  diagrams reach `plantuml` (or `mmdc`) again, and a failure is reported once.

## Consequences

- Requires Java (and Graphviz for most non-sequence diagrams) on the user's
  machine; this is an optional dependency, like `mmdc`.
- A document costs one JVM start, not one per diagram; re-renders cost none
  unless a diagram changed.
