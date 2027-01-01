import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useState,
  type CSSProperties,
  type ReactNode,
} from 'react';

export type GlisseMode = 'dark' | 'light';
export type GlisseEffects = 'full' | 'balanced' | 'off';

export interface GlisseThemeState {
  /** True only while Prism is rendering the Liquid Gloss archetype. */
  active: boolean;
  mode: GlisseMode;
  /** Optical budget selected in Appearance settings. */
  effects: GlisseEffects;
}

export interface GlisseThemeProps {
  children: ReactNode;
  /**
   * Optional override used by harnesses and stories. Production leaves this
   * unset so the provider follows the `theme-gloss` / `mode-*` classes App.tsx
   * writes to <html>.
   */
  theme?: GlisseMode;
  /** Optional override for the gloss-active flag. */
  active?: boolean;
  /** Optional override used by harnesses; production reads data-gloss-effects. */
  effects?: GlisseEffects;
  className?: string;
}

const GlisseThemeContext = createContext<GlisseThemeState>({
  active: false,
  mode: 'dark',
  effects: 'full',
});

/** Whether Glisse should render for the current Prism theme. */
export const useGlisseTheme = () => useContext(GlisseThemeContext);

const readDomState = (): GlisseThemeState => {
  if (typeof document === 'undefined') return { active: false, mode: 'dark', effects: 'full' };
  const root = document.documentElement;
  const classes = root.classList;
  const effects = root.dataset.glossEffects;
  return {
    active: classes.contains('theme-gloss'),
    mode: classes.contains('mode-light') ? 'light' : 'dark',
    effects: effects === 'full' || effects === 'balanced' || effects === 'off' ? effects : 'full',
  };
};

const TOKENS = ({
  // Accent / ink
  '--lg-fill': 'var(--color-brand-500)',
  '--lg-on': 'var(--color-brand-500)',
  '--lg-foreground': 'var(--color-text-hi)',
  '--lg-muted': 'var(--color-text-muted)',
  '--lg-selection': 'color-mix(in srgb, var(--color-brand-500) 24%, transparent)',
  '--lg-tab-selection': 'var(--lg-selection)',
  '--lg-ring': 'var(--color-brand-400)',
  '--lg-destructive': 'var(--status-error, #ef4444)',

  // Glass / surfaces
  '--lg-glass': 'var(--color-panel)',
  '--lg-sidebar-glass': 'var(--color-panel)',
  '--lg-glass-active': 'var(--color-surface-hover)',
  '--lg-surface': 'var(--color-surface)',
  '--lg-surface-edge': 'var(--color-border)',
  '--lg-edge': 'var(--color-border)',
  '--lg-hover': 'var(--color-surface-hover)',
  '--lg-separator': 'var(--color-border)',
  '--lg-shadow': 'color-mix(in srgb, var(--color-base) 40%, transparent)',

  // Fields
  '--lg-field-glass': 'var(--color-surface)',
  '--lg-field-glass-active': 'var(--color-surface-hover)',
  '--lg-field-outline': 'var(--color-border)',
  '--lg-field-shade': 'color-mix(in srgb, var(--color-text-hi) 12%, transparent)',
  '--lg-placeholder': 'var(--color-text-muted)',
  '--lg-input-clear': 'var(--color-text-muted)',

  // Glisse geometry knobs
  '--lg-corner-shape': 'squircle',
  '--lg-press-stretch': 'none',
} as unknown) as CSSProperties;

/**
 * Mounts Glisse's token surface once at the application root. It follows
 * App.tsx's theme classes with a MutationObserver and mirrors the active mode
 * onto `data-theme` for glisse's own token fallbacks. When Gloss is active it
 * also marks the real workspace so scoped CSS and the squircle fallback only
 * apply there.
 */
export const GlisseTheme = ({
  children,
  theme,
  active,
  effects,
  className = '',
}: GlisseThemeProps) => {
  const [domState, setDomState] = useState<GlisseThemeState>(readDomState);

  useEffect(() => {
    if (theme !== undefined || active !== undefined || effects !== undefined) return undefined;
    const root = document.documentElement;
    const sync = () => setDomState(readDomState());
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(root, { attributes: true, attributeFilter: ['class', 'data-gloss-effects'] });
    return () => observer.disconnect();
  }, [theme, active, effects]);

  const shownActive = active ?? domState.active;
  const shownMode = theme ?? domState.mode;
  const shownEffects = effects ?? domState.effects;
  // One object until the theme changes: every glass control reads it.
  const state = useMemo<GlisseThemeState>(
    () => ({ active: shownActive, mode: shownMode, effects: shownEffects }),
    [shownActive, shownMode, shownEffects],
  );

  // Glisse's remaining tokens follow `data-theme`, and without one the system
  // colour scheme: portaled surfaces need Prism's mode on the root too.
  useEffect(() => {
    document.documentElement.dataset.theme = state.mode;
    return () => { delete document.documentElement.dataset.theme; };
  }, [state.mode]);

  useEffect(() => {
    const workspace = document.querySelector<HTMLElement>('.liquid-gloss-app');
    if (!workspace) return undefined;
    if (state.active && state.effects === 'full') workspace.setAttribute('data-glisse-backdrop', '');
    else workspace.removeAttribute('data-glisse-backdrop');
    return () => workspace.removeAttribute('data-glisse-backdrop');
  }, [state.active, state.effects]);

  return (
    <GlisseThemeContext.Provider value={state}>
      <div
        className={`glisse-theme-root ${className}`.trim()}
        data-glisse-theme=""
        data-theme={state.mode}
        data-gloss-effects={state.effects}
        data-glisse-refraction={state.active && state.effects !== 'full' ? 'off' : undefined}
        data-glisse-backdrop={state.active && state.effects === 'full' ? '' : undefined}
        style={TOKENS}
      >
        {children}
      </div>
    </GlisseThemeContext.Provider>
  );
};
