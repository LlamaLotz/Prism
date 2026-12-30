// @ts-nocheck -- Vitest is supplied by the test runner, not the app tsconfig.
import { createElement } from 'react';
import { renderToString } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));

import { LinkHub } from '../LinkHub';

const noop = () => {};
const render = (indexBuilding: boolean) => renderToString(createElement(LinkHub, {
  outbound: [], mentions: [], backlinks: [], related: [], blocks: [], keywords: [],
  deniedEntries: [], deniedLoaded: true, notePath: '/vault/a.md', vaultPath: '/vault', allNotes: [],
  isLoading: false, error: null, indexBuilding,
  onAddKeyword: noop, onDeleteKeyword: noop, onWikiLinkClick: noop, onApproveMention: noop,
  onApproveSemantic: noop, onApproveBlock: noop, onUnlinkLink: noop, onDeny: noop, onRestore: noop,
  onRefresh: noop, onCollapse: noop,
}));

describe('LinkHub during the first semantic index build', () => {
  it('says the index is being built, not that there are no links', () => {
    const html = render(true);
    expect(html).toContain('still being built');
    expect(html).not.toContain('No links found');
  });

  it('says there are no links once the index is ready', () => {
    const html = render(false);
    expect(html).toContain('No links found');
    expect(html).not.toContain('still being built');
  });
});
