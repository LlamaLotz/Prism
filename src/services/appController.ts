import type { AppPage, NoteFile } from '../types';

// ---------------------------------------------------------------------------
// Full-app autonomous UI controller
//
// The agent calls `ui_*` tools through runAgentTurn. Those tools dispatch to
// registered React bridges (App, Editor, StudyWorkspace, RuntimeActivity,
// SharedChat, Sidebar) and fall back to real DOM interaction for any visible
// control. Every action is deterministic and works against the live app.
// ---------------------------------------------------------------------------

export type UiNavigatePage = 'notes' | 'graph' | 'graph3d' | 'split' | 'notebook' | 'topics' | 'settings';
export type UiPanelId =
  | 'sidebar'
  | 'linkhub'
  | 'versionHistory'
  | 'ingestionLogs'
  | 'jobs'
  | 'research'
  | 'aiAssistant';
export type UiModalId = 'ingest' | 'settings' | 'format' | 'split' | 'new_note' | 'new_folder' | 'new_notebook';
export type UiEditorMode = 'source' | 'read';
export type UiNotebookAction = 'create' | 'open' | 'toggle_source' | 'start_research' | 'generate_tool';

export interface UiNoteRef {
  title?: string;
  path?: string;
  relativePath?: string;
  note?: string;
}

export interface UiModalDescriptor {
  id: string;
  label: string;
}

export interface UiElementDescriptor {
  index: number;
  agentId: string;
  role: string;
  label: string;
  text: string;
  value: string | null;
  checked: boolean | null;
  disabled: boolean;
  tag: string;
  type?: string;
}

export interface UiAppState {
  layout: string;
  activeLayout: string;
  activeNote: { path: string; title: string; relativePath?: string } | null;
  openModals: string[];
  modalDetails: UiModalDescriptor[];
  activeNotebook: { id: string; title: string } | null;
  activeNotebookId: string | null;
  selectedSources: string[];
  activeSettingsTab: string | null;
  panels: Record<string, boolean>;
  editorMode: UiEditorMode | null;
  search: string;
  timestamp: number;
  [key: string]: unknown;
}

export interface UiInspectResult extends UiAppState {
  ok: true;
  tool: 'ui_inspect_screen';
  app: UiAppState;
  elements: UiElementDescriptor[];
}

export interface AppBridgeHandlers {
  navigate?: (page: UiNavigatePage, options?: { settingsTab?: string }) => unknown | Promise<unknown>;
  openNote?: (ref: UiNoteRef) => unknown | Promise<unknown>;
  closeNote?: () => unknown | Promise<unknown>;
  setSidebarOpen?: (open: boolean) => unknown | Promise<unknown>;
  setPanel?: (panel: UiPanelId, open: boolean) => unknown | Promise<unknown>;
  openModal?: (modal: UiModalId, payload?: Record<string, unknown>) => unknown | Promise<unknown>;
  closeModal?: (modal?: UiModalId) => unknown | Promise<unknown>;
  getState?: () => Partial<UiAppState> & { activeNote?: NoteFile | { path: string; title: string } | null };
}

export interface EditorBridgeHandlers {
  switchMode?: (mode: UiEditorMode) => unknown | Promise<unknown>;
  getMode?: () => UiEditorMode;
  typeText?: (text: string, options: { clear: boolean; submit: boolean }) => unknown | Promise<unknown>;
  getSelection?: () => { start: number; end: number } | null;
  openModal?: (modal: 'format' | 'split', payload?: Record<string, unknown>) => unknown | Promise<unknown>;
  closeModal?: (modal: 'format' | 'split') => unknown | Promise<unknown>;
  setLinkHubOpen?: (open: boolean) => unknown | Promise<unknown>;
  isLinkHubOpen?: () => boolean;
  setHistoryOpen?: (open: boolean) => unknown | Promise<unknown>;
  isHistoryOpen?: () => boolean;
  getState?: () => Partial<UiAppState>;
}

export interface NotebookBridgeHandlers {
  action?: (action: UiNotebookAction, input: Record<string, unknown>) => unknown | Promise<unknown>;
  getState?: () => Partial<UiAppState>;
}

export interface PanelHandler {
  open: () => unknown | Promise<unknown>;
  close: () => unknown | Promise<unknown>;
  isOpen?: () => boolean;
}

export interface AgentControlSnapshot {
  controlling: boolean;
  stopped: boolean;
  action: string;
  lastTarget: string | null;
}

const UI_TOOL_DESCRIPTIONS: Array<{ name: string; description: string; input: string }> = [
  { name: 'ui_navigate', description: 'Switch Prism to a page/panel: notes, graph, graph3d, split, notebook, topics or settings.', input: '{"page":"notes|graph|graph3d|split|notebook|topics|settings","settingsTab":"optional"}' },
  { name: 'ui_open_note', description: 'Open a vault note by title, path or relative path.', input: '{"title":"Note title"} or {"path":"/vault/Note.md"}' },
  { name: 'ui_close_note', description: 'Close the active note (empty workspace).', input: '{}' },
  { name: 'ui_toggle_sidebar', description: 'Open or close the vault Sidebar.', input: '{"open":true|false} (omit to toggle)' },
  { name: 'ui_toggle_panel', description: 'Open/close a panel: sidebar, linkhub, versionHistory, ingestionLogs, jobs, research, aiAssistant.', input: '{"panel":"linkhub","open":true|false}' },
  { name: 'ui_switch_editor_mode', description: 'Switch the note editor between source and read mode.', input: '{"mode":"source|read"}' },
  { name: 'ui_open_modal', description: 'Open a modal: ingest, settings, format, split, new_note, new_folder, new_notebook.', input: '{"modal":"ingest","payload":{}}' },
  { name: 'ui_close_modal', description: 'Close a modal by name (or the top-most modal).', input: '{"modal":"settings"}' },
  { name: 'ui_inspect_screen', description: 'Read live Prism state and an indexed list of every visible interactive element (agentId, role, label, state).', input: '{}' },
  { name: 'ui_click', description: 'Click a visible control by data-agent-id, accessible label, visible text or CSS selector. Scrolls it into view and highlights it.', input: '{"target":"agentId, label or selector"}' },
  { name: 'ui_type', description: 'Type text into an input, textarea, contenteditable or the CodeMirror note editor.', input: '{"target":"agentId, label or selector","text":"...","clear":false,"submit":false}' },
  { name: 'ui_press_key', description: 'Press a keyboard key (optionally with ctrl/shift/alt/meta) on the focused element.', input: '{"key":"Enter","ctrl":false,"shift":false,"alt":false,"meta":false}' },
  { name: 'ui_scroll', description: 'Scroll the target (or the active/main scroll surface) by deltaY pixels.', input: '{"target":"optional","deltaY":300}' },
  { name: 'ui_select', description: 'Choose an option in a native select or custom combobox.', input: '{"target":"agentId, label or selector","value":"option value or label"}' },
  { name: 'ui_toggle', description: 'Toggle or set a checkbox, switch or radio control.', input: '{"target":"agentId, label or selector","checked":true|false}' },
  { name: 'ui_notebook_action', description: 'Control the Notebook: create/open a notebook, toggle a source, start research, or generate a study tool.', input: '{"action":"create|open|toggle_source|start_research|generate_tool","...": "action fields"}' },
];

