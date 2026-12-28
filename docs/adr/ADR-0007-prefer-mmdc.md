# ADR-0007: Prefer mmdc over the Built-in Mermaid Renderer

**Date**: 2026-12-28
**Status**: Accepted (amends ADR-0006)

## Context

ADR-0006 made `mermaid-rs-renderer` the default and tried `mmdc` only for
diagrams the built-in renderer rejects. It listed the risk that a diagram is
accepted but drawn badly, where that fallback doesn't help.

That happened with our own demo diagram, a left-to-right flowchart with a
three-way decision (#117). The edges leave the diamond from the same corner
and run alongside each other, and the labels float beside their lines. The
problem is in the SVG the renderer produces, so katt can't fix it. The latest
release (0.3.1) has it, and the options we tried didn't help. It is reported
upstream as 1jehuang/mermaid-rs-renderer#174.

## Decision

Use `mmdc` when it is available, and the built-in renderer otherwise.

| Situation                            | Renderer                             |
|--------------------------------------|--------------------------------------|
| `--mermaid-binary` / `MMDC_PATH` set | That `mmdc` only                     |
| `mmdc` on `PATH`                     | `mmdc`, then built-in if `mmdc` fails |
| No `mmdc`                            | Built-in                             |

- The fallback covers an `mmdc` that is installed but can't run, for example
  when Chromium doesn't start.
- An explicit binary has no fallback, so a wrong path or broken install is
  visible instead of silently changing the output.
- When both renderers fail, the hint gives both reasons. Only the first
  non-empty line of `mmdc`'s stderr is kept; the rest is a stack trace.

The pipelines themselves are unchanged (ADR-0003 for `mmdc`, ADR-0006 for the
built-in renderer).

## Alternatives considered

- **Keep the built-in renderer first** and change the demo diagram: hides the
  problem in our screenshot, but not in users' documents.
- **Go back to `mmdc` only**: diagrams would need Node and Chromium again.

## Consequences

**Benefits**:
- Users with `mmdc` get output that matches mermaid.js
- Mermaid still works with nothing installed beyond katt

**Trade-offs**:
- With `mmdc` installed, each new diagram costs a Chromium start again. The
  diagram cache limits this to new and edited diagrams.
- An invalid diagram runs both renderers before it fails.
- The same document can look different on two machines, depending on whether
  `mmdc` is installed.
- There is no flag to force the built-in renderer when `mmdc` is on `PATH`.

Revisit the order if the built-in renderer's layout improves.
