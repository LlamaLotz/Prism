import { API_PROVIDERS } from '../services/apiProviders';
import type { Dispatch, ReactNode, SetStateAction } from 'react';
import type { AppSettings } from '../types';
import {
  GlisseTheme,
  PrismButton,
  PrismInput,
  PrismMenu,
  PrismRadioGroup,
  PrismSelect,
} from './glisse';
import './runtime.css';

type ModelSettings = NonNullable<AppSettings['models']>;
const FEATURES = { CHAT: 'Chat', SUMMARIZE: 'Summarize', TAG: 'Tag', CLASSIFY: 'Classify', LINK_SUGGEST: 'Link suggestions', FORMAT: 'AI formatting', AI_SCAN: 'AI scan', RESEARCH: 'Research', VIDEO_VISION: 'Video vision' };
const DEFAULT_TIMEOUT_SECONDS = 180;
const clampTimeout = (value: number) => Number.isFinite(value) ? Math.min(3600, Math.max(10, Math.round(value))) : DEFAULT_TIMEOUT_SECONDS;

const isGlossTheme = (themeStyle?: string) =>
  themeStyle === 'gloss' ||
  (typeof document !== 'undefined' && document.documentElement.classList.contains('theme-gloss'));

const isLightMode = (themeMode?: string) =>
  themeMode === 'light' ||
  (typeof document !== 'undefined' && document.documentElement.classList.contains('mode-light'));

const RuntimeButton = ({ gloss, variant = 'glass', ...props }: {
  gloss: boolean;
  variant?: 'glass' | 'filled' | 'destructive';
  children: ReactNode;
  onClick?: () => void;
  disabled?: boolean;
  className?: string;
}) => gloss
  ? <PrismButton variant={variant} onClick={props.onClick} disabled={props.disabled} className={props.className}>{props.children}</PrismButton>
  : <button type="button" className={`runtime-button ${variant === 'filled' ? 'runtime-primary' : ''} ${props.className ?? ''}`.trim()} onClick={props.onClick} disabled={props.disabled}>{props.children}</button>;

