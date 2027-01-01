import { invoke } from '@tauri-apps/api/core';
import { copyText } from '../utils/clipboard';
import { toast } from './toast';

/** Hosts the desktop app serves itself. */
const OWN_HOSTS = ['tauri.localhost', 'prism-media.localhost', 'ipc.localhost'];

const inDesktopApp = () => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/**
 * What a click on `href` has to do in the desktop app: open it outside, do
 * nothing (it would replace the app), or nothing special.
 */
export function linkAction(href: string, page: string): 'external' | 'stay' | 'default' {
  let url: URL;
  let here: URL;
  try {
    here = new URL(page);
    url = new URL(href, here);
  } catch {
    return 'default';
  }
  if (url.protocol === 'mailto:') return 'external';
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return 'default';
  if (url.host !== here.host && !OWN_HOSTS.includes(url.hostname)) return 'external';
  // A jump within the page is fine; loading another one reloads the app.
  return url.pathname === here.pathname && url.search === here.search ? 'default' : 'stay';
}

/** Opens a web or email link in the user's browser or mail program. */
export async function openExternal(url: string): Promise<void> {
  if (!inDesktopApp()) {
    window.open(url, '_blank', 'noopener,noreferrer');
    return;
  }
  try {
    await invoke('open_external_url', { url });
  } catch (error) {
    toast.error(String(error), {
      key: 'open-link',
      title: 'Could not open the link',
      action: { label: 'Copy link', onClick: () => copyText(url) },
    });
  }
}

/**
 * The desktop webview drops new-window requests, so every link is handed over
 * here. Enter on a focused link arrives as a click.
 */
export function installExternalLinks(): () => void {
  if (!inDesktopApp()) return () => {};

  const click = (event: MouseEvent) => {
    // Left button (or keyboard) on click, middle button on auxclick.
    if (event.defaultPrevented || event.button !== (event.type === 'auxclick' ? 1 : 0)) return;
    const link = (event.target as Element | null)?.closest?.('a[href], area[href]');
    if (!link || link.hasAttribute('download')) return;
    const href = link.getAttribute('href') ?? '';
    const action = linkAction(href, window.location.href);
    if (action === 'default') return;
    event.preventDefault();
    if (action === 'external') void openExternal(new URL(href, window.location.href).href);
  };

  // A file or link dropped where nothing takes it would be loaded over the app.
  const drop = (event: DragEvent) => {
    const types = event.dataTransfer?.types;
    if (event.defaultPrevented || !types) return;
    const target = event.target as HTMLElement | null;
    const typing = target?.isContentEditable || target?.tagName === 'INPUT' || target?.tagName === 'TEXTAREA';
    if (types.includes('Files') || (types.includes('text/uri-list') && !typing)) event.preventDefault();
  };

  // Capture: a panel that stops propagation must not swallow its links.
  window.addEventListener('click', click, true);
  window.addEventListener('auxclick', click, true);
  window.addEventListener('dragover', drop);
  window.addEventListener('drop', drop);
  return () => {
    window.removeEventListener('click', click, true);
    window.removeEventListener('auxclick', click, true);
    window.removeEventListener('dragover', drop);
    window.removeEventListener('drop', drop);
  };
}
