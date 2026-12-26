/**
 * True only inside a real Tauri desktop webview. Browser and Playwright
 * harnesses fake `__TAURI_INTERNALS__` for IPC fixtures, so they mark
 * themselves with `__PRISM_WEB_HARNESS__` and keep the web fallback paths.
 */
export function isTauriRuntime(): boolean {
  if (typeof window === 'undefined') return false;
  const host = window as unknown as {
    __TAURI_INTERNALS__?: unknown;
    __TAURI__?: unknown;
    __PRISM_WEB_HARNESS__?: unknown;
  };
  if (host.__PRISM_WEB_HARNESS__ === true) return false;
  return '__TAURI_INTERNALS__' in host || '__TAURI__' in host;
}