export function AIRoutingSettings({ draft, setDraft }: {
  draft: AppSettings;
  setDraft: Dispatch<SetStateAction<AppSettings>>;
}) {
  const update = (change: (current: ModelSettings) => Partial<ModelSettings>) => setDraft(previous => {
    const current: ModelSettings = { privacy: 'ask_before_cloud', idleSeconds: 300, routes: {}, requestTimeoutMode: 'until_failure', requestTimeoutSeconds: DEFAULT_TIMEOUT_SECONDS, ...previous.models };
    return { ...previous, models: { ...current, ...change(current) } };
  });
  const timeoutMode = draft.models?.requestTimeoutMode ?? 'until_failure';
  const timeoutSeconds = draft.models?.requestTimeoutSeconds ?? DEFAULT_TIMEOUT_SECONDS;
  const saveProvider = () => setDraft(previous => ({
    ...previous,
    models: {
      privacy: 'ask_before_cloud', idleSeconds: 300, routes: {}, requestTimeoutMode: 'until_failure', requestTimeoutSeconds: DEFAULT_TIMEOUT_SECONDS, ...previous.models,
      providers: [...(previous.models?.providers ?? []), {
        id: crypto.randomUUID(), name: `${previous.omniRoute.provider}: ${previous.omniRoute.model}`,
        config: { ...previous.omniRoute }, capabilities: ['generation'],
      }],
    },
  }));
  const gloss = isGlossTheme(draft.appearance?.themeStyle);
  const theme = isLightMode(draft.appearance?.themeMode) ? 'light' : 'dark';
  const privacyOptions = [
    { value: 'strict_local', label: 'Strict Local' },
    { value: 'ask_before_cloud', label: 'Ask Before Cloud' },
    { value: 'hybrid', label: 'Hybrid — explicit task routes only' },
    { value: 'cloud_allowed', label: 'Cloud Allowed' },
  ];
  const providerOptions = API_PROVIDERS.map(provider => ({ value: provider.id, label: provider.name }));

  return <GlisseTheme active={gloss} theme={theme}>
  <section className="runtime-settings">
    <h3>Privacy &amp; model runtime</h3>
    {gloss ? <div className="runtime-field">
      <span>External content processing</span>
      <PrismSelect
        aria-label="External content processing"
        value={draft.models?.privacy ?? 'ask_before_cloud'}
        items={privacyOptions}
        onValueChange={value => update(() => ({ privacy: value as ModelSettings['privacy'] }))}
      />
    </div> : <label>External content processing
      <select value={draft.models?.privacy ?? 'ask_before_cloud'} onChange={e => update(() => ({ privacy: e.target.value as ModelSettings['privacy'] }))}>
        {privacyOptions.map(option => <option key={option.value} value={option.value}>{option.label}</option>)}
      </select>
    </label>}
    <fieldset className="runtime-local runtime-timeout-group">
      <legend>Request timeout</legend>
      {gloss ? <>
        <PrismRadioGroup
          aria-label="Request timeout"
          value={timeoutMode}
          orientation="vertical"
          items={[
            { value: 'until_failure', label: 'Until the AI request fails' },
            { value: 'custom', label: 'Custom timeout' },
          ]}
          onValueChange={value => update(() => value === 'custom'
            ? { requestTimeoutMode: 'custom', requestTimeoutSeconds: clampTimeout(timeoutSeconds) }
            : { requestTimeoutMode: 'until_failure' })}
        />
        <label className="runtime-timeout-field">
          <span>Timeout in seconds</span>
          <input
            className="runtime-timeout-input"
            type="number"
            aria-label="Custom timeout in seconds"
            min={10}
            max={3600}
            step={1}
            value={timeoutSeconds}
            disabled={timeoutMode !== 'custom'}
            onChange={e => update(() => ({ requestTimeoutSeconds: e.target.value === '' ? 0 : Number(e.target.value) }))}
            onBlur={e => update(() => ({ requestTimeoutSeconds: clampTimeout(Number(e.target.value)) }))}
          />
        </label>
        <p className="runtime-helper">No application deadline. The provider or network decides when the request fails.</p>
        <p className="runtime-helper">10–3600 seconds.</p>
      </> : <>
        <label className="runtime-radio">
          <input
            type="radio"
            name="request-timeout-mode"
            value="until_failure"
            aria-describedby="request-timeout-deadline"
            checked={timeoutMode === 'until_failure'}
            onChange={() => update(() => ({ requestTimeoutMode: 'until_failure' }))}
          />
          <span>Until the AI request fails</span>
        </label>
        <p id="request-timeout-deadline" className="runtime-helper">No application deadline. The provider or network decides when the request fails.</p>
        <label className="runtime-radio">
          <input
            type="radio"
            name="request-timeout-mode"
            value="custom"
            checked={timeoutMode === 'custom'}
            onChange={() => update(current => ({ requestTimeoutMode: 'custom', requestTimeoutSeconds: clampTimeout(current.requestTimeoutSeconds ?? DEFAULT_TIMEOUT_SECONDS) }))}
          />
          <span>Custom timeout</span>
        </label>
        <label className="runtime-timeout-field">
          <span>Timeout in seconds</span>
          <input
            className="runtime-timeout-input"
            type="number"
            aria-label="Custom timeout in seconds"
            min={10}
            max={3600}
            step={1}
            value={timeoutSeconds}
            disabled={timeoutMode !== 'custom'}
            // Keep intermediate keystrokes (typing "30" must not clamp to 10
            // after the first digit); validation happens on blur and in Rust.
            onChange={e => update(() => ({ requestTimeoutSeconds: e.target.value === '' ? 0 : Number(e.target.value) }))}
            onBlur={e => update(() => ({ requestTimeoutSeconds: clampTimeout(Number(e.target.value)) }))}
          />
        </label>
        <p className="runtime-helper">10–3600 seconds.</p>
      </>}
    </fieldset>
    <h3>Saved providers and models</h3>
    <p>Save several connections, then choose a model separately in each conversation.</p>
    <RuntimeButton gloss={gloss} variant="filled" onClick={saveProvider}>Add current provider and model</RuntimeButton>
    {(draft.models?.providers??[]).map(profile=><fieldset key={profile.id} className="runtime-local">
      <legend>{profile.name}</legend>
      <label className="runtime-field">Profile name
        {gloss ? <PrismInput aria-label="Profile name" value={profile.name} onValueChange={name=>update(current=>({providers:current.providers?.map(p=>p.id===profile.id?{...p,name}:p)}))}/> : <input value={profile.name} onChange={e=>update(current=>({providers:current.providers?.map(p=>p.id===profile.id?{...p,name:e.target.value}:p)}))}/>}
      </label>
      {gloss ? <div className="runtime-field">
        <span>Provider</span>
        <PrismSelect aria-label="Provider" value={profile.config.provider} items={providerOptions} onValueChange={value=>{const selected=API_PROVIDERS.find(p=>p.id===value);update(current=>({providers:current.providers?.map(p=>p.id===profile.id?{...p,config:{...p.config,provider:value,baseUrl:selected?.baseUrl??'',apiKey:'',credentialRef:undefined}}:p)}));}}/>
      </div> : <label>Provider<select value={profile.config.provider} onChange={e=>{const selected=API_PROVIDERS.find(p=>p.id===e.target.value);update(current=>({providers:current.providers?.map(p=>p.id===profile.id?{...p,config:{...p.config,provider:e.target.value,baseUrl:selected?.baseUrl??'',apiKey:'',credentialRef:undefined}}:p)}));}}>{API_PROVIDERS.map(p=><option key={p.id} value={p.id}>{p.name}</option>)}</select></label>}
      {(['model','baseUrl','apiKey'] as const).map(field=><label className="runtime-field" key={field}>{field==='model'?'Model':field==='baseUrl'?'API address':'API key'}
        {gloss && field !== 'apiKey'
          ? <PrismInput aria-label={field==='model'?'Model':'API address'} value={profile.config[field]} onValueChange={value=>update(current=>({providers:current.providers?.map(p=>p.id===profile.id?{...p,config:{...p.config,[field]:value}}:p)}))}/>
          : <input type={field==='apiKey'?'password':'text'} autoComplete="off" value={profile.config[field]} placeholder={field==='apiKey'&&profile.config.credentialRef?'Saved securely in system keychain — enter to replace':undefined} onChange={e=>update(current=>({providers:current.providers?.map(p=>p.id===profile.id?{...p,config:{...p.config,[field]:e.target.value}}:p)}))}/>}
      </label>)}
      {gloss ? <PrismMenu
        aria-label={`Actions for ${profile.name}`}
        items={[
          {
            label: draft.models?.routes.CHAT===profile.id?'Default for new chats':'Use for new chats',
            disabled: draft.models?.routes.CHAT===profile.id,
            onSelect: () => update(current=>({routes:{...current.routes,CHAT:profile.id}})),
          },
          'separator',
          {
            label: 'Remove profile',
            destructive: true,
            onSelect: () => update(current=>({providers:current.providers?.filter(p=>p.id!==profile.id),routes:Object.fromEntries(Object.entries(current.routes).filter(([,id])=>id!==profile.id))})),
          },
        ]}
      /> : <>
        <button type="button" className="runtime-button" onClick={()=>update(current=>({routes:{...current.routes,CHAT:profile.id}}))} disabled={draft.models?.routes.CHAT===profile.id}>{draft.models?.routes.CHAT===profile.id?'Default for new chats':'Use for new chats'}</button>
        <button type="button" className="runtime-button" onClick={()=>update(current=>({providers:current.providers?.filter(p=>p.id!==profile.id),routes:Object.fromEntries(Object.entries(current.routes).filter(([,id])=>id!==profile.id))}))}>Remove profile</button>
      </>}
    </fieldset>)}
    <details className="runtime-advanced">
      <summary>Advanced AI settings{Object.values(draft.models?.routes ?? {}).some(Boolean) && <span className="ml-2 text-xs">Custom routing active</span>}</summary>
      <fieldset className="runtime-local">
        <legend>Runtime</legend>
        <label>Unload idle embedding model after (seconds)
          <input type="number" min={30} value={draft.models?.idleSeconds ?? 300} onChange={e => update(() => ({ idleSeconds: Math.max(30, Number(e.target.value) || 300) }))} />
        </label>
      </fieldset>

      <div className="runtime-routes">
        <h3>Provider by feature</h3>
        <p>Each feature uses its selected saved provider, or inherits the current AI assistant provider.</p>
        <div className="runtime-routes-grid">
          {Object.entries(FEATURES).map(([task, label]) => <div className="runtime-field" key={task}>
            <span>{label}</span>
            {gloss ? <PrismSelect
              aria-label={label}
              value={draft.models?.routes?.[task] ?? ''}
              items={[
                { value: '', label: `Inherit: ${draft.omniRoute.provider || 'No provider'} · ${draft.omniRoute.model || 'No model selected'}` },
                ...(draft.models?.providers?.map(provider => ({ value: provider.id, label: `${provider.name} · ${provider.config.model}` })) ?? []),
              ]}
              onValueChange={providerId => {
                update(current => {
                  const routes = { ...current.routes };
                  if (providerId) routes[task] = providerId; else delete routes[task];
                  return { routes };
                });
              }}
            /> : <select aria-label={label} value={draft.models?.routes?.[task] ?? ''} onChange={e => {
              const providerId = e.target.value;
              update(current => {
                const routes = { ...current.routes };
                if (providerId) routes[task] = providerId; else delete routes[task];
                return { routes };
              });
            }}>
              <option value="">Inherit: {draft.omniRoute.provider || 'No provider'} · {draft.omniRoute.model || 'No model selected'}</option>
              {draft.models?.providers?.map(provider => <option key={provider.id} value={provider.id}>{provider.name} · {provider.config.model}</option>)}
            </select>}
          </div>)}
        </div>
      </div>
    </details>
    <div className="runtime-local">
      <p><strong>Embeddings:</strong> built-in local</p>
      <p><strong>Standard formatting:</strong> deterministic local; optional AI formatting uses its selected provider</p>
      <p><strong>Notebook generation:</strong> uses the configured generation provider</p>
    </div>
    <p className="mt-3">Privacy applies to Prism AI. A localhost provider may forward to cloud; selecting it does not verify local execution or bypass approval.</p>
  </section>
  </GlisseTheme>;
}
