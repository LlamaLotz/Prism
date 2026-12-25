import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  AuthCapabilities,
  LocalLlmDownloadProgressEvent,
  LocalLlmStatus,
  LocalLlmTierId,
  OAuthProvider,
  OAuthSession,
  OmniRouteConfig,
  ProviderModel,
} from '../types';
import { API_PROVIDERS, getApiProvider } from '../services/apiProviders';
import {
  authCapabilities,
  authDisconnect,
  authStartOAuth,
  detectLocalProviders,
  providerListModels,
  providerTestConnection,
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
import './provider-onboarding.css';

type OnboardingTab = 'signin' | 'apiKey' | 'local';

const GOOGLE_FALLBACK_MODEL = 'gemma-4-31b-it';
const GOOGLE_AI_STUDIO_URL = 'https://aistudio.google.com/apikey';

const DEFAULT_AUTH_CAPABILITIES: AuthCapabilities = {
  openrouterOauthAvailable: true,
  googleOauthAvailable: false,
  googleAiStudioUrl: GOOGLE_AI_STUDIO_URL,
};

export interface ProviderOnboardingProps {
  config: OmniRouteConfig;
  /** Applies the chosen provider/model/credentials to settings. */
  onChange?: (patch: Partial<OmniRouteConfig>) => void | Promise<unknown>;
  /**
   * Settings-page hook: persists the patch to `~/.prism/settings.json`
   * immediately (used on OAuth completion and Google AI Studio key connect).
   */
  onAutoSave?: (patch: Partial<OmniRouteConfig>) => void | Promise<unknown>;
  /** Optional jump to full Settings from the first-run card. */
  onOpenSettings?: () => void;
  /** 'first-run' shows the compact welcome card; 'settings' embeds in Settings → AI. */
  variant?: 'first-run' | 'settings';
}

function oauthProviderFromRef(credentialRef?: string): OAuthProvider | null {
  if (!credentialRef) return null;
  const match = /^oauth:(openrouter|google):/.exec(credentialRef);
  return match ? (match[1] as OAuthProvider) : null;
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
  return provider === 'google' ? 'Google account' : 'OpenRouter account';
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 MB';
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(2)} GB`;
  return `${Math.max(1, Math.round(bytes / (1024 ** 2)))} MB`;
}

function openExternal(url: string) {
  try {
    const opened = window.open(url, '_blank', 'noopener,noreferrer');
    if (opened) {
      try {
        opened.opener = null;
      } catch {
        /* Cross-origin window handles may be immutable. */
      }
      return;
    }
  } catch {
    /* Fall through to an anchor click in restricted webviews. */
  }
  const link = document.createElement('a');
  link.href = url;
  link.target = '_blank';
  link.rel = 'noopener noreferrer';
  document.body.appendChild(link);
  link.click();
  link.remove();
}

export function ProviderOnboarding({
  config,
  onChange,
  onAutoSave,
  onOpenSettings,
  variant = 'settings',
}: ProviderOnboardingProps) {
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

  // ── Auth capabilities (Google OAuth fallback) ───────────────────────────
  const [caps, setCaps] = useState<AuthCapabilities>(DEFAULT_AUTH_CAPABILITIES);
  useEffect(() => {
    if (typeof window === 'undefined' || !('__TAURI_INTERNALS__' in window)) return undefined;
    let alive = true;
    authCapabilities()
      .then((result) => {
        if (!alive || !result || typeof result !== 'object') return;
        setCaps({
          openrouterOauthAvailable: result.openrouterOauthAvailable !== false,
          googleOauthAvailable: result.googleOauthAvailable === true,
          googleAiStudioUrl: result.googleAiStudioUrl || GOOGLE_AI_STUDIO_URL,
        });
      })
      .catch(() => {
        /* Capabilities are advisory; default to the AI Studio key fallback. */
      });
    return () => {
      alive = false;
    };
  }, []);

  // ── Path 1: OAuth PKCE ────────────────────────────────────────────────
  const [oauthBusy, setOauthBusy] = useState<OAuthProvider | null>(null);
  const [oauthSession, setOauthSession] = useState<OAuthSession | null>(null);
  const [oauthError, setOauthError] = useState('');
  const configuredOAuthProvider =
    oauthProviderFromRef(config.credentialRef) ??
    (config.oauthProvider === 'google' || config.oauthProvider === 'openrouter'
      ? config.oauthProvider
      : null);
  const connectedProvider = oauthSession?.provider ?? configuredOAuthProvider;
  const isConnected =
    (!!config.credentialRef && !!configuredOAuthProvider) || !!oauthSession;

  // Google AI Studio fallback panel (when Google OAuth is not configured).
  const [googleFallbackOpen, setGoogleFallbackOpen] = useState(false);
  const [googleKey, setGoogleKey] = useState('');
  const [showGoogleKey, setShowGoogleKey] = useState(false);
  const [googleVerify, setGoogleVerify] = useState<{
    state: 'idle' | 'checking' | 'ok' | 'error';
    message?: string;
  }>({ state: 'idle' });
  const googleVerifySeq = useRef(0);
  const googleSavedKeyRef = useRef('');

  // ── Path 2: API key / cloud / local server ────────────────────────────
  const [providerId, setProviderId] = useState(() => config.provider || 'openrouter');
  const [apiKey, setApiKey] = useState(config.apiKey ?? '');
  const [baseUrl, setBaseUrl] = useState(
    () => config.baseUrl || getApiProvider(config.provider || 'openrouter')?.baseUrl || '',
  );
  const [model, setModel] = useState(
    () => config.model || getApiProvider(config.provider || 'openrouter')?.defaultModel || '',
  );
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

  const openGoogleFallback = () => {
    const google = getApiProvider('google');
    setOauthError('');
    setOauthBusy(null);
    setGoogleFallbackOpen(true);
    setProviderId('google');
    setBaseUrl(google?.baseUrl ?? 'https://generativelanguage.googleapis.com/v1beta/openai/');
    setModel(GOOGLE_FALLBACK_MODEL);
    setGoogleKey('');
    setGoogleVerify({ state: 'idle' });
    googleVerifySeq.current += 1;
    googleSavedKeyRef.current = '';
    openExternal(caps.googleAiStudioUrl || GOOGLE_AI_STUDIO_URL);
  };

  // Keep the local form in sync when the parent settings config changes from
  // elsewhere (for example an OAuth sign-in).
  const lastProviderRef = useRef(config.provider);
  useEffect(() => {
    if (config.provider && config.provider !== lastProviderRef.current) {
      lastProviderRef.current = config.provider;
      setProviderId(config.provider);
      setBaseUrl(config.baseUrl || getApiProvider(config.provider)?.baseUrl || '');
      setModel(config.model || getApiProvider(config.provider)?.defaultModel || '');
      setApiKey(config.apiKey ?? '');
    }
  }, [config.provider, config.baseUrl, config.model, config.apiKey]);

  const chooseProvider = (id: string) => {
    setProviderId(id);
    const next = getApiProvider(id);
    setBaseUrl(next?.baseUrl ?? '');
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
      if (provider?.needsKey && !apiKey.trim() && !credentialRef) {
        throw new Error(`Enter a ${provider.name} API key or use Sign in with Account.`);
      }
      if (!model.trim()) throw new Error('Choose or enter a model first.');
      const keepOAuth =
        !apiKey.trim() && !!credentialRef && config.provider === providerId;
      await applyConfig({
        provider: providerId,
        baseUrl: baseUrl.trim() || provider?.baseUrl || '',
        model: model.trim(),
        apiKey: provider?.needsKey ? apiKey.trim() : '',
        ...(keepOAuth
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
      // Disconnect failures still clear the local reference only if the
      // keychain already reports the credential absent; surface the error.
      const message = String((error as Error)?.message ?? error);
      if (!/KEYCHAIN_ERROR|already|not found/i.test(message)) {
        setOauthError(message);
        setOauthBusy(null);
        return;
      }
    }
    setOauthSession(null);
    await applyConfig(
      {
        ...(config.provider === oauthProvider ? { provider: '', baseUrl: '', model: '' } : {}),
        apiKey: '',
        credentialRef: undefined,
        authMode: 'api_key',
        accountLabel: undefined,
        oauthProvider: undefined,
        tokenExpiresAt: undefined,
      },
      { autoSave: true },
    );
    setOauthBusy(null);
  };

  const signIn = async (oauthProvider: OAuthProvider) => {
    if (oauthBusy) return;
    if (oauthProvider === 'google' && !caps.googleOauthAvailable) {
      openGoogleFallback();
      return;
    }
    setOauthBusy(oauthProvider);
    setOauthError('');
    try {
      const session = await authStartOAuth(oauthProvider);
      setOauthSession(session);
      const entry = getApiProvider(oauthProvider);
      const nextModel =
        oauthProvider === 'google'
          ? entry?.defaultModel ?? GOOGLE_FALLBACK_MODEL
          : entry?.defaultModel ?? config.model;
      await applyConfig(
        {
          provider: entry?.id ?? oauthProvider,
          baseUrl: entry?.baseUrl ?? config.baseUrl,
          model: nextModel,
          apiKey: '',
          credentialRef: session.credentialRef,
          authMode: 'oauth',
          accountLabel: session.accountLabel,
          oauthProvider: session.provider ?? oauthProvider,
          tokenExpiresAt: session.expiresAt ?? null,
        },
        { autoSave: true },
      );
      setGoogleFallbackOpen(false);
    } catch (error) {
      const message = String((error as Error)?.message ?? error);
      if (
        oauthProvider === 'google' &&
        /PRISM_GOOGLE_CLIENT_ID|OAUTH_FAILED.*google|google.*oauth.*(unavailable|not configured)/i.test(message)
      ) {
        openGoogleFallback();
      } else {
        setOauthError(/OAUTH_CANCELLED/.test(message) ? 'Sign in was cancelled.' : message);
      }
    } finally {
      setOauthBusy(null);
    }
  };

  // Google AI Studio key fallback: paste once, auto-verify, auto-connect.
  useEffect(() => {
    if (!googleFallbackOpen) return undefined;
    const key = googleKey.trim();
    if (!key) {
      setGoogleVerify({ state: 'idle' });
      return undefined;
    }
    if (key.length < 8) {
      setGoogleVerify({ state: 'idle', message: 'Paste your Google AI Studio API key.' });
      return undefined;
    }
    const seq = ++googleVerifySeq.current;
    setGoogleVerify({ state: 'checking', message: 'Checking key…' });
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const googleBase = getApiProvider('google')?.baseUrl ?? 'https://generativelanguage.googleapis.com/v1beta/openai/';
          const result = await providerTestConnection({
            provider: 'google',
            baseUrl: googleBase,
            apiKey: key,
            model: GOOGLE_FALLBACK_MODEL,
            authMode: 'apiKey',
          });
          if (seq !== googleVerifySeq.current) return;
          if (!result?.ok) {
            setGoogleVerify({ state: 'error', message: result?.error || 'Connection failed.' });
            return;
          }
          if (googleSavedKeyRef.current !== key) {
            await applyConfigRef.current(
              {
                provider: 'google',
                baseUrl: googleBase,
                model: GOOGLE_FALLBACK_MODEL,
                apiKey: key,
                credentialRef: undefined,
                authMode: 'api_key',
                accountLabel: undefined,
                oauthProvider: undefined,
                tokenExpiresAt: undefined,
              },
              { autoSave: true },
            );
            googleSavedKeyRef.current = key;
          }
          if (seq === googleVerifySeq.current) {
            setGoogleVerify({ state: 'ok', message: 'Google AI Studio connected.' });
          }
        } catch (error) {
          if (seq === googleVerifySeq.current) {
            googleSavedKeyRef.current = '';
            setGoogleVerify({
              state: 'error',
              message: String((error as Error)?.message ?? error),
            });
          }
        }
      })();
    }, 450);
    return () => window.clearTimeout(timer);
  }, [googleFallbackOpen, googleKey]);

  // ── Path 3: Optional RAM-tiered Qwen 3.5 ───────────────────────────────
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
      } else if (event.phase === 'ready') {
        const startTier = startTierRef.current ?? event.tierId ?? null;
        startTierRef.current = null;
        if (!startTier) {
          setLlmBusy(false);
          void refreshLlmStatus();
          return;
        }
        void (async () => {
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
            await applyConfigRef.current({
              provider: 'ollama',
              baseUrl: started.endpointUrl,
              model: started.modelId,
              apiKey: '',
              credentialRef: undefined,
              authMode: 'api_key',
              accountLabel: undefined,
              oauthProvider: undefined,
              tokenExpiresAt: undefined,
            });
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
    } catch (error) {
      setLlmStatusError(String((error as Error)?.message ?? error));
    }
  };

  const startQwen = async () => {
    const target = tierId || llm?.selectedTier || undefined;
    setLlmBusy(true);
    setLlmStatusError('');
    try {
      const started = await localLlmStart(target);
      if (!alive.current) return;
      setLlm((previous) =>
        previous ? { ...previous, running: true, endpointUrl: started.endpointUrl } : previous,
      );
      await applyConfigRef.current({
        provider: 'ollama',
        baseUrl: started.endpointUrl,
        model: started.modelId,
        apiKey: '',
        credentialRef: undefined,
        authMode: 'api_key',
        accountLabel: undefined,
        oauthProvider: undefined,
        tokenExpiresAt: undefined,
      });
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
    () => [
      { id: 'signin', label: 'Sign in with Account' },
      { id: 'apiKey', label: 'API Key / Local Server' },
      { id: 'local', label: 'Qwen 3.5 (Optional)' },
    ],
    [],
  );

  return (
    <section
      className={`provider-onboarding provider-onboarding--${variant}`}
      aria-label="AI provider setup"
      data-agent-id="provider-onboarding"
    >
      <header className="provider-onboarding__head">
        <div>
          <h3>{variant === 'first-run' ? 'Connect an AI provider' : 'Quick setup'}</h3>
          <p>Connect an AI provider or run locally.</p>
        </div>
        {onOpenSettings && variant === 'first-run' && (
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
        <div role="tabpanel" aria-label="Sign in with Account" className="provider-onboarding__panel">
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
                <small>
                  {connectedProvider === 'google' ? 'Google' : 'OpenRouter'} · system keychain
                </small>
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
              <button
                type="button"
                className="provider-onboarding__primary"
                disabled={oauthBusy !== null}
                onClick={() => void signIn('openrouter')}
              >
                {oauthBusy === 'openrouter' ? 'Waiting for browser sign-in…' : 'Sign in with OpenRouter'}
              </button>
              <button
                type="button"
                className="provider-onboarding__secondary"
                disabled={oauthBusy !== null}
                onClick={() => void signIn('google')}
              >
                {oauthBusy === 'google' ? 'Waiting for browser sign-in…' : 'Sign in with Google'}
              </button>
            </div>
          )}
          {googleFallbackOpen && (
            <div className="provider-onboarding__google-fallback" data-google-fallback>
              <div className="provider-onboarding__google-head">
                <strong>Google AI Studio</strong>
                <span>Model: {GOOGLE_FALLBACK_MODEL}</span>
              </div>
              <label className="provider-onboarding__field" htmlFor="provider-onboarding-google-key">
                <span>Google AI Studio API key</span>
                <div className="provider-onboarding__key-row">
                  <input
                    id="provider-onboarding-google-key"
                    type={showGoogleKey ? 'text' : 'password'}
                    value={googleKey}
                    onChange={(event) => setGoogleKey(event.target.value)}
                    placeholder="AIza..."
                    autoComplete="off"
                    aria-label="Google AI Studio API key"
                  />
                  <button
                    type="button"
                    className="provider-onboarding__ghost"
                    onClick={() => setShowGoogleKey((value) => !value)}
                  >
                    {showGoogleKey ? 'Hide key' : 'Show key'}
                  </button>
                  <a
                    className="provider-onboarding__link"
                    href={caps.googleAiStudioUrl || GOOGLE_AI_STUDIO_URL}
                    target="_blank"
                    rel="noreferrer"
                  >
                    Open AI Studio
                  </a>
                </div>
              </label>
              {googleVerify.message && (
                <p
                  className={`provider-onboarding__status ${googleVerify.state === 'error' ? 'is-error' : googleVerify.state === 'ok' ? 'is-ok' : ''}`}
                  role={googleVerify.state === 'error' ? 'alert' : 'status'}
                >
                  {googleVerify.message}
                </p>
              )}
            </div>
          )}
          {oauthError && (
            <p className="provider-onboarding__error" role="alert">
              {oauthError}
            </p>
          )}
        </div>
      )}

      {tab === 'apiKey' && (
        <div role="tabpanel" aria-label="API Key / Local Server" className="provider-onboarding__panel">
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
                {provider?.name} needs no API key. Endpoint: <code>{baseUrl || provider?.baseUrl}</code>
              </p>
            )}
          </div>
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
        <div role="tabpanel" aria-label="Qwen 3.5 (Optional)" className="provider-onboarding__panel">
          <div className="provider-onboarding__qwen-head">
            <div>
              <strong>Qwen 3.5</strong>
              <span className="provider-onboarding__optional">Optional</span>
            </div>
          </div>
          <p className="provider-onboarding__hint">Offline local assistant. Runs on this device.</p>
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
                  <button
                    type="button"
                    className="provider-onboarding__secondary"
                    disabled={llmBusy}
                    onClick={() => void stopQwen()}
                  >
                    Stop
                  </button>
                ) : (
                  <button
                    type="button"
                    className="provider-onboarding__primary"
                    disabled={llmBusy}
                    onClick={() => void startQwen()}
                  >
                    Start
                  </button>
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