export const UI_AGENT_TOOLS = UI_TOOL_DESCRIPTIONS.map((tool) => ({
  name: tool.name,
  description: tool.description,
  requiresApproval: false,
  category: 'ui',
  input: tool.input,
}));

export const UI_TOOL_NAMES: readonly string[] = UI_TOOL_DESCRIPTIONS.map((tool) => tool.name);
const UI_TOOL_SET = new Set(UI_TOOL_NAMES);

export function isUiToolName(name: string): boolean {
  return UI_TOOL_SET.has(String(name ?? '').trim());
}

/** Input shape hints consumed by systemMessages.ts. */
export const UI_TOOL_INPUTS: Record<string, string> = Object.fromEntries(
  UI_TOOL_DESCRIPTIONS.map((tool) => [tool.name, tool.input]),
);

function collapse(value: string | null | undefined): string {
  return String(value ?? '').replace(/\s+/g, ' ').trim();
}

function isElementVisible(element: Element): boolean {
  if (!(element instanceof HTMLElement) && !(element instanceof SVGElement)) return false;
  if (element.closest('[hidden], [inert]')) return false;
  const ariaHidden = element.closest('[aria-hidden="true"]');
  if (ariaHidden && !element.matches('input, textarea, select, button')) return false;
  const style = getComputedStyle(element);
  if (style.display === 'none' || style.visibility === 'hidden' || style.visibility === 'collapse') return false;
  const rect = element.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return false;
  if (typeof (element as HTMLElement).checkVisibility === 'function') {
    try {
      // Do not reject during the startup shell crossfade (ancestor opacity 0):
      // elements are still laid out and interactive; bounding boxes gate visibility.
      if (!(element as HTMLElement).checkVisibility({ checkVisibilityCSS: true })) return false;
    } catch {
      /* Older engines: rect/style checks above suffice. */
    }
  }
  return true;
}

function isDisabledElement(element: Element): boolean {
  const control = element as { disabled?: boolean };
  if (control.disabled === true) return true;
  if (element.getAttribute('aria-disabled') === 'true') return true;
  if (element.closest('fieldset[disabled]')) {
    const fieldset = element.closest('fieldset[disabled]') as HTMLFieldSetElement;
    if (!element.closest('legend')) return true;
    void fieldset;
  }
  return false;
}

function labelTextFrom(element: Element): string {
  const id = element.getAttribute('aria-labelledby');
  if (id) {
    const label = id
      .split(/\s+/)
      .map((part) => document.getElementById(part)?.textContent ?? '')
      .join(' ');
    if (collapse(label)) return collapse(label);
  }
  return '';
}

function accessibleName(element: Element): string {
  const aria = collapse(element.getAttribute('aria-label'));
  if (aria) return aria;
  const labelledBy = labelTextFrom(element);
  if (labelledBy) return labelledBy;
  const id = element.getAttribute('id');
  if (id) {
    const explicit = document.querySelector(`label[for="${CSS.escape(id)}"]`);
    if (explicit) {
      const text = collapse(explicit.textContent);
      if (text) return text;
    }
  }
  if (element instanceof HTMLInputElement) {
    const labels = element.labels ? Array.from(element.labels).map((l) => collapse(l.textContent)).join(' ') : '';
    if (labels.trim()) return collapse(labels);
  }
  if (element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement) {
    const labels = element.labels ? Array.from(element.labels).map((l) => collapse(l.textContent)).join(' ') : '';
    if (labels.trim()) return collapse(labels);
  }
  const tagName = element.tagName.toLowerCase();
  if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement) {
    const placeholder = collapse(element.getAttribute('placeholder'));
    if (placeholder) return placeholder;
    const title = collapse(element.getAttribute('title'));
    if (title) return title;
  }
  const text = collapse(element.textContent);
  if (text && !(element instanceof HTMLInputElement) && !(element instanceof HTMLTextAreaElement) && !(element instanceof HTMLSelectElement)) {
    return text;
  }
  if (element instanceof HTMLInputElement && ['button', 'submit', 'reset'].includes(element.type)) {
    return collapse(element.value);
  }
  const title = collapse(element.getAttribute('title'));
  if (title) return title;
  const img = element.querySelector('img[alt]');
  if (img) return collapse(img.getAttribute('alt'));
  return tagName ? '' : '';
}

function roleOf(element: Element): string {
  const explicit = element.getAttribute('role');
  if (explicit) return explicit;
  const tag = element.tagName.toLowerCase();
  if (tag === 'button') return 'button';
  if (tag === 'a') return 'link';
  if (tag === 'textarea') return 'textbox';
  if (tag === 'select') return 'combobox';
  if (tag === 'input') {
    const type = (element as HTMLInputElement).type;
    if (type === 'checkbox') return 'checkbox';
    if (type === 'radio') return 'radio';
    if (type === 'range') return 'slider';
    if (type === 'number') return 'spinbutton';
    if (['button', 'submit', 'reset'].includes(type)) return 'button';
    return 'textbox';
  }
  if (element instanceof HTMLElement && element.isContentEditable) return 'textbox';
  return tag;
}

