import { describe, expect, it } from 'vitest';
import { linkAction } from '../externalLinks';

describe('linkAction', () => {
  const app = 'http://tauri.localhost/index.html';

  it('sends web and email links to the system', () => {
    for (const href of ['https://example.com/a', 'http://localhost:3000/', 'mailto:a@b.com']) {
      expect(linkAction(href, app)).toBe('external');
    }
  });

  it('never lets a link replace the app', () => {
    for (const href of ['Other.md', '/settings', 'http://tauri.localhost/x']) {
      expect(linkAction(href, app)).toBe('stay');
    }
  });

  it('leaves jumps, media and other schemes alone', () => {
    for (const href of ['#', '#part', 'prism-media://localhost/a', 'blob:http://tauri.localhost/1', 'prism-note:x']) {
      expect(linkAction(href, app)).toBe('default');
    }
  });
});
