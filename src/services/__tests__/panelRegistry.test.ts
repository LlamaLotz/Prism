import { describe, expect, it, vi } from 'vitest';
import { appController } from '../appController';

vi.stubGlobal('document', { querySelectorAll: () => [] });

const panelOpen = () => {
  return (appController as unknown as { collectState: () => { panels: Record<string, boolean> } }).collectState().panels.research;
};

describe('panel registrations', () => {
  it('gives the panel back to the earlier view when the later one leaves', () => {
    const chat = { open: vi.fn(), close: vi.fn(), isOpen: () => false };
    const sheet = { open: vi.fn(), close: vi.fn(), isOpen: () => true };
    const releaseChat = appController.registerPanel('research', chat);
    const releaseSheet = appController.registerPanel('research', sheet);
    expect(panelOpen()).toBe(true);
    releaseSheet();
    expect(panelOpen()).toBe(false);
    releaseChat();
    expect(panelOpen()).toBeUndefined();
  });
  it('keeps the newest view when an earlier one leaves first', () => {
    const first = appController.registerPanel('research', { open: () => {}, close: () => {}, isOpen: () => false });
    const second = appController.registerPanel('research', { open: () => {}, close: () => {}, isOpen: () => true });
    first();
    expect(panelOpen()).toBe(true);
    second();
    expect(panelOpen()).toBeUndefined();
  });
});
