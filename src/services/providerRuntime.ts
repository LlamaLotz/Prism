import { invoke } from '@tauri-apps/api/core';
import type {
  AuthCapabilities,
  AuthDisconnectResponse,
  DetectLocalProvidersResponse,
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

export const providerRuntime = {
  authCapabilities,
  authStartOAuth,
  authDisconnect,
  providerTestConnection,
  providerListModels,
  detectLocalProviders,
};
