import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type {
  AuthCapabilities,
  AuthDisconnectResponse,
  DetectLocalProvidersResponse,
  OAuthDeviceCodeEvent,
  OAuthProvider,
  OAuthSession,
  ProviderListModelsRequest,
  ProviderModelsResponse,
  ProviderTestRequest,
  ProviderTestResult,
} from '../types';

/**
 * Typed wrappers for the provider onboarding commands defined in
 * docs/IPC_CONTRACT.md. OAuth tokens never cross this boundary: the keychain
 * reference returned by `auth_start_oauth` is the only credential handle the
 * frontend stores.
 */
export const authCapabilities = (): Promise<AuthCapabilities> =>
  invoke<AuthCapabilities>('auth_capabilities');

export const authStartOAuth = (provider: OAuthProvider): Promise<OAuthSession> =>
  invoke<OAuthSession>('auth_start_oauth', { request: { provider } });

export const authDisconnect = (provider: string, credentialRef: string): Promise<AuthDisconnectResponse> =>
  invoke<AuthDisconnectResponse>('auth_disconnect', { request: { provider, credentialRef } });

export const providerTestConnection = (request: ProviderTestRequest): Promise<ProviderTestResult> =>
  invoke<ProviderTestResult>('provider_test_connection', { request });

export const providerListModels = (request: ProviderListModelsRequest): Promise<ProviderModelsResponse> =>
  invoke<ProviderModelsResponse>('provider_list_models', { request });

export const detectLocalProviders = (): Promise<DetectLocalProvidersResponse> =>
  invoke<DetectLocalProvidersResponse>('detect_local_providers');

/**
 * Subscribes to the global `oauth-device-code` event emitted by
 * `auth_start_oauth` while a browser device-authorization flow (such as Kilo
 * AI Gateway) is pending. Listens on the Tauri event bridge and on the
 * browser `prism-oauth-device-code` custom event so desktop and Playwright
 * harnesses share one clean bridge. Returns an unsubscribe function.
 */
export function subscribeOAuthDeviceCode(
  handler: (event: OAuthDeviceCodeEvent) => void,
): () => void {
  let stopped = false;
  let unlisten: UnlistenFn | null = null;

  const onCustomEvent = (event: Event) => {
    if (stopped) return;
    const detail = (event as CustomEvent<OAuthDeviceCodeEvent | undefined>).detail;
    if (detail && typeof detail === 'object') handler(detail);
  };

  if (typeof window !== 'undefined') {
    window.addEventListener('prism-oauth-device-code', onCustomEvent as EventListener);
  }

  void listen<OAuthDeviceCodeEvent>('oauth-device-code', ({ payload }) => {
    if (!stopped && payload) handler(payload);
  })
    .then((fn) => {
      if (stopped) fn();
      else unlisten = fn;
    })
    .catch(() => {
      /* Non-Tauri previews have no event bridge; the custom event still works. */
    });

  return () => {
    stopped = true;
    if (typeof window !== 'undefined') {
      window.removeEventListener('prism-oauth-device-code', onCustomEvent as EventListener);
    }
    unlisten?.();
    unlisten = null;
  };
}

export const providerRuntime = {
  authCapabilities,
  authStartOAuth,
  authDisconnect,
  providerTestConnection,
  providerListModels,
  detectLocalProviders,
  subscribeOAuthDeviceCode,
};
