// Regenerates the agent demo videos and posters for the website (site/).
//
//   cargo build --release
//   cd docs/site-demo
//   npm ci
//   npx playwright install chromium   # skip if Playwright's Chromium is already installed
//   npm run make
//
// Like katt's README screenshots (docs/screenshots), katt's
// real output for each version of cat-plan.md is replayed in xterm.js inside
// headless Chromium. Only the agent pane is scripted. Needs `ffmpeg` and
// `plantuml` on PATH. Set KATT to use a different katt binary.

const { chromium } = require('playwright');
const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const katt = process.env.KATT || path.join(__dirname, '../../target/release/katt');
const site = path.join(__dirname, '../../site');

const LAYOUTS = {
  desktop: { width: 1440, height: 700, font: 22, pad: 28, barHeight: 64 },
  mobile: { width: 840, height: 1320, font: 30, pad: 30, barHeight: 66 },
};

// Both use the site's palette (style.css), so the video sits in the page.
// `terminal` is the ANSI palette katt's output is drawn with.
const THEMES = {
  dark: {
    background: 'dark',
    suffix: '',
    colours: { bg: '#1c211d', bar: '#232b24', line: '#394436', ink: '#e4e9df', muted: '#97a58c',
      you: '#c4f399', agent: '#8fd0c4', add: '#c4f399', del: '#ef9a8a' },
    terminal: { blue: '#c4f399', brightBlue: '#d4f7b3', cyan: '#8fd0c4', brightCyan: '#a9e0d5',
      green: '#a8d98a', yellow: '#e8d38f', magenta: '#d4a5d9', red: '#ef9a8a' },
  },
  light: {
    background: 'light',
    suffix: '-light',
    colours: { bg: '#f0f3ed', bar: '#e4e9df', line: '#cfd7c9', ink: '#1c211d', muted: '#586354',
      you: '#467724', agent: '#2a7568', add: '#467724', del: '#b4483a' },
    terminal: { blue: '#467724', brightBlue: '#3b6620', cyan: '#2a7568', brightCyan: '#22635a',
      green: '#467724', yellow: '#8a6a12', magenta: '#8a4a90', red: '#b4483a',
      white: '#586354', brightWhite: '#1c211d', black: '#1c211d', brightBlack: '#586354' },
  },
};

// The versions of cat-plan.md the agent saves, in order.
const plan = (flow, next) => `# A very busy cat

An ambitious afternoon.

\`\`\`plantuml
left to right direction
hide circle
hide empty members
skinparam padding 6
${flow}
\`\`\`

**Next:** ${next}
`;
const DOCS = [
  plan('Wake --> Snack', 'stretch before snacks.'),
  plan('Wake --> Stretch\nStretch --> Snack', 'leave time for a nap.'),
  plan('Wake --> Stretch\nStretch --> Snack\nSnack --> Nap', 'repeat as necessary.'),
];

// Each turn: what you ask, what the agent says, the diff it saves.
const TURNS = [
  { ask: 'Add a stretch before the snack.', reply: 'Making room for a stretch.',
    diff: [['del', '- Wake --> Snack'], ['add', '+ Wake --> Stretch'], ['add', '+ Stretch --> Snack']] },
  { ask: 'Add a nap after the snack.', reply: 'Adding a much-needed nap.',
    diff: [['add', '+ Snack --> Nap']] },
];

const TYPE_MS = 55; // per character, typing into the agent
const STREAM_MS = 30; // per character, the agent's reply

// Builds the frame list: [{ lines, doc, ms }].
function storyboard() {
  const frames = [];
  const push = (lines, doc, ms) => frames.push({ lines, doc, ms });
  let doc = 0;
  push([{ kind: 'you', text: '', cursor: true }], doc, 900);
  for (const turn of TURNS) {
    for (let i = 1; i <= turn.ask.length; i++) {
      push([{ kind: 'you', text: turn.ask.slice(0, i), cursor: true }], doc, TYPE_MS);
    }
    const asked = [{ kind: 'you', text: turn.ask }];
    push(asked, doc, 600);
    for (let i = 2; i <= turn.reply.length; i += 2) {
      push([...asked, { kind: 'agent', text: turn.reply.slice(0, i) }], doc, STREAM_MS * 2);
    }
    let lines = [...asked, { kind: 'agent', text: turn.reply }];
    push(lines, doc, 500);
    lines = [...lines, { kind: 'file', text: 'cat-plan.md' }];
    for (const [kind, text] of turn.diff) {
      lines = [...lines, { kind, text }];
      push(lines, doc, 250);
    }
    lines = [...lines, { kind: 'ok', text: '✓ Saved cat-plan.md' }];
    push(lines, doc, 450);
    doc += 1; // katt picks up the save
    push(lines, doc, 3000);
  }
  return frames;
}

