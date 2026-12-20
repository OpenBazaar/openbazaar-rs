// Apply the saved appearance before the stylesheet and app paint their first frame.
(() => {
  let preference;
  try { preference = localStorage.getItem('ob-theme'); } catch {}
  const auto = preference !== 'light' && preference !== 'dark';
  const theme = auto
    ? (window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')
    : preference;
  document.documentElement.dataset.obTheme = theme;
})();
