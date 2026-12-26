import { useEffect, useRef, useSyncExternalStore, type ComponentType } from 'react';

/** Icon component accepted by the shared context menu (Prism icon set). */
export type ContextMenuIcon = ComponentType<{
  className?: string;
  'aria-hidden'?: boolean | 'true' | 'false';
  filled?: boolean;
}>;

export type ContextMenuEntry =
  | {
      kind: 'item';
      id: string;
      label: string;
      icon?: ContextMenuIcon | null;
      shortcut?: string;
      danger?: boolean;
      disabled?: boolean;
      checked?: boolean;
      /** Nested menu opened on hover, click or ArrowRight. */
      submenu?: ContextMenuEntry[];
      /** Scroll long submenus (e.g. every notebook in the vault) inside the viewport. */
      scrollable?: boolean;
      onSelect?: () => void;
    }
  | { kind: 'separator'; id: string };

export interface ContextMenuOpenSpec {
  x: number;
  y: number;
  items: ContextMenuEntry[];
  ariaLabel?: string;
  trigger?: HTMLButtonElement | null;
}

export type ContextMenuResolution =
  | { items: ContextMenuEntry[]; ariaLabel?: string }
  | 'native'
  | 'suppress'
  | null;

export type ContextMenuResolver = (event: Event, target: Element | null) => ContextMenuResolution;

interface RegisteredResolver {
  resolver: ContextMenuResolver;
}

const resolvers = new Map<string, RegisteredResolver[]>();
const menuListeners = new Set<() => void>();
const handledEvents = new WeakSet<Event>();
let currentMenu: ContextMenuOpenSpec | null = null;

function notifyMenu() {
  for (const listener of menuListeners) listener();
}

export function subscribeContextMenu(listener: () => void): () => void {
  menuListeners.add(listener);
  return () => menuListeners.delete(listener);
}

export function getContextMenuSnapshot(): ContextMenuOpenSpec | null {
  return currentMenu;
}

export function openContextMenu(spec: ContextMenuOpenSpec): void {
  currentMenu = spec;
  notifyMenu();
}

/** Opens a menu from a panel event and marks the DOM event as already handled. */
export function openContextMenuForEvent(event: Event, spec: Omit<ContextMenuOpenSpec, 'x' | 'y'> & {
  x?: number;
  y?: number;
}): void {
  handledEvents.add(event);
  const mouse = event as MouseEvent;
  currentMenu = {
    ...spec,
    x: spec.x ?? mouse.clientX,
    y: spec.y ?? mouse.clientY,
  };
  notifyMenu();
}

export function wasContextMenuEventHandled(event: Event): boolean {
  return handledEvents.has(event);
}

export function closeContextMenu(): void {
  if (!currentMenu) return;
  currentMenu = null;
  notifyMenu();
}

export function registerContextMenuResolver(
  region: string,
  resolver: ContextMenuResolver,
): () => void {
  const entry: RegisteredResolver = { resolver };
  const list = resolvers.get(region) ?? [];
  list.push(entry);
  resolvers.set(region, list);
  return () => {
    const current = resolvers.get(region);
    if (!current) return;
    const index = current.indexOf(entry);
    if (index >= 0) current.splice(index, 1);
    if (!current.length) resolvers.delete(region);
  };
}

/** Resolves a right-click inside a panel to either menu items, native, or suppress. */
export function resolveContextMenu(
  region: string,
  event: Event,
  target: Element | null,
): ContextMenuResolution {
  const list = resolvers.get(region);
  if (!list?.length) return null;
  for (let index = list.length - 1; index >= 0; index -= 1) {
    const result = list[index].resolver(event, target);
    if (result !== null && result !== undefined) return result;
  }
  return null;
}

/** Registers a panel-scoped, context-aware right-click menu resolver. */
export function useContextMenu(region: string, resolver: ContextMenuResolver): void {
  const resolverRef = useRef(resolver);
  resolverRef.current = resolver;
  useEffect(() => {
    return registerContextMenuResolver(region, (event, target) =>
      resolverRef.current(event, target),
    );
  }, [region]);
}

/** Subscribes the app shell to the currently open menu. */
export function useContextMenuState(): ContextMenuOpenSpec | null {
  return useSyncExternalStore(subscribeContextMenu, getContextMenuSnapshot, getContextMenuSnapshot);
}
