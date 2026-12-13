# Website demo

Regenerates the demo videos and posters on the website
(`site/agent-demo-{desktop,mobile}[-light].mp4` and their `-poster.png`s):
a dark and a light version of each, which the page swaps between with its
theme.

```bash
cargo build --release              # from the repository root
cd docs/site-demo
npm ci
npx playwright install chromium   # skip if Playwright's Chromium is already installed
npm run make
```

The katt pane shows katt's real output (`--image-protocol iterm2`, with
`--background` set per theme) for each version of `cat-plan.md`, replayed in
xterm.js in headless Chromium, the same way the README screenshots in
`docs/screenshots` are made. The agent pane is scripted. The storyboard
(documents, prompts, diffs, timing) and both colour themes are at the top of
`make.js`.

Needs `ffmpeg` and `plantuml` on PATH. Set `KATT` to use another katt binary.
