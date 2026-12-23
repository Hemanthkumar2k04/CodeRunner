// Applies the theme before the page is drawn, to prevent a flash of white. A file of its
// own, because the server does not allow scripts inside the page.
(function () {
  const theme = localStorage.getItem('vite-ui-theme') || 'dark';
  const dark = theme === 'system' ? matchMedia('(prefers-color-scheme: dark)').matches : theme === 'dark';
  document.documentElement.classList.add(dark ? 'dark' : 'light');
})();
