import { invoke } from '@tauri-apps/api/core';
import type {
  WebSearchMcpEnabledResult,
  WebSearchMcpInstallResult,
  WebSearchMcpStatus,
} from '../types';

/** Web Search Engine MCP (`mrkrsl/web-search-mcp`) contract wrappers. */
export const webSearchMcpStatus = (): Promise<WebSearchMcpStatus> =>
  invoke<WebSearchMcpStatus>('web_search_mcp_status');

export const webSearchMcpInstall = (): Promise<WebSearchMcpInstallResult> =>
  invoke<WebSearchMcpInstallResult>('web_search_mcp_install');

export const webSearchMcpSetEnabled = (enabled: boolean): Promise<WebSearchMcpEnabledResult> =>
  invoke<WebSearchMcpEnabledResult>('web_search_mcp_set_enabled', { request: { enabled } });

export const webSearchMcp = {
  status: webSearchMcpStatus,
  install: webSearchMcpInstall,
  setEnabled: webSearchMcpSetEnabled,
};
