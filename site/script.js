const catToggle = document.getElementById('cat-toggle');
function setCatTheme(theme, remember = false) {
  const dark = theme === 'dark';
  document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  document.querySelector('meta[name="theme-color"]').content = dark ? '#181d19' : '#f8faf7';
  catToggle.setAttribute('aria-label', dark ? 'Switch to black cat (light theme)' : 'Switch to white cat (dark theme)');
  document.getElementById('cat-title').textContent = dark ? 'A wide-awake white cat' : 'A sleepy black cat';
  if (remember) {
    try { localStorage.setItem('katt-theme', theme); } catch { /* The switch also works without storage. */ }
  }
}
catToggle.addEventListener('click', () => {
  setCatTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark', true);
  setDemoLayout();
});
setCatTheme(document.documentElement.dataset.theme);

const copyButton = document.getElementById('copy');
copyButton.addEventListener('click', async () => {
  const commands = document.getElementById('install-commands').textContent;
  const status = document.getElementById('copy-status');
  try {
    await navigator.clipboard.writeText(commands);
    copyButton.textContent = 'Copied!';
    status.textContent = 'Installation commands copied.';
    setTimeout(() => { copyButton.textContent = 'Copy commands'; }, 2200);
  } catch {
    const selection = window.getSelection();
    const range = document.createRange();
    range.selectNodeContents(document.getElementById('install-commands'));
    selection.removeAllRanges();
    selection.addRange(range);
    copyButton.textContent = 'Selected';
    status.textContent = 'Commands selected. Use your device’s copy command.';
    setTimeout(() => { copyButton.textContent = 'Copy commands'; }, 3000);
  }
});

const liveDemo = document.getElementById('live-demo');
const mobileDemo = window.matchMedia('(max-width: 640px)');
const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
let wantsPlayback = !reducedMotion.matches;
function playDemo() {
  const playing = liveDemo.play();
  if (playing) playing.catch(() => {});
}
function setDemoLayout() {
  const position = liveDemo.currentTime || 0;
  // The terminal follows the cat: dark video on the dark theme, light on light.
  const theme = document.documentElement.dataset.theme === 'dark' ? '' : '-light';
  const layout = `${mobileDemo.matches ? 'mobile' : 'desktop'}${theme}`;
  liveDemo.poster = `agent-demo-${layout}-poster.png`;
  liveDemo.onloadedmetadata = () => {
    if (Number.isFinite(liveDemo.duration)) liveDemo.currentTime = Math.min(position, liveDemo.duration);
    if (wantsPlayback && !document.hidden) playDemo();
  };
  liveDemo.src = `agent-demo-${layout}.mp4`;
  if (wantsPlayback && !document.hidden) playDemo();
}
mobileDemo.addEventListener('change', setDemoLayout);
reducedMotion.addEventListener('change', event => {
  if (event.matches) { wantsPlayback = false; liveDemo.pause(); }
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) liveDemo.pause(); else if (wantsPlayback) playDemo();
});
setDemoLayout();
