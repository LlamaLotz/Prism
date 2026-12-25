import type { AppSettings, OmniRouteConfig } from '../types';

/** Dead hosted Google model from earlier releases; migrated to a current model. */
export const LEGACY_GEMINI_MODEL = 'gemini-3.8-flash';
/** Current default Google Gemini model. */
export const DEFAULT_GEMINI_MODEL = 'gemini-2.5-flash';
/** Curated Google models that stay valid (including Gemma 4 31B). */
export const CURATED_GOOGLE_MODELS = ['gemma-4-31b-it', 'gemini-2.5-flash', 'gemini-2.5-pro'] as const;
/** Retired Anthropic snapshot replaced by the current Claude model. */
export const LEGACY_ANTHROPIC_MODEL = 'claude-3-5-sonnet-20241022';
export const DEFAULT_ANTHROPIC_MODEL = 'claude-sonnet-4-5';
/** Previous default semantic similarity threshold (EmbeddingGemma needs 0.48). */
export const LEGACY_SIMILARITY_THRESHOLD = 0.7;
/** Current default semantic similarity threshold (mirrors Rust MIN_SIMILARITY_SCORE). */
export const DEFAULT_SIMILARITY_THRESHOLD = 0.48;

const GOOGLE_API = 'https://generativelanguage.googleapis.com';

/**
 * One-way migration for the retired live-preview editor mode. Settings files
 * that persisted `editor.defaultMode: 'live'` now open in Source mode.
 */
export function migrateEditorMode(settings: AppSettings): {
  settings: AppSettings;
  changed: boolean;
} {
  const value = (settings.editor as { defaultMode?: unknown }).defaultMode;
  if (value === 'live') {
    return {
      settings: {
        ...settings,
        editor: { ...settings.editor, defaultMode: 'edit' },
      },
      changed: true,
    };
  }
  return { settings, changed: false };
}

/**
 * Normalizes the optional Gloss-effects level. Older settings files have no
 * value and should get the balanced default; malformed values also fall back.
 */
export function migrateGlossEffects(settings: AppSettings): {
  settings: AppSettings;
  changed: boolean;
} {
  const value = (settings.appearance as { glossEffects?: unknown }).glossEffects;
  if (value === 'full' || value === 'balanced' || value === 'off') {
    return { settings, changed: false };
  }
  return {
    settings: {
      ...settings,
      appearance: { ...settings.appearance, glossEffects: 'balanced' },
    },
    changed: true,
  };
}

function isGoogleHosted(config: OmniRouteConfig): boolean {
  const baseUrl = typeof config.baseUrl === 'string' ? config.baseUrl : '';
  return config.provider === 'google'
    && baseUrl.trim().toLowerCase().startsWith(GOOGLE_API);
}

function isAnthropic(config: OmniRouteConfig): boolean {
  const baseUrl = typeof config.baseUrl === 'string' ? config.baseUrl : '';
  return config.provider === 'anthropic'
    || baseUrl.trim().toLowerCase().startsWith('https://api.anthropic.com');
}

/**
 * Rewrites the retired Google default model and the retired Anthropic snapshot
 * in settings files. Only hosted endpoints are touched, so a local or proxy
 * endpoint that legitimately serves another model is left alone. Gemma 4 31B
 * and the current Gemini/Claude models remain valid and are never rewritten.
 */
export function migrateLegacyGoogleModel(settings: AppSettings): {
  settings: AppSettings;
  changed: boolean;
} {
  let changed = false;
  const migrateConfig = (config: OmniRouteConfig): OmniRouteConfig => {
    if (isGoogleHosted(config) && config.model === LEGACY_GEMINI_MODEL) {
      changed = true;
      return { ...config, model: DEFAULT_GEMINI_MODEL };
    }
    if (isAnthropic(config) && config.model === LEGACY_ANTHROPIC_MODEL) {
      changed = true;
      return { ...config, model: DEFAULT_ANTHROPIC_MODEL };
    }
    return config;
  };

  const omniRoute = migrateConfig(settings.omniRoute);
  const originalProviders = settings.models?.providers;
  let providers = originalProviders;
  if (originalProviders) {
    const migratedProviders = originalProviders.map(profile => {
      const config = migrateConfig(profile.config);
      let name = profile.name;
      if (isGoogleHosted(profile.config) && name.includes(LEGACY_GEMINI_MODEL)) {
        name = name.replaceAll(LEGACY_GEMINI_MODEL, DEFAULT_GEMINI_MODEL);
      }
      if (isAnthropic(profile.config) && name.includes(LEGACY_ANTHROPIC_MODEL)) {
        name = name.replaceAll(LEGACY_ANTHROPIC_MODEL, DEFAULT_ANTHROPIC_MODEL);
      }
      if (config === profile.config && name === profile.name) return profile;
      if (name !== profile.name) changed = true;
      return { ...profile, name, config };
    });
    if (migratedProviders.some((profile, index) => profile !== originalProviders[index])) {
      providers = migratedProviders;
    }
  }

  if (omniRoute === settings.omniRoute && providers === originalProviders) {
    return { settings, changed: false };
  }
  return {
    settings: {
      ...settings,
      omniRoute,
      ...(settings.models
        ? { models: { ...settings.models, ...(providers ? { providers } : {}) } }
        : {}),
    },
    changed,
  };
}

export function migrateSimilarityThreshold(settings: AppSettings): {
  settings: AppSettings;
  changed: boolean;
} {
  const value = settings.linking?.similarityThreshold;
  if (typeof value === 'number' && Math.abs(value - LEGACY_SIMILARITY_THRESHOLD) < 1e-6) {
    return {
      settings: {
        ...settings,
        linking: {
          ...settings.linking,
          similarityThreshold: DEFAULT_SIMILARITY_THRESHOLD,
        },
      },
      changed: true,
    };
  }
  return { settings, changed: false };
}

/** Combined retired-model migration entry point used by App boot. */
export const migrateRetiredModels = migrateLegacyGoogleModel;
