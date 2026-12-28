## How it works

```mermaid
flowchart LR
    A[Markdown] --> B(katt)
    B --> C{Terminal}
    C -->|Kitty / Ghostty| D[Kitty graphics]
    C -->|iTerm2 / WezTerm| E[Inline images]
    C -->|Anything else| F[Unicode blocks]
```

Diagrams are drawn with **mermaid-cli** when it is installed, or katt's
built-in renderer, and shown inline as real images — no ASCII art.