const INTERACTIVE_SELECTOR = [
  'button',
  'a[href]',
  'input:not([type="hidden"])',
  'textarea',
  'select',
  '[role="button"]',
  '[role="tab"]',
  '[role="menuitem"]',
  '[role="menuitemcheckbox"]',
  '[role="menuitemradio"]',
  '[role="option"]',
  '[role="switch"]',
  '[role="radio"]',
  '[role="checkbox"]',
  '[role="combobox"]',
  '[contenteditable="true"]',
  '[data-note-path]',
  '[data-folder-path]',
  '[data-agent-id]',
  '[tabindex]:not([tabindex="-1"])',
].join(', ');

const assignedIds = new WeakMap<Element, string>();
let agentIdCounter = 0;

function slug(value: string): string {
  const cleaned = value.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 48);
  return cleaned || 'control';
}

function ensureAgentId(element: Element): string {
  const existing = element.getAttribute('data-agent-id');
  if (existing) {
    assignedIds.set(element, existing);
    return existing;
  }
  const cached = assignedIds.get(element);
  if (cached) return cached;
  agentIdCounter++;
  const base = `${roleOf(element)}-${slug(accessibleName(element) || element.textContent || element.tagName)}-${agentIdCounter}`;
  element.setAttribute('data-agent-id', base);
  assignedIds.set(element, base);
  return base;
}

function readValue(element: Element): string | null {
  if (element instanceof HTMLInputElement) {
    if (element.type === 'checkbox' || element.type === 'radio') return element.checked ? 'true' : 'false';
    return element.value;
  }
  if (element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement) return element.value;
  if (element instanceof HTMLElement && element.isContentEditable) {
    const cm = element.closest('.cm-editor');
    const scroller = cm?.querySelector('.cm-content');
    return collapse((scroller ?? element).textContent).slice(0, 400);
  }
  return null;
}

function readChecked(element: Element): boolean | null {
  if (element instanceof HTMLInputElement && (element.type === 'checkbox' || element.type === 'radio')) {
    return element.checked;
  }
  const role = roleOf(element);
  if (['switch', 'checkbox', 'radio', 'menuitemcheckbox', 'menuitemradio'].includes(role)) {
    const aria = element.getAttribute('aria-checked');
    if (aria === 'true') return true;
    if (aria === 'false') return false;
    if (element.hasAttribute('aria-pressed')) return element.getAttribute('aria-pressed') === 'true';
  }
  if (element.hasAttribute('aria-pressed')) return element.getAttribute('aria-pressed') === 'true';
  return null;
}

function describeElement(element: Element, index: number): UiElementDescriptor {
  const role = roleOf(element);
  const label = accessibleName(element);
  const text = collapse(element.textContent).slice(0, 200);
  return {
    index,
    agentId: ensureAgentId(element),
    role,
    label,
    text,
    value: readValue(element),
    checked: readChecked(element),
    disabled: isDisabledElement(element),
    tag: element.tagName.toLowerCase(),
    ...(element instanceof HTMLInputElement ? { type: element.type } : {}),
  };
}

function describeTarget(element: Element | null): { agentId?: string; label?: string; tag?: string } | null {
  if (!element) return null;
  return {
    agentId: ensureAgentId(element),
    label: accessibleName(element),
    tag: element.tagName.toLowerCase(),
  };
}

