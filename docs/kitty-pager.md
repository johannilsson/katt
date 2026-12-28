# Kitty pager

katt's built-in pager (`src/kitty_pager/`), with [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/) support for inline images.

## How it works

The caller builds a `KittyDocument` — a sequence of `DocItem::Text` (ANSI-formatted strings) and `DocItem::Image` (raw RGBA pixel data) items — and hands it to `page_with_refresh()`.

The pager then:

1. **Lays out** the document into terminal rows. Text is split on newlines; images are expanded into one row per cell-height slice so scrolling is row-granular.
2. **Renders frames** using the Kitty graphics protocol. Images are transmitted once (`a=T`) and re-placed from cache (`a=p`) on subsequent frames. Partial images (top- or bottom-cropped) use source-rectangle cropping (`y=`, `h=`) to display a pixel sub-region without rescaling.
3. **Runs an event loop** (via crossterm) in the alternate screen with raw mode. Flicker-free redraws: placements are deleted (`a=d,d=a`), cursor is homed, and lines are overwritten with clear-to-EOL — no full screen clear.

## Key bindings

| Key | Action |
|-----|--------|
| `j` / Down | Scroll down one row |
| `k` / Up | Scroll up one row |
| Ctrl+D | Scroll down half page |
| Ctrl+B | Scroll up half page |
| PageDown | Scroll down full page |
| PageUp | Scroll up full page |
| `g` / Home | Go to top |
| `G` / End | Go to bottom |
| `/` / `?` | Search forward / backward |
| `n` / `N` | Next match / next match the other way |
| `q` / `Q` / Ctrl-C | Quit |
| Esc | End the search, or quit |

## Supported terminals

Works with terminals that implement the Kitty graphics protocol:

- **Kitty**
- **Ghostty**

## Current limitations

- **No mouse support.** Scrolling is keyboard-only.
- **No horizontal scrolling.** Long lines are clipped by the terminal (line-wrap is disabled).
- **Images are protocol-specific.** Only the Kitty graphics protocol is supported; iTerm2/Sixel images will not work.
- **Reflowing is up to the caller.** Text is rendered before entering the pager. Resizing the terminal re-layouts image row counts; the text follows when `refresh` returns a document rendered for the new width.
- **Cell pixel size detection.** The caller (`src/terminal.rs`) uses CSI 16t to query cell dimensions. It falls back to 10x20 if the terminal doesn't respond, which may cause incorrect image row calculations.

## Usage

```rust
use kitty_pager::{KittyDocument, DocItem, KittyImage, PagerOptions, page_with_refresh};

let doc = KittyDocument {
    items: vec![
        DocItem::Text("# Hello\n\nSome text.".to_string()),
        DocItem::Image(KittyImage {
            id: 1,
            rgba_data: pixel_bytes,
            pixel_width: 200,
            pixel_height: 150,
            display_cols: Some(40),
        }),
        DocItem::Text("More text after the image.".to_string()),
    ],
};

let opts = PagerOptions {
    term_width: 80,
    term_height: 24,
    cell: CellSize::new(10, 20).expect("neither side is zero"),
};

// Called while idle; returns a new document when there is one to show.
page_with_refresh(doc, &opts, &mut |_width| None)?;
```

## Dependencies

- `crossterm` — raw mode, alternate screen, key events
- `base64` — encoding image data for the Kitty protocol (`src/kitty_graphics.rs`)
- `anyhow` — error handling
