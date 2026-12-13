// Restore the chosen cat before the stylesheet paints.
(() => {
  let theme = 'light';
  try { if (localStorage.getItem('katt-theme') === 'dark') theme = 'dark'; } catch {}
  document.documentElement.dataset.theme = theme;
  document.querySelector('meta[name="theme-color"]').content = theme === 'dark' ? '#181d19' : '#f8faf7';
})();
