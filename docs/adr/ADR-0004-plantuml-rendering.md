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
- **Non-zero exit = failure**: on a syntax error PlantUML still emits an error
  image but exits non-zero; we show the source as a code block instead.
- **Graceful degradation**: if `plantuml` is missing or fails, the block is
  shown as code with an install hint, exactly like mermaid.

Flags: `--no-plantuml`, `--plantuml-binary <PATH>` (env `PLANTUML_PATH`).
As with mermaid, rendering is disabled in the `minus` pager when a graphics
protocol is active.

## Consequences

- Requires Java (and Graphviz for most non-sequence diagrams) on the user's
  machine; this is an optional dependency, like `mmdc`.
- Each diagram starts a JVM, which adds roughly a second per diagram.
