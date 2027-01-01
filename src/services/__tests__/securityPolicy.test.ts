import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const read = (file: string) => JSON.parse(readFileSync(new URL(`../../../src-tauri/${file}`, import.meta.url), 'utf8'));

const directives = (policy: string) =>
  Object.fromEntries(policy.split(';').map((part) => part.trim().split(/\s+/)).map(([name, ...values]) => [name, values]));

describe('webview security', () => {
  const security = read('tauri.conf.json').app.security;

  it('allows scripts from the app only and requests to the app only', () => {
    const csp = directives(security.csp ?? '');
    expect(csp['default-src']).toEqual(["'self'"]);
    expect(csp['script-src']).toEqual(["'self'", "'wasm-unsafe-eval'"]);
    expect(csp['connect-src']).not.toContain('https:');
    expect(csp['connect-src']).toContain('ipc:');
    expect(csp['object-src']).toEqual(["'none'"]);
    // What notes and readers need.
    for (const source of ['data:', 'blob:', 'prism-media:', 'http://prism-media.localhost', 'https:']) {
      expect(csp['img-src']).toContain(source);
      expect(csp['media-src']).toContain(source);
    }
    expect(csp['worker-src']).toContain('blob:');
    // Nonces added by the build would switch off 'unsafe-inline' for styles.
    expect(security.dangerousDisableAssetCspModification).toEqual(['style-src']);
    expect(security.devCsp).toBeTruthy();
  });

  it('gives the window no permission to fetch arbitrary addresses', () => {
    const permissions = read('capabilities/default.json').permissions;
    expect(JSON.stringify(permissions)).not.toContain('http:');
  });
});
