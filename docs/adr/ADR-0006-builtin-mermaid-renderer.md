# ADR-0006: Built-in Mermaid Rendering with mermaid-rs-renderer

**Date**: 2026-12-07
**Status**: Accepted (amends ADR-0002 and ADR-0003; renderer order changed by ADR-0007)

## Context

ADR-0002 and ADR-0003 render Mermaid by shelling out to `mmdc`
(mermaid-cli). That needs Node.js, an npm install and a headless
Chromium, all outside katt. A fresh `cargo install katt` therefore shows Mermaid
diagrams as code blocks with an install hint, and every new diagram costs a
browser start of about two seconds. Chromium also fails in some sandboxed
and CI environments.

[mermaid-rs-renderer](https://github.com/1jehuang/mermaid-rs-renderer)
(`mmdr`) is a pure-Rust Mermaid parser, layout engine and SVG renderer. It
supports the common diagram types (flowchart, sequence, class, state, ER, pie,
gantt, timeline, journey, mindmap, git graph and more), ports Mermaid's
`default` and `dark` themes, and renders in milliseconds.

## Decision

Render Mermaid in-process with `mermaid-rs-renderer` by default, and keep
`mmdc` as an option.

**Pipeline:**
```
Mermaid source
    → mermaid_rs_renderer::render_with_options (theme: dark / default)
    → SVG, theme background set to "transparent"
    → images::rasterize_svg at 3× (resvg, system fonts loaded once)
    → display_diagram (natural size, ADR-0003)
```

- The dependency uses `default-features = false`: we don't need its CLI
  (`clap`), and we rasterize with our own `resvg`, which is the same version.
- `--mermaid-binary` / `MMDC_PATH` now means "render with this `mmdc`". It no
  longer defaults to `mmdc`.
- If no binary is given and the built-in renderer rejects a diagram (bad
  syntax or an unsupported type), katt tries `mmdc` if it is on `PATH`.
- If rendering fails, the code block's hint shows the reason. An install
  hint for `mmdc` appears only when `mmdc` was explicitly requested.

## Why the font problem from ADR-0003 doesn't come back

ADR-0003 moved away from SVG because `mmdc`'s SVG names fonts that `resvg`
couldn't resolve, so labels disappeared. `mmdr` writes its SVG for `resvg`.
Its font-family lists end in common system fonts (`DejaVu Sans`,
`Liberation Sans`, `sans-serif`), and it measures text with the same font
database when it lays out a diagram. Labels render and fit their boxes.

## Consequences

**Benefits**:
- Mermaid works with nothing installed beyond katt
- Rendering takes milliseconds instead of a Chromium start per diagram
- No temp files or subprocesses on the default path

**Trade-offs**:
- Output follows mermaid.js closely, but not pixel-for-pixel. Users who need
  exact output can use `--mermaid-binary`.
- New Mermaid syntax reaches katt only when `mmdr` supports it. Until then,
  the `mmdc` fallback covers diagrams `mmdr` can't render.
- More crates in the build (`fontdb`, `regex`, `json5`, `serde_json`, …)

**Risks**:
- `mmdr` is young (0.3). A parser that accepts a diagram but draws it badly
  produces no error, so the `mmdc` fallback doesn't help there.
- Text renders only if a system font matches the theme's font list. Machines
  with no fonts at all get boxes without labels.