function resolveTarget(target: string, options: { editable?: boolean } = {}): Element | null {
  const raw = String(target ?? '').trim();
  if (!raw) return null;
  const unquote = raw.replace(/^["']|["']$/g, '');

  // 1. data-agent-id exact (agent IDs may be quoted or prefixed with #/@).
  const candidates = Array.from(document.querySelectorAll('[data-agent-id]')).filter(isElementVisible);
  const idMatch = candidates.find((el) => el.getAttribute('data-agent-id') === unquote)
    ?? candidates.find((el) => el.getAttribute('data-agent-id') === unquote.replace(/^[#@]/, ''));
  if (idMatch) return idMatch;

  // 2. CSS selector (only when it looks like one).
  if (/[.[\]#>:~+*]/.test(unquote) || unquote.startsWith('//')) {
    try {
      const selected = document.querySelector(unquote);
      if (selected && isElementVisible(selected)) return selected;
    } catch {
      /* Not a selector: fall through to label matching. */
    }
  }

  // 3. Accessible label / text / placeholder / title / value.
  const needle = collapse(unquote).toLowerCase();
  const scope = Array.from(document.querySelectorAll(INTERACTIVE_SELECTOR)).filter((el) => isElementVisible(el));
  const scored: Array<{ el: Element; score: number }> = [];
  for (const el of scope) {
    const label = accessibleName(el).toLowerCase();
    const text = collapse(el.textContent).toLowerCase();
    const value = (el instanceof HTMLInputElement && ['button', 'submit'].includes(el.type) ? el.value : '').toLowerCase();
    let score = 0;
    if (label === needle || text === needle || value === needle) score = 5;
    else if (label.startsWith(needle) || text.startsWith(needle)) score = 4;
    else if (label.includes(needle) || text.includes(needle)) score = 3;
    if (score && options.editable) {
      const editable = el instanceof HTMLInputElement
        || el instanceof HTMLTextAreaElement
        || el instanceof HTMLSelectElement
        || (el instanceof HTMLElement && el.isContentEditable)
        || !!el.closest('.cm-editor');
      if (editable) score += 2;
    }
    if (score) scored.push({ el, score });
  }
  scored.sort((a, b) => b.score - a.score);
  if (scored.length) {
    // Prefer enabled controls among ties.
    const bestScore = scored[0].score;
    const tied = scored.filter((entry) => entry.score === bestScore);
    return tied.find((entry) => !isDisabledElement(entry.el))?.el ?? tied[0].el;
  }

  // 4. Label element that wraps/for a control.
  const labels = Array.from(document.querySelectorAll('label')).filter((el) => isElementVisible(el));
  const label = labels.find((el) => collapse(el.textContent).toLowerCase() === needle)
    ?? labels.find((el) => collapse(el.textContent).toLowerCase().includes(needle));
  if (label) {
    const control = label.querySelector('input, textarea, select') ?? (label.htmlFor ? document.getElementById(label.htmlFor) : null);
    if (control) return control;
    return label;
  }
  const docLabel = Array.from(document.querySelectorAll('[aria-label], [title]')).find((el) =>
    isElementVisible(el)
    && (collapse(el.getAttribute('aria-label')).toLowerCase() === needle || collapse(el.getAttribute('title')).toLowerCase() === needle));
  return docLabel ?? null;
}

function showRipple(element: Element, kind: 'click' | 'type' | 'select' | 'toggle'): void {
  if (!(element instanceof HTMLElement)) return;
  const rect = element.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return;
  const ripple = document.createElement('div');
  ripple.className = `agent-action-ripple agent-action-ripple--${kind}`;
  ripple.setAttribute('aria-hidden', 'true');
  ripple.style.left = `${Math.round(rect.left - 6)}px`;
  ripple.style.top = `${Math.round(rect.top - 6)}px`;
  ripple.style.width = `${Math.round(rect.width + 12)}px`;
  ripple.style.height = `${Math.round(rect.height + 12)}px`;
  document.body.appendChild(ripple);
  element.classList.add('agent-action-target');
  requestAnimationFrame(() => ripple.classList.add('is-active'));
  const cleanup = () => {
    ripple.remove();
    element.classList.remove('agent-action-target');
  };
  ripple.addEventListener('animationend', cleanup, { once: true });
  window.setTimeout(cleanup, 900);
}

function nativeSetValue(element: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
  if (setter) setter.call(element, value);
  else element.value = value;
  element.dispatchEvent(new Event('input', { bubbles: true }));
  element.dispatchEvent(new Event('change', { bubbles: true }));
}

function findScrollable(start: Element | null): HTMLElement | null {
  let node: Element | null = start;
  while (node && node !== document.documentElement) {
    if (node instanceof HTMLElement) {
      const style = getComputedStyle(node);
      const overflowY = style.overflowY;
      if ((overflowY === 'auto' || overflowY === 'scroll' || overflowY === 'overlay') && node.scrollHeight > node.clientHeight + 1) {
        return node;
      }
    }
    node = node.parentElement;
  }
  const active = document.activeElement;
  if (active && active !== document.body) {
    const scrollable = findScrollable(active);
    if (scrollable) return scrollable;
  }
  // Prefer the largest visible scroll surface in the app shell.
  const visible = Array.from(document.querySelectorAll<HTMLElement>('.message-scroller__viewport, .study-messages, .study-source-preview, .study-assistant, .sidebar-tree, .topics-scroll, .markdown-body, .cm-scroller, [role="tabpanel"]'))
    .filter((el) => isElementVisible(el) && el.scrollHeight > el.clientHeight + 1);
  if (visible.length) {
    visible.sort((a, b) => {
      const ra = a.getBoundingClientRect();
      const rb = b.getBoundingClientRect();
      return rb.width * rb.height - ra.width * ra.height;
    });
    return visible[0];
  }
  return document.scrollingElement instanceof HTMLElement ? document.scrollingElement : document.documentElement;
}

function normalizePanel(panel: unknown): UiPanelId | null {
  const key = String(panel ?? '').toLowerCase().replace(/[^a-z]/g, '');
  if (key === 'sidebar' || key === 'vault' || key === 'vaultsidebar') return 'sidebar';
  if (key === 'linkhub' || key === 'links' || key === 'linkpanel') return 'linkhub';
  if (key === 'versionhistory' || key === 'history' || key === 'timemachine') return 'versionHistory';
  if (key === 'ingestionlogs' || key === 'ingestionlog' || key === 'logs' || key === 'ingestion') return 'ingestionLogs';
  if (key === 'jobs' || key === 'backgroundjobs') return 'jobs';
  if (key === 'research' || key === 'researchpanel') return 'research';
  if (key === 'aiassistant' || key === 'ai' || key === 'assistant' || key === 'copilot' || key === 'aisidebar' || key === 'aipanel') return 'aiAssistant';
  return null;
}

function normalizeModal(modal: unknown): UiModalId | null {
  const key = String(modal ?? '').toLowerCase().replace(/[^a-z]/g, '');
  if (['ingest', 'ingestmodal', 'import', 'ingestcontent'].includes(key)) return 'ingest';
  if (['settings', 'settingspage', 'ai'].includes(key)) return 'settings';
  if (['format', 'formatpreview', 'formatnote'].includes(key)) return 'format';
  if (['split', 'splitpreview', 'splitnote'].includes(key)) return 'split';
  if (['newnote', 'new'].includes(key)) return 'new_note';
  if (['newfolder'].includes(key)) return 'new_folder';
  if (['newnotebook', 'notebook'].includes(key)) return 'new_notebook';
  return null;
}

function isMenuOrOption(element: Element): boolean {
  const role = element.getAttribute('role') ?? '';
  return role === 'option' || role === 'menuitem' || role === 'menuitemcheckbox' || role === 'menuitemradio';
}

function collectOpenModals(): UiModalDescriptor[] {
  const descriptors = new Map<string, UiModalDescriptor>();
  for (const dialog of Array.from(document.querySelectorAll('dialog[open], [role="dialog"]'))) {
    if (!isElementVisible(dialog)) continue;
    const label = dialog.getAttribute('aria-label')
      ?? (() => {
        const id = dialog.getAttribute('aria-labelledby');
        return id ? document.getElementById(id)?.textContent ?? '' : '';
      })()
      ?? '';
    const heading = dialog.querySelector('h1, h2, h3, [id$="-title"]')?.textContent ?? '';
    const name = collapse(label || heading || dialog.textContent || 'dialog').slice(0, 80);
    descriptors.set(name, { id: name, label: name });
  }
  return Array.from(descriptors.values());
}

class AppController {
  private app: AppBridgeHandlers = {};
  private editor: EditorBridgeHandlers = {};
  private notebook: NotebookBridgeHandlers = {};
  private panels = new Map<UiPanelId, PanelHandler>();
  private panelStacks = new Map<UiPanelId, PanelHandler[]>();
  private reported: Partial<UiAppState> = {};
  private listeners = new Set<() => void>();
  private stopListeners = new Set<() => void>();
  private snapshot: AgentControlSnapshot = {
    controlling: false,
    stopped: false,
    action: '',
    lastTarget: null,
  };

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): AgentControlSnapshot => this.snapshot;

  private notify(): void {
    for (const listener of this.listeners) listener();
  }

  private setSnapshot(patch: Partial<AgentControlSnapshot>): void {
    this.snapshot = { ...this.snapshot, ...patch };
    this.notify();
  }

  registerAppBridge = (handlers: AppBridgeHandlers): (() => void) => {
    this.app = handlers;
    return () => {
      if (this.app === handlers) this.app = {};
    };
  };

  registerEditorBridge = (handlers: EditorBridgeHandlers): (() => void) => {
    this.editor = handlers;
    return () => {
      if (this.editor === handlers) this.editor = {};
    };
  };

  registerNotebookBridge = (handlers: NotebookBridgeHandlers): (() => void) => {
    this.notebook = handlers;
    return () => {
      if (this.notebook === handlers) this.notebook = {};
    };
  };

  registerPanel = (panel: UiPanelId, handler: PanelHandler): (() => void) => {
    // Several views can offer the same panel. The newest one answers, and the
    // one before it takes over again when it goes away.
    const stack = this.panelStacks.get(panel) ?? [];
    stack.push(handler);
    this.panelStacks.set(panel, stack);
    this.panels.set(panel, handler);
    return () => {
      const at = stack.lastIndexOf(handler);
      if (at < 0) return;
      stack.splice(at, 1);
      const next = stack.at(-1);
      if (next) this.panels.set(panel, next);
      else this.panels.delete(panel);
    };
  };

  updateState = (patch: Partial<UiAppState>): void => {
    this.reported = { ...this.reported, ...patch };
    this.notify();
  };

  /** Reset per-turn control flags before an agent turn starts. */
  startTurn = (): void => {
    if (this.snapshot.stopped) this.setSnapshot({ stopped: false });
  };

  /** Called when an agent turn finishes. */
  endTurn = (): void => {
    if (this.snapshot.controlling || this.snapshot.stopped || this.snapshot.action) {
      this.setSnapshot({ controlling: false, stopped: false, action: '' });
    }
  };

  /** Compatibility alias used by runAgentTurn's cleanup path. */
  startTurnResetOnly = (): void => {
    /* no-op: endTurn owns cleanup */
  };

  isStopped = (): boolean => this.snapshot.stopped;

  onStop = (listener: () => void): (() => void) => {
    this.stopListeners.add(listener);
    return () => this.stopListeners.delete(listener);
  };

  /** Stop button / Escape: abort the running controller immediately. */
  stop = (): void => {
    if (!this.snapshot.controlling && !this.snapshot.stopped) return;
    this.setSnapshot({ controlling: false, stopped: true, action: '' });
    for (const listener of [...this.stopListeners]) {
      try {
        listener();
      } catch {
        /* Stopping is best-effort across listeners. */
      }
    }
  };

  private beginAction(action: string, targetLabel?: string): void {
    if (this.snapshot.stopped) return;
    this.setSnapshot({
      controlling: true,
      action,
      ...(targetLabel ? { lastTarget: targetLabel } : {}),
    });
  }

  isUiTool = (name: string): boolean => isUiToolName(name);

  toolDefinitions = () => UI_AGENT_TOOLS;

  private collectState(): UiAppState {
    const appState = this.app.getState?.() ?? {};
    const editorState = this.editor.getState?.() ?? {};
    const notebookState = this.notebook.getState?.() ?? {};
    const merged: Record<string, unknown> = {
      ...appState,
      ...editorState,
      ...notebookState,
      ...this.reported,
      panels: {
        ...(appState.panels ?? {}),
        ...(editorState.panels ?? {}),
        ...(notebookState.panels ?? {}),
        ...((this.reported.panels ?? {}) as Record<string, boolean>),
      },
      openModals: [
        ...((appState.openModals ?? []) as string[]),
        ...((editorState.openModals ?? []) as string[]),
        ...((this.reported.openModals ?? []) as string[]),
      ],
    };
    const layout = String(merged.layout ?? merged.activeLayout ?? 'editor');
    const rawNote = merged.activeNote as NoteFile | { path: string; title: string; relativePath?: string } | null | undefined;
    const activeNote = rawNote
      ? {
          path: String(rawNote.path ?? ''),
          title: String(rawNote.title ?? ''),
          ...(rawNote.relativePath ? { relativePath: String(rawNote.relativePath) } : {}),
        }
      : null;
    const domModals = collectOpenModals();
    const stateModals = Array.isArray(merged.openModals) ? (merged.openModals as string[]) : [];
    const modalDetailsMap = new Map<string, UiModalDescriptor>();
    for (const modal of stateModals) modalDetailsMap.set(modal, { id: modal, label: modal });
    for (const modal of domModals) {
      const lowerLabel = modal.label.toLowerCase();
      const alreadyNamed = [...modalDetailsMap.keys()].some((id) => {
        const key = id.toLowerCase();
        return key === lowerLabel || lowerLabel.startsWith(key) || lowerLabel.includes(key);
      });
      if (!alreadyNamed) modalDetailsMap.set(modal.label, modal);
    }
    const modalDetails = Array.from(modalDetailsMap.values());
    const openModals = Array.from(modalDetailsMap.keys());

    const panelState: Record<string, boolean> = { ...(typeof merged.panels === 'object' && merged.panels ? merged.panels as Record<string, boolean> : {}) };
    for (const [panel, handler] of this.panels) {
      try {
        if (handler.isOpen) panelState[panel] = handler.isOpen();
      } catch {
        /* ignore a stale handler */
      }
    }
    const editorMode = editorState.editorMode ?? this.editor.getMode?.() ?? (typeof merged.editorMode === 'string' ? merged.editorMode as UiEditorMode : null);
    const activeNotebookValue = (merged.activeNotebook as { id?: string; title?: string } | null | undefined)
      ?? (typeof merged.activeNotebookId === 'string' && merged.activeNotebookId
        ? { id: merged.activeNotebookId, title: String(merged.activeNotebookTitle ?? '') }
        : null);
    const activeNotebook = activeNotebookValue
      ? { id: String(activeNotebookValue.id ?? ''), title: String(activeNotebookValue.title ?? '') }
      : null;
    const selectedSources = Array.isArray(merged.selectedSources)
      ? (merged.selectedSources as unknown[]).map(String)
      : [];
    const activeSettingsTab = typeof merged.activeSettingsTab === 'string'
      ? merged.activeSettingsTab
      : typeof merged.settingsTab === 'string'
        ? merged.settingsTab
        : null;

    return {
      layout,
      activeLayout: layout,
      activeNote,
      openModals,
      modalDetails,
      activeNotebook,
      activeNotebookId: activeNotebook?.id ?? null,
      selectedSources,
      activeSettingsTab,
      panels: panelState,
      editorMode: editorMode ?? null,
      search: typeof merged.search === 'string' ? merged.search : '',
      timestamp: Date.now(),
    };
  }

  inspectScreen = (): UiInspectResult => {
    const app = this.collectState();
    const elements: UiElementDescriptor[] = [];
    const seen = new Set<Element>();
    for (const element of Array.from(document.querySelectorAll(INTERACTIVE_SELECTOR))) {
      if (seen.has(element)) continue;
      seen.add(element);
      if (!isElementVisible(element)) continue;
      if (element.classList.contains('agent-action-ripple')) continue;
      elements.push(describeElement(element, elements.length));
      if (elements.length >= 400) break;
    }
    return {
      ok: true,
      tool: 'ui_inspect_screen',
      ...app,
      app,
      elements,
    };
  };

  private async setPanelOpen(panel: UiPanelId, open?: boolean): Promise<{ panel: UiPanelId; open: boolean }> {
    const handler = this.panels.get(panel);
    const current = (() => {
      if (handler?.isOpen) {
        try {
          return handler.isOpen();
        } catch {
          /* fall through */
        }
      }
      const reportedPanels = (this.reported.panels ?? {}) as Record<string, boolean>;
      return !!reportedPanels[panel];
    })();
    const desired = typeof open === 'boolean' ? open : !current;
    if (handler) {
      if (desired) await handler.open();
      else await handler.close();
    } else if (this.app.setPanel) {
      await this.app.setPanel(panel, desired);
    } else if (panel === 'sidebar' && this.app.setSidebarOpen) {
      await this.app.setSidebarOpen(desired);
    } else {
      throw new Error(`Panel "${panel}" is not available in the current view.`);
    }
    const reportedPanels = { ...((this.reported.panels ?? {}) as Record<string, boolean>), [panel]: desired };
    this.reported = { ...this.reported, panels: reportedPanels };
    return { panel, open: desired };
  }

  private requireApp(): AppBridgeHandlers {
    return this.app;
  }

  async executeTool(name: string, rawInput: unknown): Promise<Record<string, unknown> & { ok: boolean }> {
    const tool = String(name ?? '').trim();
    if (!UI_TOOL_SET.has(tool)) {
      return { ok: false, tool, error: `Unknown UI tool "${tool}".` };
    }
    if (this.snapshot.stopped) {
      return { ok: false, tool, error: 'Agent stopped by user.' };
    }
    const input: Record<string, unknown> = rawInput && typeof rawInput === 'object' && !Array.isArray(rawInput)
      ? { ...(rawInput as Record<string, unknown>) }
      : {};
    this.beginAction(tool);

    try {
      switch (tool) {
        case 'ui_inspect_screen':
          return this.inspectScreen();

        case 'ui_navigate': {
          const pageRaw = String(input.page ?? input.view ?? input.target ?? '').toLowerCase().replace(/\s+/g, '');
          const page = (pageRaw === 'graph3d' || pageRaw === 'graph-3d' || pageRaw === '3dgraph'
            ? 'graph3d'
            : pageRaw === 'notes' || pageRaw === 'note' || pageRaw === 'editor'
              ? 'notes'
              : pageRaw) as UiNavigatePage;
          if (!['notes', 'graph', 'graph3d', 'split', 'notebook', 'topics', 'settings'].includes(page)) {
            throw new Error(`Unknown page "${String(input.page ?? '')}".`);
          }
          const settingsTab = typeof input.settingsTab === 'string' ? input.settingsTab : typeof input.settings_tab === 'string' ? input.settings_tab : undefined;
          this.beginAction(`Navigate to ${page}`);
          await this.requireApp().navigate?.(page, { settingsTab });
          return { ok: true, tool, page, ...(settingsTab ? { settingsTab } : {}) };
        }

        case 'ui_open_note': {
          const ref: UiNoteRef = typeof rawInput === 'string'
            ? { title: rawInput }
            : {
                ...(typeof input.title === 'string' ? { title: input.title } : {}),
                ...(typeof input.path === 'string' ? { path: input.path } : {}),
                ...(typeof input.relativePath === 'string' ? { relativePath: input.relativePath } : {}),
                ...(typeof input.note === 'string' ? { note: input.note } : {}),
                ...(typeof input.noteId === 'string' ? { path: input.noteId } : {}),
              };
          if (!ref.title && !ref.path && !ref.relativePath && !ref.note) {
            throw new Error('ui_open_note requires a title or path.');
          }
          this.beginAction(`Open note ${ref.title ?? ref.path ?? ref.relativePath ?? ref.note}`);
          const result = await this.requireApp().openNote?.(ref);
          return { ok: true, tool, ref, result };
        }

        case 'ui_close_note': {
          this.beginAction('Close note');
          const result = await this.requireApp().closeNote?.();
          return { ok: true, tool, result };
        }

        case 'ui_toggle_sidebar': {
          const open = typeof input.open === 'boolean' ? input.open : undefined;
          this.beginAction(open === undefined ? 'Toggle sidebar' : `${open ? 'Open' : 'Close'} sidebar`);
          const result = await this.setPanelOpen('sidebar', open);
          return { ok: true, tool, ...result };
        }

        case 'ui_toggle_panel': {
          const panel = normalizePanel(input.panel ?? input.target ?? input.name);
          if (!panel) throw new Error(`Unknown panel "${String(input.panel ?? input.target ?? '')}".`);
          const open = typeof input.open === 'boolean' ? input.open : undefined;
          this.beginAction(`${open === true ? 'Open' : open === false ? 'Close' : 'Toggle'} ${panel}`);
          const result = await this.setPanelOpen(panel, open);
          return { ok: true, tool, ...result };
        }

        case 'ui_switch_editor_mode': {
          const modeRaw = String(input.mode ?? '').toLowerCase();
          const mode: UiEditorMode = modeRaw === 'read' || modeRaw === 'preview' ? 'read' : 'source';
          this.beginAction(`Switch editor to ${mode} mode`);
          if (!this.editor.switchMode) throw new Error('The note editor is not open.');
          await this.editor.switchMode(mode);
          return { ok: true, tool, mode };
        }

        case 'ui_open_modal': {
          const modal = normalizeModal(input.modal ?? input.name ?? input.target);
          if (!modal) throw new Error(`Unknown modal "${String(input.modal ?? '')}".`);
          const payload = input.payload && typeof input.payload === 'object' ? input.payload as Record<string, unknown> : {};
          this.beginAction(`Open ${modal}`);
          if (modal === 'format' || modal === 'split') {
            if (!this.editor.openModal) throw new Error('Open a note before opening this dialog.');
            await this.editor.openModal(modal, payload);
          } else {
            if (!this.requireApp().openModal) throw new Error('Modal bridge is not registered.');
            await this.requireApp().openModal?.(modal, payload);
          }
          return { ok: true, tool, modal };
        }

        case 'ui_close_modal': {
          const modal = input.modal ? normalizeModal(input.modal) : null;
          this.beginAction(modal ? `Close ${modal}` : 'Close modal');
          if (modal === 'format' || modal === 'split') {
            if (this.editor.closeModal) await this.editor.closeModal(modal);
          } else {
            await this.requireApp().closeModal?.(modal ?? undefined);
          }
          return { ok: true, tool, modal: modal ?? 'top' };
        }

        case 'ui_click': {
          const target = String(input.target ?? input.selector ?? input.agentId ?? input.label ?? '').trim();
          if (!target) throw new Error('ui_click requires a target.');
          this.beginAction(`Click ${target}`, target);
          const element = resolveTarget(target);
          if (!element) throw new Error(`No visible control matches "${target}".`);
          if (isDisabledElement(element)) throw new Error(`Control "${target}" is disabled.`);
          element.scrollIntoView({ block: 'center', inline: 'nearest' });
          showRipple(element, 'click');
          await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
          if (element instanceof HTMLElement) {
            element.focus({ preventScroll: true });
            element.click();
          } else {
            element.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, view: window }));
          }
          return { ok: true, tool, target, targetInfo: describeTarget(element) };
        }

        case 'ui_type': {
          const target = String(input.target ?? input.selector ?? input.agentId ?? input.label ?? '').trim();
          const text = String(input.text ?? input.value ?? '');
          const clear = input.clear === true;
          const submit = input.submit === true;
          this.beginAction(`Type into ${target || 'active editor'}`, target || 'editor');
          let element: Element | null = target ? resolveTarget(target, { editable: true }) : document.activeElement;
          if (!element && target) throw new Error(`No visible field matches "${target}".`);

          const cm = element?.closest('.cm-editor') ?? (target && (target === 'editor-content' || target === 'editor-source') ? document.querySelector('.cm-editor') : null);
          if (cm && this.editor.typeText) {
            await this.editor.typeText(text, { clear, submit });
            const targetEl = cm.querySelector('.cm-content') ?? cm;
            if (targetEl instanceof HTMLElement) showRipple(targetEl, 'type');
            return { ok: true, tool, target, mode: 'codemirror', typed: text.length };
          }

          if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
            if (isDisabledElement(element)) throw new Error(`Field "${target}" is disabled.`);
            element.focus();
            const next = clear ? text : `${element.value}${text}`;
            nativeSetValue(element, next);
            showRipple(element, 'type');
            await Promise.resolve();
            if (submit) {
              const enter = new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 13, which: 13, bubbles: true, cancelable: true });
              element.dispatchEvent(enter);
              if (!enter.defaultPrevented && element.form) {
                try {
                  element.form.requestSubmit();
                } catch {
                  /* Some forms cannot submit programmatically. */
                }
              }
            }
            return { ok: true, tool, target, mode: element instanceof HTMLTextAreaElement ? 'textarea' : 'input', value: element.value };
          }

          if (element instanceof HTMLElement && element.isContentEditable) {
            element.focus();
            if (clear) element.textContent = text;
            else element.textContent = `${element.textContent ?? ''}${text}`;
            element.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: text }));
            showRipple(element, 'type');
            return { ok: true, tool, target, mode: 'contenteditable', value: element.textContent ?? '' };
          }

          throw new Error(`Control "${target ?? ''}" is not editable.`);
        }

        case 'ui_press_key': {
          const key = String(input.key ?? '').trim();
          if (!key) throw new Error('ui_press_key requires a key.');
          const modifiers = {
            ctrlKey: input.ctrl === true || input.control === true,
            shiftKey: input.shift === true,
            altKey: input.alt === true,
            metaKey: input.meta === true || input.cmd === true,
          };
          const target: EventTarget = document.activeElement ?? document.body;
          this.beginAction(`Press ${key}`);
          const code = /^[a-z]$/i.test(key) ? `Key${key.toUpperCase()}` : /^[0-9]$/.test(key) ? `Digit${key}` : key;
          const keyCode = key.length === 1 ? key.toUpperCase().charCodeAt(0) : key === 'Enter' ? 13 : key === 'Escape' ? 27 : 0;
          const down = new KeyboardEvent('keydown', { key, code, keyCode, which: keyCode, bubbles: true, cancelable: true, ...modifiers });
          target.dispatchEvent(down);
          if (!down.defaultPrevented && key.length === 1 && !modifiers.ctrlKey && !modifiers.metaKey) {
            target.dispatchEvent(new KeyboardEvent('keypress', { key, code, keyCode, which: keyCode, bubbles: true, cancelable: true, ...modifiers }));
          }
          target.dispatchEvent(new KeyboardEvent('keyup', { key, code, keyCode, which: keyCode, bubbles: true, cancelable: true, ...modifiers }));
          // Some browser-level shortcuts (Space on a button) need a click fallback.
          if ((key === ' ' || key === 'Spacebar' || key === 'Space') && target instanceof HTMLElement && target.matches('button, [role="button"]')) {
            target.click();
          }
          return { ok: true, tool, key, modifiers, targetInfo: target instanceof Element ? describeTarget(target) : null };
        }

        case 'ui_scroll': {
          const deltaY = Number(input.deltaY ?? input.delta ?? input.amount ?? 300) || 0;
          const targetText = typeof input.target === 'string' ? input.target.trim() : '';
          this.beginAction(`Scroll ${deltaY > 0 ? 'down' : 'up'}`);
          const explicit = targetText ? resolveTarget(targetText) : null;
          if (targetText && !explicit) throw new Error(`No visible scroll target matches "${targetText}".`);
          const scrollable = explicit ? findScrollable(explicit) : findScrollable(null);
          if (!scrollable) throw new Error('No scrollable surface is available.');
          const before = scrollable.scrollTop;
          if (typeof scrollable.scrollBy === 'function') scrollable.scrollBy({ top: deltaY, behavior: 'auto' });
          else scrollable.scrollTop = before + deltaY;
          if (scrollable.scrollTop === before) scrollable.scrollTop = before + deltaY;
          return { ok: true, tool, deltaY, scrollTop: scrollable.scrollTop, previousScrollTop: before };
        }

        case 'ui_select': {
          const target = String(input.target ?? input.selector ?? input.agentId ?? input.label ?? '').trim();
          const value = String(input.value ?? input.option ?? input.label ?? input.text ?? '');
          if (!target) throw new Error('ui_select requires a target.');
          if (!value && input.value !== '') throw new Error('ui_select requires a value.');
          this.beginAction(`Select ${value} in ${target}`, target);
          const rawTarget = resolveTarget(target);
          if (!rawTarget) throw new Error(`No visible select matches "${target}".`);
          const targetEl = rawTarget instanceof HTMLLabelElement
            ? (rawTarget.querySelector('select, input') ?? rawTarget.control ?? rawTarget)
            : rawTarget;
          if (targetEl instanceof HTMLSelectElement) {
            if (isDisabledElement(targetEl)) throw new Error(`Select "${target}" is disabled.`);
            const option = Array.from(targetEl.options).find((opt) => opt.value === value || collapse(opt.textContent) === collapse(value) || collapse(opt.textContent).toLowerCase() === value.toLowerCase());
            if (!option) throw new Error(`Option "${value}" was not found in "${target}".`);
            targetEl.value = option.value;
            targetEl.dispatchEvent(new Event('input', { bubbles: true }));
            targetEl.dispatchEvent(new Event('change', { bubbles: true }));
            showRipple(targetEl, 'select');
            return { ok: true, tool, target, value: targetEl.value, label: collapse(option.textContent) };
          }
          // Custom combobox / segmented listbox.
          if (targetEl instanceof HTMLElement) {
            targetEl.click();
            await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
            const options = Array.from(document.querySelectorAll('[role="option"], [role="menuitemradio"], [role="radio"], button')).filter(isElementVisible);
            const choice = options.find((candidate) => {
              const label = accessibleName(candidate);
              return label.toLowerCase() === value.toLowerCase()
                || candidate.getAttribute('data-value')?.toLowerCase() === value.toLowerCase()
                || (candidate as HTMLElement).dataset.value?.toLowerCase() === value.toLowerCase();
            }) ?? options.find((candidate) => accessibleName(candidate).toLowerCase().includes(value.toLowerCase()));
            if (!choice) throw new Error(`Option "${value}" was not found for "${target}".`);
            showRipple(choice, 'select');
            (choice as HTMLElement).click();
            return { ok: true, tool, target, value, label: accessibleName(choice) };
          }
          throw new Error(`Control "${target}" is not a select.`);
        }

        case 'ui_toggle': {
          const target = String(input.target ?? input.selector ?? input.agentId ?? input.label ?? '').trim();
          if (!target) throw new Error('ui_toggle requires a target.');
          this.beginAction(`Toggle ${target}`, target);
          const rawTarget = resolveTarget(target);
          if (!rawTarget) throw new Error(`No visible toggle matches "${target}".`);
          let targetEl: Element = rawTarget;
          if (rawTarget instanceof HTMLLabelElement) {
            const control = rawTarget.querySelector('input[type="checkbox"], input[type="radio"], [role="switch"], [role="checkbox"]') ?? (rawTarget.htmlFor ? document.getElementById(rawTarget.htmlFor) : null);
            if (control) targetEl = control;
          }
          if (isDisabledElement(targetEl)) throw new Error(`Toggle "${target}" is disabled.`);
          const current = readChecked(targetEl);
          if (current === null) throw new Error(`Control "${target}" is not a checkbox or switch.`);
          const desired = typeof input.checked === 'boolean' ? input.checked : !current;
          if (desired !== current) {
            showRipple(targetEl, 'toggle');
            if (targetEl instanceof HTMLElement) {
              targetEl.focus({ preventScroll: true });
              targetEl.click();
            } else {
              targetEl.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, view: window }));
            }
            await Promise.resolve();
          }
          return { ok: true, tool, target, checked: readChecked(targetEl) ?? desired, changed: desired !== current };
        }

        case 'ui_notebook_action': {
          const action = String(input.action ?? input.operation ?? '').toLowerCase().replace(/[^a-z_]/g, '') as UiNotebookAction;
          if (!['create', 'open', 'toggle_source', 'start_research', 'generate_tool'].includes(action)) {
            throw new Error(`Unknown notebook action "${String(input.action ?? '')}".`);
          }
          this.beginAction(`Notebook: ${action}`);
          if (!this.notebook.action) throw new Error('Notebook is not mounted; navigate to the notebook view first.');
          const result = await this.notebook.action(action, input);
          return { ok: true, tool, action, result };
        }

        default:
          return { ok: false, tool, error: `UI tool "${tool}" is not implemented.` };
      }
    } catch (error) {
      return { ok: false, tool, error: String((error as Error)?.message ?? error) };
    }
  }

  /** Alias used by callers/tests that refer to the dispatch bridge. */
  dispatch = (tool: string, input: unknown): Promise<Record<string, unknown> & { ok: boolean }> => this.executeTool(tool, input);
}

export const appController = new AppController();
export default appController;

/** Test helper: clears assigned DOM ids + controller bridges between harnesses. */
export function resetAppControllerForTests(): void {
  appController.endTurn();
  // Assigned ids live on DOM nodes; reloading a harness discards the document.
  agentIdCounter = 0;
}
