(function () {
  try {
    var saved = localStorage.getItem('openbeans-color-scheme');
    var meta = document.querySelector('meta[name="color-scheme"]');
    if (meta && (saved === 'dark' || saved === 'light')) {
      meta.setAttribute('content', saved);
    }
  } catch (_) {
    // Storage unavailable; fall back to system preference.
  }
})();
