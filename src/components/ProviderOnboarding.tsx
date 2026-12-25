import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { LocalLlmDownloadProgressEvent, LocalLlmStatus, OAuthProvider, OAuthSession, OmniRouteConfig, ProviderModel } from '../types';
import { API_PROVIDERS, getApiProvider } from '../services/apiProviders';
import {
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

export interface ProviderOnboardingProps {
  config: OmniRouteConfig;
  /** Applies the chosen provider/model/credentials to settings. */
  onChange?: (patch: Partial<OmniRouteConfig>) => void | Promise<unknown>;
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

function connectedLabel(session: OAuthSession | null, credentialRef?: string): string {
  if (session?.accountLabel) return session.accountLabel;
  const provider = oauthProviderFromRef(credentialRef);
  if (!provider) return '';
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
  onOpenSettings,
  variant = 'settings',
}: ProviderOnboardingProps) {
  const [tab, setTab] = useState<OnboardingTab>('signin');
  const applyConfig = async (patch: Partial<OmniRouteConfig>) => {
    await onChange?.(patch);
  };

  // ── Path 1: OAuth PKCE ────────────────────────────────────────────────
  const [oauthBusy, setOauthBusy] = useState<OAuthProvider | null>(null);
  const [oauthSession, setOauthSession] = useState<OAuthSession | null>(null);
  const [oauthError, setOauthError] = useState('');
  const configuredOAuthProvider = oauthProviderFromRef(config.credentialRef);
  const connectedProvider = oauthSession?.provider ?? configuredOAuthProvider;
  const isConnected = (!!config.credentialRef && !!configuredOAuthProvider) || !!oauthSession;
  const connectedCredentialRef = config.credentialRef ?? oauthSession?.credentialRef ?? '';

  const signIn = async (provider: OAuthProvider) => {
    if (oauthBusy) return;
    setOauthBusy(provider);
    setOauthError('');
    try {
      const session = await authStartOAuth(provider);
      setOauthSession(session);
      const entry = getApiProvider(provider);
      await applyConfig({
        provider: entry?.id ?? provider,
        baseUrl: entry?.baseUrl ?? config.baseUrl,
        model: entry?.defaultModel ?? config.model,
        apiKey: '',
        credentialRef: session.credentialRef,
      });
    } catch (error) {
      const message = String((error as Error)?.message ?? error);
      setOauthError(/OAUTH_CANCELLED/.test(message) ? 'Sign in was cancelled.' : message);
    } finally {
      setOauthBusy(null);
    }
  };

  const disconnect = async () => {
    const provider = connectedProvider;
    const credentialRef = config.credentialRef ?? oauthSession?.credentialRef;
    if (!provider || !credentialRef) return;
    setOauthBusy(provider);
    setOauthError('');
    try {
      await authDisconnect(provider, credentialRef);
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
    await applyConfig({
      ...(config.provider === provider
        ? { provider: '', baseUrl: '', model: '' }
        : {}),
      apiKey: '',
      credentialRef: undefined,
    });
    setOauthBusy(null);
  };

  // ── Path 2: API key / cloud / local server ────────────────────────────
  const [providerId, setProviderId] = useState(() => config.provider || 'openrouter');
  const [apiKey, setApiKey] = useState(config.apiKey ?? '');
  const [baseUrl, setBaseUrl] = useState(() => config.baseUrl || getApiProvider(config.provider || 'openrouter')?.baseUrl || '');
  const [model, setModel] = useState(() => config.model || getApiProvider(config.provider || 'openrouter')?.defaultModel || '');
  const [showKey, setShowKey] = useState(false);
  const [testBusy, setTestBusy] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; latencyMs?: number; detectedModel?: string | null; error?: string | null } | null>(null);
  const [modelsBusy, setModelsBusy] = useState(false);
  const [models, setModels] = useState<ProviderModel[]>([]);
  const [modelsError, setModelsError] = useState('');
  const [detectBusy, setDetectBusy] = useState(false);
  const [detected, setDetected] = useState<Array<{ id: string; baseUrl: string; models: string[]; available: boolean }>>([]);
  const [detectError, setDetectError] = useState('');
  const [saveError, setSaveError] = useState('');
  const provider = getApiProvider(providerId) ?? API_PROVIDERS[0];
  const suggestedModels = provider?.suggestedModels ?? [];
  const credentialRef = config.credentialRef;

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
      await applyConfig({
        provider: providerId,
        baseUrl: baseUrl.trim() || provider?.baseUrl || '',
        model: model.trim(),
        apiKey: provider?.needsKey ? apiKey.trim() : '',
        ...(credentialRef && config.provider === providerId ? {} : { credentialRef: undefined }),
      });
    } catch (error) {
      setSaveError(String((error as Error)?.message ?? error));
    }
  };

  // ── Path 3: Optional built-in Qwen 3.5 4B ─────────────────────────────
  const [includeVision, setIncludeVision] = useState(false);
  const [llm, setLlm] = useState<LocalLlmStatus | null>(null);
  const [llmStatusError, setLlmStatusError] = useState('');
  const [llmBusy, setLlmBusy] = useState(false);
  const [llmProgress, setLlmProgress] = useState<LocalLlmDownloadProgressEvent | null>(null);
  const startAfterDownload = useRef(false);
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
    alive.current = true;
    void refreshLlmStatus();
    const unsubscribe = subscribeLocalLlmDownloadProgress((event) => {
      if (!alive.current) return;
      setLlmProgress(event);
      setLlm((previous) => ({
        modelId: previous?.modelId ?? event.modelId ?? LOCAL_QWEN_MODEL_ID,
        installed: event.phase === 'ready' ? true : previous?.installed ?? false,
        mmprojInstalled: previous?.mmprojInstalled ?? false,
        running: previous?.running ?? false,
        endpointUrl: previous?.endpointUrl ?? null,
        downloading: event.phase === 'downloading' || event.phase === 'verifying',
        progress: event.phase === 'ready' ? 1 : event.progress,
        sizeBytes: event.phase === 'ready' && event.totalBytes ? event.totalBytes : previous?.sizeBytes ?? 0,
        error: event.phase === 'error' ? event.error ?? 'Download failed.' : null,
      }));
      if (event.phase === 'error') {
        startAfterDownload.current = false;
        setLlmBusy(false);
      } else if (event.phase === 'cancelled') {
        startAfterDownload.current = false;
        setLlmBusy(false);
      } else if (event.phase === 'ready') {
        if (startAfterDownload.current) {
          startAfterDownload.current = false;
          void (async () => {
            try {
              const started = await localLlmStart();
              if (!alive.current) return;
              setLlm((previous) => previous ? {
                ...previous,
                installed: true,
                running: true,
                endpointUrl: started.endpointUrl,
                progress: 1,
              } : previous);
              await applyConfig({
                provider: 'ollama',
                baseUrl: started.endpointUrl,
                model: started.modelId,
                apiKey: '',
                credentialRef: undefined,
              });
            } catch (error) {
              if (alive.current) {
                setLlm((previous) => previous ? { ...previous, error: String((error as Error)?.message ?? error) } : previous);
              }
            } finally {
              if (alive.current) setLlmBusy(false);
            }
          })();
        } else {
          setLlmBusy(false);
        }
      }
    });
    return () => {
      alive.current = false;
      unsubscribe();
    };
  }, [refreshLlmStatus]);

  const downloadQwen = async () => {
    if (llmBusy) return;
    setLlmBusy(true);
    setLlmStatusError('');
    setLlmProgress(null);
    startAfterDownload.current = true;
    try {
      const response = await localLlmDownload(includeVision);
      if (!alive.current) return;
      if (response?.jobId) {
        setLlm((previous) => previous ? { ...previous, downloading: true, error: null } : {
          modelId: LOCAL_QWEN_MODEL_ID,
          installed: false,
          mmprojInstalled: false,
          running: false,
          endpointUrl: null,
          downloading: true,
          progress: 0,
          sizeBytes: 0,
          error: null,
        });
      }
    } catch (error) {
      startAfterDownload.current = false;
      setLlmBusy(false);
      setLlmStatusError(String((error as Error)?.message ?? error));
    }
  };

  const cancelQwen = async () => {
    try {
      await localLlmCancelDownload();
      startAfterDownload.current = false;
      setLlm((previous) => previous ? { ...previous, downloading: false } : previous);
      setLlmBusy(false);
    } catch (error) {
      setLlmStatusError(String((error as Error)?.message ?? error));
    }
  };

  const startQwen = async () => {
    setLlmBusy(true);
    setLlmStatusError('');
    try {
      const started = await localLlmStart();
      if (!alive.current) return;
      setLlm((previous) => previous ? { ...previous, running: true, endpointUrl: started.endpointUrl } : previous);
      await applyConfig({
        provider: 'ollama',
        baseUrl: started.endpointUrl,
        model: started.modelId,
        apiKey: '',
        credentialRef: undefined,
      });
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
        setLlm((previous) => previous ? { ...previous, running: false, endpointUrl: null } : previous);
      }
    } catch (error) {
      if (alive.current) setLlmStatusError(String((error as Error)?.message ?? error));
    } finally {
      if (alive.current) setLlmBusy(false);
    }
  };

  const deleteQwen = async () => {
    setLlmBusy(true);
    try {
      await localLlmDelete();
      if (alive.current) {
        setLlm((previous) => previous ? {
          ...previous,
          installed: false,
          mmprojInstalled: false,
          running: false,
          endpointUrl: null,
          progress: 0,
          sizeBytes: 0,
          error: null,
        } : previous);
        setLlmProgress(null);
      }
    } catch (error) {
      if (alive.current) setLlmStatusError(String((error as Error)?.message ?? error));
    } finally {
      if (alive.current) setLlmBusy(false);
    }
  };

  const qwenPercent = Math.max(0, Math.min(100, Math.round((llmProgress?.progress ?? llm?.progress ?? 0) * 100)));
  const qwenDownloading = !!llm?.downloading || llmProgress?.phase === 'downloading' || llmProgress?.phase === 'verifying';
  const qwenError = llmStatusError || llm?.error || (llmProgress?.phase === 'error' ? llmProgress.error : '');
  const tabItems = useMemo<Array<{ id: OnboardingTab; label: string }>>(() => [
    { id: 'signin', label: 'Sign in with Account' },
    { id: 'apiKey', label: 'API Key / Local Server' },
    { id: 'local', label: 'Qwen 3.5 4B (Optional)' },
  ], []);

  return (
    <section className={`provider-onboarding provider-onboarding--${variant}`} aria-label="AI provider setup" data-agent-id="provider-onboarding">
      <header className="provider-onboarding__head">
        <div>
          <h3>{variant === 'first-run' ? 'Connect an AI provider' : 'Quick setup'}</h3>
          <p>Sign in with an account, paste an API key, connect a local server, or add the optional offline Qwen 3.5 4B assistant.</p>
        </div>
        {onOpenSettings && variant === 'first-run' && (
          <button type="button" className="provider-onboarding__link" onClick={onOpenSettings}>Open AI settings</button>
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
            Browser OAuth 2.0 + PKCE — tokens stay in your system keychain. OpenRouter unlocks OpenAI, Claude, Gemini, Gemma 4 31B and DeepSeek in one login; Google signs in directly to Google AI.
          </p>
          {isConnected && connectedProvider ? (
            <div className="provider-onboarding__connected" role="status">
              <span>
                Connected as <strong>{connectedLabel(oauthSession, config.credentialRef)}</strong>
                <small>{connectedProvider === 'google' ? 'Google' : 'OpenRouter'} · protected by the system keychain</small>
              </span>
              <button type="button" className="provider-onboarding__danger" disabled={oauthBusy !== null} onClick={() => void disconnect()}>
                {oauthBusy ? 'Disconnecting…' : 'Disconnect'}
              </button>
            </div>
          ) : (
            <div className="provider-onboarding__oauth-buttons">
              <button type="button" className="provider-onboarding__primary" disabled={oauthBusy !== null} onClick={() => void signIn('openrouter')}>
                {oauthBusy === 'openrouter' ? 'Waiting for browser sign-in…' : 'Sign in with OpenRouter'}
              </button>
              <button type="button" className="provider-onboarding__secondary" disabled={oauthBusy !== null} onClick={() => void signIn('google')}>
                {oauthBusy === 'google' ? 'Waiting for browser sign-in…' : 'Sign in with Google'}
              </button>
            </div>
          )}
          {oauthError && <p className="provider-onboarding__error" role="alert">{oauthError}</p>}
        </div>
      )}

      {tab === 'apiKey' && (
        <div role="tabpanel" aria-label="API Key / Local Server" className="provider-onboarding__panel">
          <div className="provider-onboarding__grid">
            <label className="provider-onboarding__field">
              <span>Provider</span>
              <select aria-label="Connect provider" value={providerId} onChange={(event) => chooseProvider(event.target.value)}>
                {API_PROVIDERS.map((entry) => (
                  <option key={entry.id} value={entry.id}>{entry.name}</option>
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
                {suggestedModels.map((entry) => <option key={entry} value={entry} />)}
                {models.map((entry) => <option key={entry.id} value={entry.id} label={entry.label} />)}
              </datalist>
            </label>
            {provider?.canEditBaseUrl && (
              <label className="provider-onboarding__field provider-onboarding__field--wide">
                <span>API Base URL</span>
                <input aria-label="Connect base URL" value={baseUrl} onChange={(event) => setBaseUrl(event.target.value)} placeholder={provider.baseUrl} />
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
                    placeholder={credentialRef ? 'Saved securely in system keychain — enter to replace' : provider.keyPlaceholder}
                    autoComplete="off"
                  />
                  <button type="button" className="provider-onboarding__ghost" onClick={() => setShowKey((value) => !value)}>
                    {showKey ? 'Hide key' : 'Show key'}
                  </button>
                  {provider.consoleUrl && (
                    <a className="provider-onboarding__link" href={provider.consoleUrl} target="_blank" rel="noreferrer">Get API Key</a>
                  )}
                </div>
              </div>
            ) : (
              <p className="provider-onboarding__hint provider-onboarding__field--wide">
                {provider?.name} runs locally or keyless — no API key required. Endpoint: <code>{baseUrl || provider?.baseUrl}</code>
              </p>
            )}
          </div>
          {models.length > 0 && (
            <label className="provider-onboarding__field">
              <span>Available models</span>
              <select aria-label="Available models" value={model} onChange={(event) => setModel(event.target.value)}>
                {models.map((entry) => (
                  <option key={entry.id} value={entry.id}>{entry.label || entry.id}</option>
                ))}
              </select>
            </label>
          )}
          <div className="provider-onboarding__actions">
            <button type="button" className="provider-onboarding__secondary" disabled={testBusy} onClick={() => void testConnection()}>
              {testBusy ? 'Testing…' : 'Test Connection'}
            </button>
            <button type="button" className="provider-onboarding__secondary" disabled={modelsBusy} onClick={() => void refreshModels()}>
              {modelsBusy ? 'Refreshing…' : 'Refresh Models'}
            </button>
            <button type="button" className="provider-onboarding__secondary" disabled={detectBusy} onClick={() => void detectLocal()}>
              {detectBusy ? 'Detecting…' : 'Detect Local Ollama / LM Studio'}
            </button>
            <button type="button" className="provider-onboarding__primary" onClick={() => void useProvider()}>
              Save &amp; Use
            </button>
          </div>
          {testResult && (
            <p className={`provider-onboarding__status ${testResult.ok ? 'is-ok' : 'is-error'}`} role={testResult.ok ? 'status' : 'alert'}>
              {testResult.ok
                ? `Connection OK · ${Math.round(testResult.latencyMs ?? 0)} ms${testResult.detectedModel ? ` · ${testResult.detectedModel}` : ''}`
                : `Connection failed: ${testResult.error ?? 'unknown error'}`}
            </p>
          )}
          {modelsError && <p className="provider-onboarding__error" role="alert">{modelsError}</p>}
          {detectError && <p className="provider-onboarding__error" role="alert">{detectError}</p>}
          {detected.length > 0 && (
            <ul className="provider-onboarding__detected" aria-label="Detected local providers">
              {detected.map((entry) => (
                <li key={entry.id}>
                  <span><strong>{entry.id === 'lmstudio' ? 'LM Studio' : 'Ollama'}</strong> · {entry.available ? `${entry.models.length} model${entry.models.length === 1 ? '' : 's'} at ${entry.baseUrl}` : 'not running'}</span>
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
          {saveError && <p className="provider-onboarding__error" role="alert">{saveError}</p>}
        </div>
      )}

      {tab === 'local' && (
        <div role="tabpanel" aria-label="Qwen 3.5 4B Optional" className="provider-onboarding__panel">
          <div className="provider-onboarding__qwen-head">
            <div>
              <strong>Qwen 3.5 4B</strong>
              <span className="provider-onboarding__optional">Optional</span>
            </div>
            <span className="provider-onboarding__size">~2.5 GB · Q4_K_M</span>
          </div>
          <p className="provider-onboarding__hint">
            Optional built-in offline assistant. Downloads the Qwen 3.5 4B Q4_K_M weights locally and runs on this device — no account or cloud key needed. ~2.5 GB download; add the optional vision projector (mmproj) for +0.7 GB.
          </p>
          <label className="provider-onboarding__checkbox">
            <input
              type="checkbox"
              aria-label="Also download vision projector (mmproj)"
              checked={includeVision}
              disabled={qwenDownloading || llmBusy}
              onChange={(event) => setIncludeVision(event.target.checked)}
            />
            <span>Also download vision projector (mmproj, +0.7 GB)</span>
          </label>
          {qwenDownloading && (
            <div className="provider-onboarding__progress" role="status">
              <progress aria-label="Qwen download progress" max={100} value={qwenPercent} />
              <span>{qwenPercent}%{llmProgress ? ` · ${formatBytes(llmProgress.downloadedBytes)} of ${formatBytes(llmProgress.totalBytes)}` : ''}</span>
            </div>
          )}
          {llm?.installed && !qwenDownloading && (
            <p className="provider-onboarding__status is-ok" role="status">
              {llm.running ? `Running at ${llm.endpointUrl ?? 'local endpoint'}` : 'Installed on this device'}
              {llm.sizeBytes ? ` · ${formatBytes(llm.sizeBytes)}` : ''}
              {llm.mmprojInstalled ? ' · vision ready' : ''}
            </p>
          )}
          {qwenError && <p className="provider-onboarding__error" role="alert">{qwenError}</p>}
          <div className="provider-onboarding__actions">
            {qwenDownloading ? (
              <button type="button" className="provider-onboarding__danger" onClick={() => void cancelQwen()}>Cancel download</button>
            ) : !llm?.installed ? (
              <button type="button" className="provider-onboarding__primary" disabled={llmBusy} onClick={() => void downloadQwen()}>
                {llmBusy ? 'Starting download…' : 'Download & Enable'}
              </button>
            ) : (
              <>
                {llm.running ? (
                  <button type="button" className="provider-onboarding__secondary" disabled={llmBusy} onClick={() => void stopQwen()}>Stop</button>
                ) : (
                  <button type="button" className="provider-onboarding__primary" disabled={llmBusy} onClick={() => void startQwen()}>Start</button>
                )}
                <button type="button" className="provider-onboarding__danger" disabled={llmBusy} onClick={() => void deleteQwen()}>Delete</button>
              </>
            )}
          </div>
        </div>
      )}
    </section>
  );
}

export default ProviderOnboarding;