// xterm.js's image addon rejects iTerm2 images without the optional `size=`
// field, which katt leaves out (iTerm2 and WezTerm don't need it).
const addImageSize = out =>
  out.replace(/\x1b\]1337;File=([^:]*):([A-Za-z0-9+/=]+)/g, (_, header, b64) =>
    `\x1b]1337;File=${header};size=${Buffer.from(b64, 'base64').length}:${b64}`);

function renderDocs(tmp, cols, background) {
  return DOCS.map((source, i) => {
    const file = path.join(tmp, `cat-plan-${i}.md`);
    fs.writeFileSync(file, source);
    const out = execFileSync(
      katt,
      ['--width', String(cols - 2), '--image-protocol', 'iterm2', '--background', background, file],
      { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
    );
    return addImageSize(out);
  });
}

(async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'katt-demo-'));
  const browser = await chromium.launch();
  const frames = storyboard();
  for (const [name, layout] of Object.entries(LAYOUTS)) for (const theme of Object.values(THEMES)) {
    const page = await browser.newPage({ viewport: { width: layout.width, height: layout.height } });
    await page.goto('file://' + path.join(__dirname, 'stage.html'));
    await page.evaluate(() => Promise.all([
      document.fonts.load('22px "JetBrains Mono"'), document.fonts.load('bold 22px "JetBrains Mono"')]));
    // Fit the terminal to its pane: measure a cell, then size katt to match.
    const cols = await page.evaluate(({ layout, name }) => {
      document.body.className = name;
      document.documentElement.style.setProperty('--font', `${layout.font}px`);
      document.documentElement.style.setProperty('--pad', `${layout.pad}px`);
      document.getElementById('stage').style.width = `${layout.width}px`;
      const probe = document.createElement('span');
      probe.style.cssText = `font: ${layout.font}px "JetBrains Mono"; position: absolute`;
      probe.textContent = 'x'.repeat(100);
      document.body.append(probe);
      const cell = probe.getBoundingClientRect().width / 100;
      probe.remove();
      const terms = document.getElementById('terms');
      return Math.floor((terms.clientWidth - 2 * layout.pad) / cell);
    }, { layout, name });
    // katt is told the background: its output isn't a terminal it could ask.
    const outputs = renderDocs(tmp, cols, theme.background);
    await page.evaluate(args => window.setup(args),
      { ...layout, layout: name, cols, outputs, colours: theme.colours, terminal: theme.terminal });

    // Screenshot each distinct frame once, then let ffmpeg hold it for its duration.
    const dir = fs.mkdtempSync(path.join(tmp, `${name}-`));
    const list = [];
    for (const [i, frame] of frames.entries()) {
      await page.evaluate(f => window.frame(f), frame);
      const png = path.join(dir, `${String(i).padStart(4, '0')}.png`);
      await (await page.$('#stage')).screenshot({ path: png });
      list.push(`file '${png}'\nduration ${frame.ms / 1000}`);
    }
    list.push(`file '${path.join(dir, `${String(frames.length - 1).padStart(4, '0')}.png`)}'`);
    fs.writeFileSync(path.join(dir, 'list.txt'), list.join('\n') + '\n');

    const video = path.join(site, `agent-demo-${name}${theme.suffix}.mp4`);
    execFileSync('ffmpeg', [
      '-v', 'error', '-y', '-f', 'concat', '-safe', '0', '-i', path.join(dir, 'list.txt'),
      '-vf', 'fps=30,format=yuv420p', '-c:v', 'libx264', '-preset', 'slow', '-crf', '20',
      '-tune', 'stillimage', '-movflags', '+faststart', '-an', video,
    ]);
    // The poster is the last frame: both edits made, katt up to date.
    fs.copyFileSync(path.join(dir, `${String(frames.length - 1).padStart(4, '0')}.png`),
      path.join(site, `agent-demo-${name}${theme.suffix}-poster.png`));
    console.log(`wrote ${path.relative(process.cwd(), video)} (${cols} columns)`);
    await page.close();
  }
  await browser.close();
  fs.rmSync(tmp, { recursive: true, force: true });
})().catch(err => {
  console.error(err);
  process.exit(1);
});
