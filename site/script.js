const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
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
  const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
  const apply = () => {
    setCatTheme(next, true);
    return setDemoLayout();
  };
  if (document.startViewTransition && !reducedMotion.matches) {
    // Cross-fade the whole page; the demo gets a moment to show the new video first.
    document.startViewTransition(apply);
  } else {
    const root = document.documentElement;
    if (!reducedMotion.matches) root.classList.add('theme-fading');
    apply();
    clearTimeout(catToggle.fadeTimer);
    catToggle.fadeTimer = setTimeout(() => root.classList.remove('theme-fading'), 550);
  }
});
setCatTheme(document.documentElement.dataset.theme);

// While hovered, the cat's eyes follow the pointer a little.
const catSvg = catToggle.querySelector('.cat');
catToggle.addEventListener('pointermove', event => {
  if (event.pointerType !== 'mouse' || reducedMotion.matches) return;
  const box = catSvg.getBoundingClientRect();
  // Between the eyes, in the 340 × 350 viewBox.
  const dx = event.clientX - (box.left + box.width * 180 / 340);
  const dy = event.clientY - (box.top + box.height * 152 / 350);
  const distance = Math.hypot(dx, dy) || 1;
  const reach = Math.min(1, distance / (box.width * .4)) * 4;
  catToggle.style.setProperty('--look-x', `${(dx / distance * reach).toFixed(2)}px`);
  catToggle.style.setProperty('--look-y', `${(dy / distance * reach * .6).toFixed(2)}px`);
});
catToggle.addEventListener('pointerleave', () => {
  catToggle.style.removeProperty('--look-x');
  catToggle.style.removeProperty('--look-y');
});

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
  // Resolves once the new video shows a frame, or soon anyway, so a theme switch never waits long.
  return new Promise(resolve => {
    const done = () => { liveDemo.removeEventListener('seeked', done); liveDemo.removeEventListener('loadeddata', done); resolve(); };
    liveDemo.addEventListener('seeked', done);
    liveDemo.addEventListener('loadeddata', done);
    setTimeout(done, 250);
  });
}
mobileDemo.addEventListener('change', setDemoLayout);
reducedMotion.addEventListener('change', event => {
  if (event.matches) { wantsPlayback = false; liveDemo.pause(); }
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) liveDemo.pause(); else if (wantsPlayback) playDemo();
});
setDemoLayout();
// Fetch the other theme's poster ahead of time so the switch has something to fade to.
window.addEventListener('load', () => {
  for (const layout of ['desktop', 'desktop-light', 'mobile', 'mobile-light']) {
    if (layout.startsWith(mobileDemo.matches ? 'mobile' : 'desktop')) new Image().src = `agent-demo-${layout}-poster.png`;
  }
});
