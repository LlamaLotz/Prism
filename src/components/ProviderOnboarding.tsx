import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import type {
  LocalLlmDownloadProgressEvent,
  LocalLlmStatus,
  LocalLlmTierId,
  OAuthDeviceCodeEvent,
  OAuthProvider,
  OAuthSession,
  OmniRouteConfig,
  ProviderModel,
} from '../types';
import {
  API_PROVIDERS,
  getApiProvider,
  KILO_FREE_SUGGESTIONS,
  OPENAI_CHATGPT_SUGGESTIONS,
} from '../services/apiProviders';
import {
  authDisconnect,
  authStartOAuth,
  detectLocalProviders,
  providerListModels,
  providerTestConnection,
  subscribeOAuthDeviceCode,
} from '../services/providerRuntime';
import {
  LOCAL_QWEN_MODEL_ID,
  localLlmCancelDownload,
  localLlmDelete,
  localLlmDownload,
  localLlmStart,
  localLlmStatus,
  localLlmStop,
  subscribeLocalLlmDownloadProgress,
} from '../services/localLlm';
import { copyText } from '../utils/clipboard';
import { Check, Copy, ExternalLink, Loader2 } from './icons';
import { OpenRouterFreeModels } from './OpenRouterFreeModels';
import { ProviderModelChips, isKiloFreeModel } from './ProviderModelChips';
import './provider-onboarding.css';

type OnboardingTab = 'signin' | 'apiKey' | 'local';
type SignInProvider = Exclude<OAuthProvider, 'google'>;

const PRISM_LOCAL_PROVIDER = 'prism-local';
const PRISM_LOCAL_BASE_URL = 'local://prism-qwen';
const OPENROUTER_DEFAULT_MODEL = 'openrouter/free';

interface SignInOption {
  id: SignInProvider;
  title: string;
  subtitle: string;
  busySubtitle: string;
}

/** Locked sign-in order: OpenRouter -> Kilo AI Gateway -> ChatGPT. */
const SIGN_IN_OPTIONS: SignInOption[] = [
  {
    id: 'openrouter',
    title: 'Sign in with OpenRouter',
    subtitle: 'Free & multi-model router',
    busySubtitle: 'Waiting for browser sign-in…',
  },
  {
    id: 'kilo',
    title: 'Sign in with Kilo AI Gateway',
    subtitle: 'Free auto-routed models',
    busySubtitle: 'Waiting for browser approval…',
  },
  {
    id: 'openai',
    title: 'Sign in with ChatGPT',
    subtitle: 'Plus, Pro, Go & Business',
    busySubtitle: 'Waiting for ChatGPT sign-in…',
  },
];

const SIGN_IN_PRESETS: Record<SignInProvider, { provider: SignInProvider; baseUrl: string; model: string }> = {
  openrouter: {
    provider: 'openrouter',
    baseUrl: 'https://openrouter.ai/api/v1',
    model: OPENROUTER_DEFAULT_MODEL,
  },
  kilo: {
    provider: 'kilo',
    baseUrl: 'https://ai-gateway.kilo.ai/api/v1',
    model: 'kilo-auto/free',
  },
  openai: {
    provider: 'openai',
    baseUrl: 'https://api.openai.com/v1',
    model: 'gpt-5.4-mini',
  },
};
/** Lightweight bus event so App refreshes `local_llm_status()` immediately. */
export const LOCAL_LLM_CHANGED_EVENT = 'prism:local-llm-changed';

function emitLocalLlmChanged() {
  if (typeof window === 'undefined') return;
  try {
    window.dispatchEvent(new CustomEvent(LOCAL_LLM_CHANGED_EVENT));
  } catch {
    /* CustomEvent unavailable in restricted previews. */
  }
}

/** Canonical `prism-local` provider patch for a downloaded Qwen 3.5 tier. */
export function prismLocalConfigPatch(tierId: string): Partial<OmniRouteConfig> {
  return {
    provider: PRISM_LOCAL_PROVIDER,
    baseUrl: PRISM_LOCAL_BASE_URL,
    model: tierId,
    apiKey: '',
    credentialRef: undefined,
    authMode: 'local',
    accountLabel: undefined,
    oauthProvider: undefined,
    tokenExpiresAt: undefined,
  };
}

export interface ProviderOnboardingProps {
  config: OmniRouteConfig;
  /** Applies the chosen provider/model/credentials to settings. */
  onChange?: (patch: Partial<OmniRouteConfig>) => void | Promise<unknown>;
  /**
   * Settings-page hook: persists the patch to `~/.prism/settings.json`
   * immediately (used on OAuth completion and Qwen 3.5 enablement).
   */
  onAutoSave?: (patch: Partial<OmniRouteConfig>) => void | Promise<unknown>;
  /** Optional jump to full Settings from the first-run card. */
  onOpenSettings?: () => void;
  /** 'first-run' shows the compact welcome card; 'settings' embeds in Settings → AI. */
  variant?: 'first-run' | 'settings';
}

function oauthProviderFromRef(credentialRef?: string): OAuthProvider | null {
  if (!credentialRef) return null;
  const match = /^oauth:(openrouter|kilo|openai|google):/.exec(credentialRef);
  return match ? (match[1] as OAuthProvider) : null;
}

function oauthProviderDisplayName(provider: OAuthProvider): string {
  if (provider === 'kilo') return 'Kilo AI Gateway';
  if (provider === 'openai') return 'ChatGPT';
  if (provider === 'google') return 'Google';
  return 'OpenRouter';
}

function normalizeDeviceProvider(provider: unknown): string {
  const value = String(provider ?? '').trim().toLowerCase();
  if (value === 'kilocode') return 'kilo';
  if (value === 'chatgpt') return 'openai';
  return value;
}

function connectedLabel(
  session: OAuthSession | null,
  credentialRef?: string,
  accountLabel?: string,
): string {
  if (session?.accountLabel) return session.accountLabel;
  if (accountLabel) return accountLabel;
  const provider = oauthProviderFromRef(credentialRef);
  if (!provider) return '';
  if (provider === 'kilo') return 'Kilo AI Gateway account';
  if (provider === 'openai') return 'ChatGPT account';
  return provider === 'google' ? 'Google account' : 'OpenRouter account';
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 MB';
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
  return `${Math.max(1, Math.round(bytes / (1024 ** 2)))} MB`;
}

