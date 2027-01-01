// What the app and the splash tell each other. The splash lives outside the
// app tree (SplashShell), so nothing the app remounts can restart it.
import { useSyncExternalStore } from 'react';

export interface SplashState {
  /** True while the app is still booting. */
  loading: boolean;
  /** The app icon from settings; undefined until they are loaded. */
  logo?: string;
  /** The splash started to fade and the app shell may show. */
  revealed: boolean;
  /** The splash has left. */
  gone: boolean;
}

let state: SplashState = { loading: true, logo: undefined, revealed: false, gone: false };
const listeners = new Set<() => void>();

function set(patch: Partial<SplashState>) {
  if ((Object.keys(patch) as (keyof SplashState)[]).every((key) => state[key] === patch[key])) return;
  state = { ...state, ...patch };
  listeners.forEach((listener) => listener());
}

export const splashStore = {
  get: () => state,
  subscribe: (listener: () => void) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  },
  set,
  reveal: () => set({ revealed: true }),
  finish: () => set({ gone: true }),
};

export const useSplash = () => useSyncExternalStore(splashStore.subscribe, splashStore.get);
