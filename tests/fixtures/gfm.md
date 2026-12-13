---
title: GFM fixture
---

# GitHub Flavored Markdown

The GFM extensions katt enables, on top of CommonMark.

## Tables

| Left | Center | Right |
|:-----|:------:|------:|
| a | b | c |
| longer cell | `code` | **bold** |
| [link](https://github.com) | ~~struck~~ | 42 |

| Single column |
|---------------|
| row |

## Task lists

- [ ] Unchecked task
- [x] Checked task
- [ ] Task with **formatting** and `code`
  - [x] Nested checked task

1. [x] Ordered task
2. [ ] Another ordered task

## Strikethrough

~~Struck through~~ and ~single tilde~.

## Autolinks

Bare URL: https://github.com and www.example.com, and an email: katt@example.com.

## Footnotes

A sentence with a footnote.[^1] Another with a named one.[^note]

### Heading with a footnote[^1]

| Table | With footnote |
|-------|---------------|
| cell[^note] | plain |

[^1]: The first footnote.
[^note]: A named footnote, with `code`.