export function ProviderOnboarding({
  config,
  onChange,
  onAutoSave,
  onOpenSettings,
  variant = 'settings',
}: ProviderOnboardingProps) {
  const compact = variant === 'first-run';
  const [tab, setTab] = useState<OnboardingTab>('signin');
  const applyConfig = async (
    patch: Partial<OmniRouteConfig>,
    options: { autoSave?: boolean } = {},
  ) => {
    await onChange?.(patch);
    if (options.autoSave && onAutoSave) await onAutoSave(patch);
  };
  const applyConfigRef = useRef(applyConfig);
  applyConfigRef.current = applyConfig;

  // ── Path 1: Browser OAuth (OpenRouter, Kilo AI Gateway, ChatGPT) ──────
  const [oauthBusy, setOauthBusy] = useState<OAuthProvider | null>(null);
  const [oauthSession, setOauthSession] = useState<OAuthSession | null>(null);
  const [oauthError, setOauthError] = useState('');
  const [deviceCode, setDeviceCode] = useState<OAuthDeviceCodeEvent | null>(null);
  const [deviceCopied, setDeviceCopied] = useState(false);
  const copyResetTimer = useRef<number | null>(null);
  const oauthDescriptionId = useId();
  const configuredOAuthProvider =
    oauthProviderFromRef(config.credentialRef) ??
    (config.oauthProvider === 'google' ||
    config.oauthProvider === 'openrouter' ||
    config.oauthProvider === 'kilo' ||
    config.oauthProvider === 'openai'
      ? config.oauthProvider
      : null);
  const connectedProvider = oauthSession?.provider ?? configuredOAuthProvider;
  const isConnected =
    (!!config.credentialRef && !!configuredOAuthProvider) || !!oauthSession;

  useEffect(() => {
    const unsubscribe = subscribeOAuthDeviceCode((event) => {
      if (!event || typeof event !== 'object') return;
      if (normalizeDeviceProvider(event.provider) !== 'kilo') return;
      const code = typeof event.code === 'string' ? event.code.trim() : '';
      if (!code) return;
      setDeviceCode({
        provider: 'kilo',
        code,
        verificationUrl: typeof event.verificationUrl === 'string' ? event.verificationUrl.trim() : '',
        ...(typeof event.expiresIn === 'number' && Number.isFinite(event.expiresIn)
          ? { expiresIn: event.expiresIn }
          : {}),
      });
      setDeviceCopied(false);
    });
    return unsubscribe;
  }, []);

  useEffect(
    () => () => {
      if (copyResetTimer.current) window.clearTimeout(copyResetTimer.current);
    },
    [],
  );

  // ── Path 2: API key / cloud / local server ────────────────────────────
  const [providerId, setProviderId] = useState(() => {
    const initial = config.provider || 'openrouter';
    return initial === PRISM_LOCAL_PROVIDER ? 'openrouter' : initial;
  });
  const [apiKey, setApiKey] = useState(config.apiKey ?? '');
  const [baseUrl, setBaseUrl] = useState(
    () => config.baseUrl || getApiProvider(config.provider || 'openrouter')?.baseUrl || '',
  );
  const [model, setModel] = useState(() => {
    if (config.provider === PRISM_LOCAL_PROVIDER) return config.model || '';
    return config.model || getApiProvider(config.provider || 'openrouter')?.defaultModel || '';
  });
  const [showKey, setShowKey] = useState(false);
  const [testBusy, setTestBusy] = useState(false);
  const [testResult, setTestResult] = useState<{
    ok: boolean;
    latencyMs?: number;
    detectedModel?: string | null;
    error?: string | null;
  } | null>(null);
  const [modelsBusy, setModelsBusy] = useState(false);
  const [models, setModels] = useState<ProviderModel[]>([]);
  const [modelsError, setModelsError] = useState('');
  const [detectBusy, setDetectBusy] = useState(false);
  const [detected, setDetected] = useState<
    Array<{ id: string; baseUrl: string; models: string[]; available: boolean }>
  >([]);
  const [detectError, setDetectError] = useState('');
  const [saveError, setSaveError] = useState('');
  const provider = getApiProvider(providerId) ?? API_PROVIDERS[0];
  const suggestedModels = provider?.suggestedModels ?? [];
  const credentialRef = config.credentialRef;

  // Keep the local form in sync when the parent settings config changes from
  // elsewhere (for example an OAuth sign-in or a Qwen local activation).
  const lastProviderRef = useRef(config.provider);
  useEffect(() => {
    if (config.provider && config.provider !== lastProviderRef.current) {
      lastProviderRef.current = config.provider;
      if (config.provider === PRISM_LOCAL_PROVIDER) {
        setProviderId((current) => (current === PRISM_LOCAL_PROVIDER ? current : 'openrouter'));
        setModel(config.model || '');
        setBaseUrl(PRISM_LOCAL_BASE_URL);
        setApiKey('');
        return;
      }
      setProviderId(config.provider);
      setBaseUrl(config.baseUrl || getApiProvider(config.provider)?.baseUrl || '');
      setModel(config.model || getApiProvider(config.provider)?.defaultModel || '');
      setApiKey(config.apiKey ?? '');
    }
  }, [config.provider, config.baseUrl, config.model, config.apiKey]);

  const chooseProvider = (id: string) => {
    setProviderId(id);
    const next = getApiProvider(id);
    setBaseUrl(id === PRISM_LOCAL_PROVIDER ? PRISM_LOCAL_BASE_URL : next?.baseUrl ?? '');
    setModel(next?.defaultModel ?? '');
    setApiKey('');
    setModels([]);
    setModelsError('');
    setTestResult(null);
    setSaveError('');
  };

  const buildRequest = () => ({
    provider: providerId,
    baseUrl: baseUrl.trim() || null,
    apiKey: apiKey.trim() || null,
    credentialRef: config.provider === providerId ? credentialRef ?? null : null,
  });

  const testConnection = async () => {
    if (testBusy) return;
    setTestBusy(true);
    setTestResult(null);
    try {
      const result = await providerTestConnection({
        ...buildRequest(),
        model: model.trim() || null,
        authMode: credentialRef && !apiKey.trim() ? 'oauth' : provider?.needsKey ? 'apiKey' : 'none',
      });
      setTestResult(result ?? { ok: false, error: 'Connection test returned no result.' });
    } catch (error) {
      setTestResult({ ok: false, error: String((error as Error)?.message ?? error) });
    } finally {
      setTestBusy(false);
    }
  };

  const refreshModels = async () => {
    if (modelsBusy) return;
    setModelsBusy(true);
    setModelsError('');
    try {
      const response = await providerListModels({
        ...buildRequest(),
        authMode: credentialRef && !apiKey.trim() ? 'oauth' : provider?.needsKey ? 'apiKey' : 'none',
      });
      const list = Array.isArray(response?.models) ? response.models : [];
      setModels(list);
      if (list.length > 0 && !model.trim()) setModel(list[0].id);
    } catch (error) {
      setModels([]);
      setModelsError(String((error as Error)?.message ?? error));
    } finally {
      setModelsBusy(false);
    }
  };

  const detectLocal = async () => {
    if (detectBusy) return;
    setDetectBusy(true);
    setDetectError('');
    try {
      const response = await detectLocalProviders();
      const list = Array.isArray(response?.providers) ? response.providers : [];
      setDetected(list);
      const available = list.find((entry) => entry.available);
      if (available) {
        const nextProvider = available.id === 'lmstudio' ? 'lmstudio' : 'ollama';
        setProviderId(nextProvider);
        setBaseUrl(available.baseUrl || getApiProvider(nextProvider)?.baseUrl || '');
        if (available.models?.length) setModel(available.models[0]);
        else if (!model.trim()) setModel(getApiProvider(nextProvider)?.defaultModel || '');
      }
    } catch (error) {
      setDetected([]);
      setDetectError(String((error as Error)?.message ?? error));
    } finally {
      setDetectBusy(false);
    }
  };

  const useProvider = async () => {
    setSaveError('');
    try {
      if (!providerId) throw new Error('Choose a provider first.');
      const local = providerId === PRISM_LOCAL_PROVIDER;
      if (provider?.needsKey && !apiKey.trim() && !credentialRef) {
        throw new Error(`Enter a ${provider.name} API key or sign in on the Sign in tab.`);
      }
      if (!model.trim()) throw new Error('Choose or enter a model first.');
      const keepOAuth =
        !apiKey.trim() && !!credentialRef && config.provider === providerId;
      await applyConfig({
        provider: providerId,
        baseUrl: local ? PRISM_LOCAL_BASE_URL : baseUrl.trim() || provider?.baseUrl || '',
        model: model.trim(),
        apiKey: provider?.needsKey ? apiKey.trim() : '',
        ...(local
          ? {
              credentialRef: undefined,
              authMode: 'local' as const,
              accountLabel: undefined,
              oauthProvider: undefined,
              tokenExpiresAt: undefined,
            }
          : keepOAuth
            ? {
                credentialRef,
                authMode: 'oauth' as const,
                accountLabel: config.accountLabel,
                oauthProvider: config.oauthProvider,
                tokenExpiresAt: config.tokenExpiresAt,
              }
            : {
                credentialRef: undefined,
                authMode: 'api_key' as const,
                accountLabel: undefined,
                oauthProvider: undefined,
                tokenExpiresAt: undefined,
              }),
      });
      if (local) emitLocalLlmChanged();
    } catch (error) {
      setSaveError(String((error as Error)?.message ?? error));
    }
  };

  const disconnect = async () => {
    const oauthProvider = connectedProvider;
    const ref = config.credentialRef ?? oauthSession?.credentialRef;
    if (!oauthProvider || !ref) return;
    setOauthBusy(oauthProvider);
    setOauthError('');
    try {
      await authDisconnect(oauthProvider, ref);
    } catch (error) {
      const message = String((error as Error)?.message ?? error);
      if (!/KEYCHAIN_ERROR|already|not found/i.test(message)) {
        setOauthError(message);
        setOauthBusy(null);
        return;
      }
    }
    setOauthSession(null);
    setDeviceCode(null);
    setDeviceCopied(false);
    const clearsActiveProvider =
      config.provider === oauthProvider ||
      config.oauthProvider === oauthProvider ||
      oauthProviderFromRef(config.credentialRef) === oauthProvider;
    await applyConfig(
      {
        ...(clearsActiveProvider ? { provider: '', baseUrl: '', model: '' } : {}),
        apiKey: '',
        credentialRef: undefined,
        authMode: 'api_key',
        accountLabel: undefined,
        oauthProvider: undefined,
        tokenExpiresAt: undefined,
      },
      { autoSave: true },
    );
    if (clearsActiveProvider) {
      const fallback = getApiProvider('openrouter');
      setProviderId('openrouter');
      setBaseUrl(fallback?.baseUrl ?? '');
      setModel('');
      setApiKey('');
      setModels([]);
      setModelsError('');
      setTestResult(null);
    }
    setOauthBusy(null);
  };

  const copyDeviceCode = async () => {
    if (!deviceCode) return;
    const copied = await copyText(deviceCode.code);
    if (!copied) return;
    if (copyResetTimer.current) window.clearTimeout(copyResetTimer.current);
    setDeviceCopied(true);
    copyResetTimer.current = window.setTimeout(() => {
      setDeviceCopied(false);
      copyResetTimer.current = null;
    }, 4000);
  };

  const signIn = async (oauthProvider: OAuthProvider) => {
    if (oauthBusy || oauthProvider === 'google') return;
    const preset = SIGN_IN_PRESETS[oauthProvider];
    setOauthBusy(oauthProvider);
    setOauthError('');
    setDeviceCode(null);
    setDeviceCopied(false);
    try {
      const session = await authStartOAuth(oauthProvider);
      const canonical: SignInProvider =
        session.provider === 'openrouter' ||
        session.provider === 'kilo' ||
        session.provider === 'openai'
          ? session.provider
          : (oauthProvider as SignInProvider);
      const entry = getApiProvider(canonical);
      const nextBaseUrl = entry?.baseUrl ?? preset.baseUrl;
      const nextModel = entry?.defaultModel ?? preset.model;
      await applyConfig(
        {
          provider: canonical,
          baseUrl: nextBaseUrl,
          model: nextModel,
          apiKey: '',
          credentialRef: session.credentialRef,
          authMode: 'oauth',
          accountLabel: session.accountLabel,
          oauthProvider: canonical,
          tokenExpiresAt: session.expiresAt ?? null,
        },
        { autoSave: true },
      );
      setOauthSession(session);
      setProviderId(canonical);
      setBaseUrl(nextBaseUrl);
      setModel(nextModel);
      setApiKey('');
    } catch (error) {
      const message = String((error as Error)?.message ?? error);
      setOauthError(/OAUTH_CANCELLED/.test(message) ? 'Sign in was cancelled.' : message);
    } finally {
      setOauthBusy(null);
      setDeviceCode(null);
      setDeviceCopied(false);
    }
  };

  // ── Path 3: Optional RAM-tiered Qwen 3.5 (first-class Prism Local) ─────
  const [tierId, setTierId] = useState<LocalLlmTierId | ''>('');
  const [includeVision, setIncludeVision] = useState(false);
  const [llm, setLlm] = useState<LocalLlmStatus | null>(null);
  const [llmStatusError, setLlmStatusError] = useState('');
  const [llmBusy, setLlmBusy] = useState(false);
  const [llmProgress, setLlmProgress] = useState<LocalLlmDownloadProgressEvent | null>(null);
  const startTierRef = useRef<LocalLlmTierId | null>(null);
  const alive = useRef(true);

  const refreshLlmStatus = useCallback(async () => {
    if (typeof window !== 'undefined' && !('__TAURI_INTERNALS__' in window)) return;
    try {
      const response = await localLlmStatus();
      if (!alive.current) return;
      if (response && typeof response === 'object' && 'modelId' in response) {
        setLlm(response);
        setLlmStatusError('');
      }
    } catch (error) {
      if (alive.current) setLlmStatusError(String((error as Error)?.message ?? error));
    }
  }, []);

  useEffect(() => {
    if (!llm) return;
    const ids = (llm.tiers ?? []).map((tier) => tier.id);
    if (!tierId) {
      const initial = llm.selectedTier || llm.recommendedTier || ids[0];
      if (initial) setTierId(initial);
    } else if (ids.length && !ids.includes(tierId)) {
      const fallback = llm.selectedTier || llm.recommendedTier || ids[0];
      if (fallback) setTierId(fallback);
    }
  }, [llm, tierId]);

  useEffect(() => {
    alive.current = true;
    void refreshLlmStatus();
    const unsubscribe = subscribeLocalLlmDownloadProgress((event) => {
      if (!alive.current) return;
      setLlmProgress(event);
      setLlm((previous) =>
        previous
          ? {
              ...previous,
              modelId: event.modelId ?? previous.modelId,
              downloading: event.phase === 'downloading' || event.phase === 'verifying',
              progress: event.phase === 'ready' ? 1 : event.progress,
              error: event.phase === 'error' ? event.error ?? 'Download failed.' : previous.error,
            }
          : previous,
      );
      if (event.phase === 'error' || event.phase === 'cancelled') {
        startTierRef.current = null;
        setLlmBusy(false);
        void refreshLlmStatus();
        emitLocalLlmChanged();
      } else if (event.phase === 'ready') {
        const startTier = startTierRef.current ?? event.tierId ?? null;
        startTierRef.current = null;
        if (!startTier) {
          setLlmBusy(false);
          void refreshLlmStatus();
          emitLocalLlmChanged();
          return;
        }
        void (async () => {
          try {
            try {
              const started = await localLlmStart(startTier);
              if (!alive.current) return;
              setLlm((previous) =>
                previous
                  ? {
                      ...previous,
                      installed: true,
                      running: true,
                      endpointUrl: started.endpointUrl,
                      progress: 1,
                    }
                  : previous,
              );
            } catch (error) {
              if (alive.current) {
                setLlm((previous) =>
                  previous
                    ? {
                        ...previous,
                        installed: true,
                        error: String((error as Error)?.message ?? error),
                      }
                    : previous,
                );
              }
            }
            // Qwen 3.5 is a first-class Prism Local provider: once a tier is
            // downloaded, register it as `prism-local` (keyless, managed
            // endpoint) and persist immediately.
            await applyConfigRef.current(prismLocalConfigPatch(startTier), { autoSave: true });
            emitLocalLlmChanged();
            void refreshLlmStatus();
          } catch (error) {
            if (alive.current) {
              setLlm((previous) =>
                previous
                  ? { ...previous, error: String((error as Error)?.message ?? error) }
                  : previous,
              );
            }
          } finally {
            if (alive.current) setLlmBusy(false);
          }
        })();
      }
    });
    return () => {
      alive.current = false;
      unsubscribe();
    };
  }, [refreshLlmStatus]);

  const downloadQwen = async () => {
    if (llmBusy) return;
    const target = tierId || llm?.recommendedTier || 'qwen3.5-4b';
    setLlmBusy(true);
    setLlmStatusError('');
    setLlmProgress(null);
    startTierRef.current = target;
    try {
      const response = await localLlmDownload({ tierId: target, includeVision });
      if (!alive.current) return;
      if (response?.jobId) {
        setLlm((previous) =>
          previous
            ? { ...previous, downloading: true, error: null, selectedTier: target, progress: 0 }
            : {
                modelId: LOCAL_QWEN_MODEL_ID,
                installed: false,
                mmprojInstalled: false,
                runtimeInstalled: false,
                running: false,
                endpointUrl: null,
                downloading: true,
                progress: 0,
                sizeBytes: 0,
                systemRamGb: 0,
                recommendedTier: target,
                selectedTier: target,
                tiers: [],
                error: null,
              },
        );
      }
    } catch (error) {
      startTierRef.current = null;
      setLlmBusy(false);
      setLlmStatusError(String((error as Error)?.message ?? error));
    }
  };

  const cancelQwen = async () => {
    try {
      await localLlmCancelDownload();
      startTierRef.current = null;
      setLlm((previous) => (previous ? { ...previous, downloading: false } : previous));
      setLlmBusy(false);
      void refreshLlmStatus();
      emitLocalLlmChanged();
    } catch (error) {
      setLlmStatusError(String((error as Error)?.message ?? error));
    }
  };

  const activateLocalTier = async (target: LocalLlmTierId) => {
    await applyConfigRef.current(prismLocalConfigPatch(target), { autoSave: true });
    emitLocalLlmChanged();
  };

  const startQwen = async () => {
    const target = tierId || llm?.selectedTier || llm?.recommendedTier || 'qwen3.5-4b';
    setLlmBusy(true);
    setLlmStatusError('');
    try {
      const started = await localLlmStart(target);
      if (!alive.current) return;
      setLlm((previous) =>
        previous ? { ...previous, running: true, endpointUrl: started.endpointUrl } : previous,
      );
      await activateLocalTier(target);
      void refreshLlmStatus();
    } catch (error) {
      if (alive.current) setLlmStatusError(String((error as Error)?.message ?? error));
    } finally {
      if (alive.current) setLlmBusy(false);
    }
  };

  const useQwen = async () => {
    const target = tierId || llm?.selectedTier || llm?.recommendedTier || 'qwen3.5-4b';
    setLlmBusy(true);
    setLlmStatusError('');
    try {
      await activateLocalTier(target);
      void refreshLlmStatus();
    } catch (error) {
      if (alive.current) setLlmStatusError(String((error as Error)?.message ?? error));
    } finally {
      if (alive.current) setLlmBusy(false);
    }
  };

  const stopQwen = async () => {
    setLlmBusy(true);
    try {
      await localLlmStop();
      if (alive.current) {
        setLlm((previous) =>
          previous ? { ...previous, running: false, endpointUrl: null } : previous,
        );
        void refreshLlmStatus();
      }
    } catch (error) {
      if (alive.current) setLlmStatusError(String((error as Error)?.message ?? error));
    } finally {
      if (alive.current) setLlmBusy(false);
    }
  };

  const deleteQwen = async () => {
    const target = tierId || llm?.selectedTier || undefined;
    setLlmBusy(true);
    try {
      await localLlmDelete(target);
      if (alive.current) {
        setLlm((previous) =>
          previous
            ? {
                ...previous,
                installed: false,
                mmprojInstalled: false,
                running: false,
                endpointUrl: null,
                progress: 0,
                sizeBytes: 0,
                error: null,
              }
            : previous,
        );
        setLlmProgress(null);
        void refreshLlmStatus();
        emitLocalLlmChanged();
      }
    } catch (error) {
      if (alive.current) setLlmStatusError(String((error as Error)?.message ?? error));
    } finally {
      if (alive.current) setLlmBusy(false);
    }
  };

  const tiers = llm?.tiers ?? [];
  const activeTier =
    tiers.find((tier) => tier.id === tierId) ??
    tiers.find((tier) => tier.id === llm?.selectedTier) ??
    tiers.find((tier) => tier.id === llm?.recommendedTier) ??
    tiers[0] ??
    null;
  const recommendedTier =
    tiers.find((tier) => tier.recommended) ??
    tiers.find((tier) => tier.id === llm?.recommendedTier) ??
    null;
  const activeTierInstalled = activeTier?.installed ?? llm?.installed ?? false;
  const activeTierMmproj = activeTier?.mmprojInstalled ?? llm?.mmprojInstalled ?? false;
  const qwenPercent = Math.max(
    0,
    Math.min(100, Math.round((llmProgress?.progress ?? llm?.progress ?? 0) * 100)),
  );
  const qwenDownloading =
    !!llm?.downloading ||
    llmProgress?.phase === 'downloading' ||
    llmProgress?.phase === 'verifying';
  const qwenError =
    llmStatusError ||
    llm?.error ||
    (llmProgress?.phase === 'error' ? llmProgress.error : '');
  const tabItems = useMemo<Array<{ id: OnboardingTab; label: string }>>(
    () =>
      compact
        ? [
            { id: 'signin', label: 'Sign in' },
            { id: 'apiKey', label: 'API Key' },
            { id: 'local', label: 'Local AI' },
          ]
        : [
            { id: 'signin', label: 'Sign in with Account' },
            { id: 'apiKey', label: 'API Key / Local Server' },
            { id: 'local', label: 'Qwen 3.5 (Optional)' },
          ],
    [compact],
  );
  const signInPanelLabel = compact ? 'Sign in' : 'Sign in with Account';
  const apiKeyPanelLabel = compact ? 'API Key' : 'API Key / Local Server';
  const localPanelLabel = compact ? 'Local AI' : 'Qwen 3.5 (Optional)';

  // Load the live models for the OpenRouter chips while signed in.
  const loadSignedInOpenRouterModels = useCallback(async (): Promise<ProviderModel[]> => {
    const response = await providerListModels({
      provider: 'openrouter',
      baseUrl: config.baseUrl || getApiProvider('openrouter')?.baseUrl || null,
      apiKey: null,
      credentialRef: config.credentialRef ?? oauthSession?.credentialRef ?? null,
      authMode: 'oauth',
    });
    return Array.isArray(response?.models) ? response.models : [];
  }, [config.baseUrl, config.credentialRef, oauthSession?.credentialRef]);

  // Live `:free` catalog loader for a signed-in Kilo AI Gateway session.
  const loadSignedInKiloModels = useCallback(async (): Promise<ProviderModel[]> => {
    const response = await providerListModels({
      provider: 'kilo',
      baseUrl: config.baseUrl || getApiProvider('kilo')?.baseUrl || null,
      apiKey: null,
      credentialRef: config.credentialRef ?? oauthSession?.credentialRef ?? null,
      authMode: 'oauth',
    });
    return Array.isArray(response?.models) ? response.models : [];
  }, [config.baseUrl, config.credentialRef, oauthSession?.credentialRef]);

  const loadApiTabOpenRouterModels = useCallback(async (): Promise<ProviderModel[]> => {
    const response = await providerListModels({
      provider: 'openrouter',
      baseUrl: baseUrl.trim() || null,
      apiKey: apiKey.trim() || null,
      credentialRef: config.provider === 'openrouter' ? credentialRef ?? null : null,
      authMode: credentialRef && !apiKey.trim() ? 'oauth' : 'apiKey',
    });
    return Array.isArray(response?.models) ? response.models : [];
  }, [apiKey, baseUrl, config.provider, credentialRef]);

  const applySignedInModel = async (providerId: SignInProvider, modelId: string) => {
    const entry = getApiProvider(providerId);
    const session = oauthSession?.provider === providerId ? oauthSession : null;
    await applyConfig(
      {
        provider: providerId,
        baseUrl: entry?.baseUrl ?? SIGN_IN_PRESETS[providerId].baseUrl,
        model: modelId,
        apiKey: '',
        authMode: 'oauth',
        oauthProvider: providerId,
        credentialRef: config.credentialRef ?? session?.credentialRef,
        accountLabel: config.accountLabel ?? session?.accountLabel,
        tokenExpiresAt: config.tokenExpiresAt ?? session?.expiresAt ?? null,
      },
      { autoSave: true },
    );
  };

  return (
    <section
      className={`provider-onboarding provider-onboarding--${variant}`}
      aria-label="AI provider setup"
      data-agent-id="provider-onboarding"
    >
      <header className="provider-onboarding__head">
        <div>
          <h3>{compact ? 'Connect an AI provider' : 'Quick setup'}</h3>
          <p>Connect an AI provider or run locally.</p>
        </div>
        {onOpenSettings && compact && (
          <button type="button" className="provider-onboarding__link" onClick={onOpenSettings}>
            Open AI settings
          </button>
        )}
      </header>
      <div className="provider-onboarding__tabs" role="tablist" aria-label="Provider setup path">
        {tabItems.map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={tab === item.id}
            className="provider-onboarding__tab"
            data-tab={item.id}
            onClick={() => setTab(item.id)}
          >
            {item.label}
          </button>
        ))}
      </div>

      {tab === 'signin' && (
        <div role="tabpanel" aria-label={signInPanelLabel} className="provider-onboarding__panel">
          <p className="provider-onboarding__hint">
            Browser sign-in keeps tokens in the system keychain.
          </p>
          {isConnected && connectedProvider ? (
            <div className="provider-onboarding__connected" role="status">
              <span>
                Connected as{' '}
                <strong>
                  {connectedLabel(oauthSession, config.credentialRef, config.accountLabel)}
                </strong>
                <small>{oauthProviderDisplayName(connectedProvider)} · system keychain</small>
              </span>
              <button
                type="button"
                className="provider-onboarding__danger"
                disabled={oauthBusy !== null}
                onClick={() => void disconnect()}
              >
                {oauthBusy ? 'Disconnecting…' : 'Disconnect'}
              </button>
            </div>
          ) : (
            <div className="provider-onboarding__oauth-buttons">
              {SIGN_IN_OPTIONS.map((option) => {
                const busy = oauthBusy === option.id;
                const subtitleId = `${oauthDescriptionId}-${option.id}`;
                return (
                  <button
                    key={option.id}
                    type="button"
                    className="provider-onboarding__oauth-button"
                    data-provider={option.id}
                    data-busy={busy ? 'true' : undefined}
                    aria-label={option.title}
                    aria-describedby={subtitleId}
                    aria-busy={busy || undefined}
                    disabled={oauthBusy !== null}
                    onClick={() => void signIn(option.id)}
                  >
                    <span className="provider-onboarding__oauth-label">{option.title}</span>
                    <span className="provider-onboarding__oauth-sub" id={subtitleId}>
                      {busy ? option.busySubtitle : option.subtitle}
                    </span>
                  </button>
                );
              })}
            </div>
          )}
          {oauthBusy === 'kilo' && deviceCode && (
            <div
              className="provider-onboarding__device"
              role="group"
              aria-label="Kilo device verification"
              aria-live="polite"
              data-device-code={deviceCode.code}
            >
              <div className="provider-onboarding__device-head">
                <span className="provider-onboarding__device-title">
                  Kilo AI Gateway device code
                </span>
                <span className="provider-onboarding__device-wait">
                  <Loader2
                    className="provider-onboarding__device-spinner"
                    size={13}
                    aria-hidden="true"
                  />
                  Waiting for browser approval…
                </span>
              </div>
              <div className="provider-onboarding__device-code-row">
                <code className="provider-onboarding__device-code">Code: {deviceCode.code}</code>
                <button
                  type="button"
                  className="provider-onboarding__secondary provider-onboarding__device-copy"
                  data-copied={deviceCopied ? 'true' : 'false'}
                  title={deviceCopied ? 'Copied' : 'Copy code'}
                  onClick={() => void copyDeviceCode()}
                >
                  {deviceCopied ? (
                    <Check size={14} aria-hidden="true" />
                  ) : (
                    <Copy size={14} aria-hidden="true" />
                  )}
                  <span>{deviceCopied ? 'Copied' : 'Copy'}</span>
                </button>
              </div>
              {deviceCode.verificationUrl && (
                <a
                  className="provider-onboarding__device-link"
                  href={deviceCode.verificationUrl}
                  target="_blank"
                  rel="noreferrer"
                >
                  <span className="provider-onboarding__device-url">
                    {deviceCode.verificationUrl}
                  </span>
                  <ExternalLink size={12} aria-hidden="true" />
                </a>
              )}
            </div>
          )}
          {isConnected && connectedProvider === 'openrouter' && (
            <OpenRouterFreeModels
              compact={compact}
              selected={config.model}
              disabled={oauthBusy !== null}
              onSelect={(modelId) => applySignedInModel('openrouter', modelId)}
              loadModels={loadSignedInOpenRouterModels}
            />
          )}
          {isConnected && connectedProvider === 'kilo' && (
            <ProviderModelChips
              compact={compact}
              groupLabel="Kilo free models"
              title="Free models"
              suggestions={KILO_FREE_SUGGESTIONS}
              selected={config.model}
              disabled={oauthBusy !== null}
              onSelect={(modelId) => applySignedInModel('kilo', modelId)}
              loadModels={loadSignedInKiloModels}
              filterLive={(model) => isKiloFreeModel(model.id)}
            />
          )}
          {isConnected && connectedProvider === 'openai' && (
            <ProviderModelChips
              compact={compact}
              groupLabel="ChatGPT model suggestions"
              title="Model suggestions"
              suggestions={OPENAI_CHATGPT_SUGGESTIONS}
              selected={config.model}
              disabled={oauthBusy !== null}
              onSelect={(modelId) => applySignedInModel('openai', modelId)}
            />
          )}
          {oauthError && (
            <p className="provider-onboarding__error" role="alert">
              {oauthError}
            </p>
          )}
        </div>
      )}

      {tab === 'apiKey' && (
        <div role="tabpanel" aria-label={apiKeyPanelLabel} className="provider-onboarding__panel">
          <p className="provider-onboarding__hint">Paste a key or connect a local server.</p>
          <div className="provider-onboarding__grid">
            <label className="provider-onboarding__field">
              <span>Provider</span>
              <select
                aria-label="Connect provider"
                value={providerId}
                onChange={(event) => chooseProvider(event.target.value)}
              >
                {API_PROVIDERS.map((entry) => (
                  <option key={entry.id} value={entry.id}>
                    {entry.name}
                  </option>
                ))}
              </select>
            </label>
            <label className="provider-onboarding__field">
              <span>Model</span>
              <input
                aria-label="Connect model"
                value={model}
                onChange={(event) => setModel(event.target.value)}
                placeholder={provider?.defaultModel ?? 'model-id'}
                list="provider-onboarding-suggested-models"
              />
              <datalist id="provider-onboarding-suggested-models">
                {suggestedModels.map((entry) => (
                  <option key={entry} value={entry} />
                ))}
                {models.map((entry) => (
                  <option key={entry.id} value={entry.id} label={entry.label} />
                ))}
              </datalist>
            </label>
            {provider?.canEditBaseUrl && (
              <label className="provider-onboarding__field provider-onboarding__field--wide">
                <span>API Base URL</span>
                <input
                  aria-label="Connect base URL"
                  value={baseUrl}
                  onChange={(event) => setBaseUrl(event.target.value)}
                  placeholder={provider.baseUrl}
                />
              </label>
            )}
            {provider?.needsKey ? (
              <div className="provider-onboarding__field provider-onboarding__field--wide">
                <label htmlFor="provider-onboarding-api-key">API Key</label>
                <div className="provider-onboarding__key-row">
                  <input
                    id="provider-onboarding-api-key"
                    aria-label="Connect API key"
                    type={showKey ? 'text' : 'password'}
                    value={apiKey}
                    onChange={(event) => setApiKey(event.target.value)}
                    placeholder={
                      credentialRef
                        ? 'Saved in keychain — enter to replace'
                        : provider.keyPlaceholder
                    }
                    autoComplete="off"
                  />
                  <button
                    type="button"
                    className="provider-onboarding__ghost"
                    onClick={() => setShowKey((value) => !value)}
                  >
                    {showKey ? 'Hide key' : 'Show key'}
                  </button>
                  {provider.consoleUrl && (
                    <a
                      className="provider-onboarding__link"
                      href={provider.consoleUrl}
                      target="_blank"
                      rel="noreferrer"
                    >
                      Get API Key
                    </a>
                  )}
                </div>
              </div>
            ) : (
              <p className="provider-onboarding__hint provider-onboarding__field--wide">
                {provider?.name} needs no API key. Endpoint:{' '}
                <code>
                  {providerId === PRISM_LOCAL_PROVIDER
                    ? PRISM_LOCAL_BASE_URL
                    : baseUrl || provider?.baseUrl}
                </code>
              </p>
            )}
          </div>
          {providerId === 'openrouter' && (
            <OpenRouterFreeModels
              compact={compact}
              selected={model}
              disabled={testBusy || modelsBusy}
              onSelect={(modelId) => {
                setModel(modelId);
              }}
              loadModels={loadApiTabOpenRouterModels}
            />
          )}
          {models.length > 0 && (
            <label className="provider-onboarding__field">
              <span>Available models</span>
              <select
                aria-label="Available models"
                value={model}
                onChange={(event) => setModel(event.target.value)}
              >
                {models.map((entry) => (
                  <option key={entry.id} value={entry.id}>
                    {entry.label || entry.id}
                  </option>
                ))}
              </select>
            </label>
          )}
          <div className="provider-onboarding__actions">
            <button
              type="button"
              className="provider-onboarding__secondary"
              disabled={testBusy}
              onClick={() => void testConnection()}
            >
              {testBusy ? 'Testing…' : 'Test Connection'}
            </button>
            <button
              type="button"
              className="provider-onboarding__secondary"
              disabled={modelsBusy}
              onClick={() => void refreshModels()}
            >
              {modelsBusy ? 'Refreshing…' : 'Refresh Models'}
            </button>
            <button
              type="button"
              className="provider-onboarding__secondary"
              disabled={detectBusy}
              onClick={() => void detectLocal()}
            >
              {detectBusy ? 'Detecting…' : 'Detect Local Ollama / LM Studio'}
            </button>
            <button type="button" className="provider-onboarding__primary" onClick={() => void useProvider()}>
              Save &amp; Use
            </button>
          </div>
          {testResult && (
            <p
              className={`provider-onboarding__status ${testResult.ok ? 'is-ok' : 'is-error'}`}
              role={testResult.ok ? 'status' : 'alert'}
            >
              {testResult.ok
                ? `Connection OK · ${Math.round(testResult.latencyMs ?? 0)} ms${testResult.detectedModel ? ` · ${testResult.detectedModel}` : ''}`
                : `Connection failed: ${testResult.error ?? 'unknown error'}`}
            </p>
          )}
          {modelsError && (
            <p className="provider-onboarding__error" role="alert">
              {modelsError}
            </p>
          )}
          {detectError && (
            <p className="provider-onboarding__error" role="alert">
              {detectError}
            </p>
          )}
          {detected.length > 0 && (
            <ul className="provider-onboarding__detected" aria-label="Detected local providers">
              {detected.map((entry) => (
                <li key={entry.id}>
                  <span>
                    <strong>{entry.id === 'lmstudio' ? 'LM Studio' : 'Ollama'}</strong> ·{' '}
                    {entry.available
                      ? `${entry.models.length} model${entry.models.length === 1 ? '' : 's'} at ${entry.baseUrl}`
                      : 'not running'}
                  </span>
                  {entry.available && (
                    <button
                      type="button"
                      className="provider-onboarding__ghost"
                      onClick={() => {
                        const next = entry.id === 'lmstudio' ? 'lmstudio' : 'ollama';
                        setProviderId(next);
                        setBaseUrl(entry.baseUrl);
                        if (entry.models[0]) setModel(entry.models[0]);
                      }}
                    >
                      Use {entry.id === 'lmstudio' ? 'LM Studio' : 'Ollama'}
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
          {saveError && (
            <p className="provider-onboarding__error" role="alert">
              {saveError}
            </p>
          )}
        </div>
      )}

      {tab === 'local' && (
        <div role="tabpanel" aria-label={localPanelLabel} className="provider-onboarding__panel">
          <div className="provider-onboarding__qwen-head">
            <div>
              <strong>Qwen 3.5</strong>
              <span className="provider-onboarding__optional">Optional</span>
            </div>
          </div>
          <p className="provider-onboarding__hint">
            Offline local assistant. Runs on this device as Prism Local.
          </p>
          {llm && llm.systemRamGb > 0 && (
            <p className="provider-onboarding__ram" role="status">
              {llm.systemRamGb} GB RAM detected · Recommended:{' '}
              {recommendedTier?.label ?? llm.recommendedTier}
            </p>
          )}
          <fieldset className="provider-onboarding__tiers">
            <legend>Model tier</legend>
            {tiers.length === 0 && (
              <p className="provider-onboarding__hint">Checking local model status…</p>
            )}
            {tiers.map((tier) => (
              <label
                key={tier.id}
                className="provider-onboarding__tier"
                data-selected={tierId === tier.id ? 'true' : undefined}
              >
                <input
                  type="radio"
                  name="qwen-tier"
                  value={tier.id}
                  checked={tierId === tier.id}
                  disabled={qwenDownloading || llmBusy}
                  aria-label={`${tier.label} · ${tier.minRamGb} GB+`}
                  onChange={() => setTierId(tier.id)}
                />
                <span className="provider-onboarding__tier-copy">
                  <strong>
                    {tier.label} · {tier.minRamGb} GB+
                  </strong>
                  <span>
                    {formatBytes(tier.weightsSizeBytes)}
                    {tier.installed ? ' · installed' : ''}
                  </span>
                </span>
                {tier.recommended && (
                  <span className="provider-onboarding__badge">Recommended</span>
                )}
              </label>
            ))}
          </fieldset>
          <label className="provider-onboarding__checkbox">
            <input
              type="checkbox"
              aria-label="Also download vision projector (mmproj)"
              checked={includeVision}
              disabled={qwenDownloading || llmBusy}
              onChange={(event) => setIncludeVision(event.target.checked)}
            />
            <span>
              Include vision projector
              {activeTier ? ` (+${formatBytes(activeTier.mmprojSizeBytes)})` : ''}
            </span>
          </label>
          {qwenDownloading && (
            <div className="provider-onboarding__progress" role="status">
              <progress aria-label="Qwen download progress" max={100} value={qwenPercent} />
              <span>
                {qwenPercent}%
                {llmProgress
                  ? ` · ${formatBytes(llmProgress.downloadedBytes)} of ${formatBytes(llmProgress.totalBytes)}`
                  : ''}
              </span>
            </div>
          )}
          {activeTierInstalled && !qwenDownloading && (
            <p className="provider-onboarding__status is-ok" role="status">
              {llm?.running ? `Running at ${llm.endpointUrl ?? 'local endpoint'}` : 'Installed on this device'}
              {llm?.sizeBytes ? ` · ${formatBytes(llm.sizeBytes)}` : ''}
              {activeTierMmproj ? ' · vision ready' : ''}
            </p>
          )}
          {qwenError && (
            <p className="provider-onboarding__error" role="alert">
              {qwenError}
            </p>
          )}
          <div className="provider-onboarding__actions">
            {qwenDownloading ? (
              <button
                type="button"
                className="provider-onboarding__danger"
                onClick={() => void cancelQwen()}
              >
                Cancel download
              </button>
            ) : !activeTierInstalled ? (
              <button
                type="button"
                className="provider-onboarding__primary"
                disabled={llmBusy || !tierId}
                onClick={() => void downloadQwen()}
              >
                {llmBusy ? 'Starting download…' : 'Download & Enable'}
              </button>
            ) : (
              <>
                {llm?.running ? (
                  <>
                    <button
                      type="button"
                      className="provider-onboarding__primary"
                      disabled={llmBusy}
                      onClick={() => void useQwen()}
                    >
                      Use model
                    </button>
                    <button
                      type="button"
                      className="provider-onboarding__secondary"
                      disabled={llmBusy}
                      onClick={() => void stopQwen()}
                    >
                      Stop
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      className="provider-onboarding__primary"
                      disabled={llmBusy}
                      onClick={() => void startQwen()}
                    >
                      Start
                    </button>
                    <button
                      type="button"
                      className="provider-onboarding__secondary"
                      disabled={llmBusy}
                      onClick={() => void useQwen()}
                    >
                      Use model
                    </button>
                  </>
                )}
                <button
                  type="button"
                  className="provider-onboarding__danger"
                  disabled={llmBusy}
                  onClick={() => void deleteQwen()}
                >
                  Delete
                </button>
              </>
            )}
          </div>
        </div>
      )}
    </section>
  );
}

export default ProviderOnboarding;
