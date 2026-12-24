/* Page zoom shortcuts for Windows WebView2; macOS uses native menu accelerators. */
(() => {
  'use strict';
  if (window.top !== window || window.__CLAT_NATIVE_FRAME__ !== 'windows') return;
  const actionFor = event => {
    if (!event.ctrlKey || event.altKey || event.metaKey) return null;
    switch (event.code) {
      case 'Equal':
      case 'NumpadAdd':
        return 'zoom_in';
      case 'Minus':
      case 'NumpadSubtract':
        return 'zoom_out';
      case 'Digit0':
      case 'Numpad0':
        return 'zoom_reset';
    }
    if (event.key === '=' || event.key === '+') return 'zoom_in';
    if (event.key === '-' || event.key === '_') return 'zoom_out';
    return event.key === '0' ? 'zoom_reset' : null;
  };
  window.addEventListener('keydown', event => {
    const action = actionFor(event);
    if (!action) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    const invoke = window.__TAURI__?.core?.invoke;
    if (typeof invoke === 'function') {
      void invoke('desktop_page_zoom', { action }).catch(() => {});
    }
  }, true);
})();
