// Bridge for reading the mounted editor's live draft without copying state on
// every keystroke. The editor registers a provider; callers (duplicate, restore)
// ask for the current note path and text synchronously.
export interface EditorDraftSnapshot {
  path: string;
  content: string;
}

type Provider = () => EditorDraftSnapshot | null;

let provider: Provider | undefined;

export function registerEditorDraftProvider(handler: Provider): () => void {
  provider = handler;
  return () => {
    if (provider === handler) provider = undefined;
  };
}

export function currentEditorDraft(): EditorDraftSnapshot | null {
  try {
    return provider?.() ?? null;
  } catch {
    return null;
  }
}

/** Tells the mounted editor to forget its dirty flag for a discarded note. */
export function discardEditorDraft(path: string): void {
  if (!path) return;
  try {
    window.dispatchEvent(new CustomEvent('prism-editor-discard', { detail: { path } }));
  } catch {
    // CustomEvent unavailable in restricted previews.
  }
}
