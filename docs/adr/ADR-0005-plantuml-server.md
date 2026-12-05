# ADR-0005: Optional PlantUML Server Rendering

**Date**: 2026-12-05
**Status**: Accepted

## Context

Rendering PlantUML locally starts a JVM, about a second per run (ADR-0004
batches a document into one run and caches results, but the first render
still pays it). Users who render PlantUML often may already run a PlantUML
server, which answers in milliseconds.

## Decision

Add `--plantuml-server <URL>` (env `PLANTUML_SERVER`). When set, each
diagram is fetched as `GET <URL>/png/<encoded source>`.

- **Encoding**: PlantUML's standard text encoding (raw deflate, then base64
  with the `0-9A-Za-z-_` alphabet). Unlike the `~h` hex form, it keeps URLs
  short enough for servers' URL length limits. `flate2` was already in the
  build through the `png` decoder.
- **Compatible servers**: PlantUML's built-in `plantuml -picoweb` (serves
  both `/png/` and `/plantuml/png/`), the official `plantuml/plantuml-server`
  image, and public servers such as `https://www.plantuml.com/plantuml`.
- **HiDPI**: a URL can't carry `-Sdpi=192`, so `skinparam dpi 192` is added
  after the `@startuml` line. Other diagram kinds (ditaa, salt, …) don't all
  accept skinparams and render at the server's default resolution.
- **Errors vs outages**: an HTTP error with an `X-PlantUML-Diagram-Error`
  header, or a 400, means the diagram itself is wrong; it is shown as code
  without trying the local `plantuml`, which would fail the same way. A
  connection failure, timeout (30 s) or other HTTP error means the server is
  unavailable: it is reported once, not tried again for the rest of the run,
  and the remaining diagrams are rendered locally (batched, per ADR-0004).
- **Opt-in only, no default URL**: a default public server would send
  document contents to a third party without the user asking for it.
- **mdcat doesn't start or manage the server.** mdcat is short-lived; a
  server it started would either be killed after every run (no gain) or
  outlive it in the background (surprising). Users run their own.
- **Feature flag**: `plantuml-server` (default on) pulls in `ureq`. Builds
  with `--no-default-features` keep the flag, report it as not compiled in,
  and fall back to the local `plantuml`.

## Alternatives considered

- **Kroki** (`kroki.io` or self-hosted) renders both PlantUML and Mermaid
  over one HTTP API and could replace both `plantuml` and `mmdc`. Worth
  revisiting if a server-based mermaid path is wanted; for now PlantUML's own
  servers cover the need without changing the mermaid pipeline.
- **`POST` the source** instead of encoding it in the URL: the built-in
  server (`POST /render`, JSON) and `plantuml-server` (`POST /png`) use
  different request formats, while `GET /png/<encoded>` works on both.

## Consequences

- With a server, a document's diagrams cost one HTTP request each (on a
  reused connection) instead of a JVM start.
- The default build includes an HTTP client, though it is only used when a
  server URL (or a remote image with `network-images`) is given.
