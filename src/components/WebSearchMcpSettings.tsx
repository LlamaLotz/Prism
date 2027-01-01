import { useCallback, useEffect, useState } from 'react';
import type { WebSearchMcpStatus } from '../types';
import { webSearchMcpInstall, webSearchMcpSetEnabled, webSearchMcpStatus } from '../services/webSearchMcp';
import { toast } from '../services/toast';

/**
 * Settings → AI section for the optional `mrkrsl/web-search-mcp` engine.
 * Mirrors web_search_mcp_status / install / set_enabled from the IPC contract.
 */
export function WebSearchMcpSettings() {
  const [status, setStatus] = useState<WebSearchMcpStatus | null>(null);
  const [busy, setBusy] = useState<'loading' | 'install' | 'toggle' | null>('loading');

  const refresh = useCallback(async () => {
    if (typeof window !== 'undefined' && !('__TAURI_INTERNALS__' in window)) {
      setBusy(null);
      return;
    }
    try {
      const result = await webSearchMcpStatus();
      if (result && typeof result === 'object' && 'installed' in result) {
        setStatus({
          enabled: !!result.enabled,
          installed: !!result.installed,
          running: !!result.running,
          nodeAvailable: !!result.nodeAvailable,
          browserPath: result.browserPath ?? null,
          message: String(result.message ?? ''),
        });
        toast.dismissKey('web-search-mcp-error');
      }
    } catch (e) {
      toast.error(String((e as Error)?.message ?? e), { key: 'web-search-mcp-error', title: 'Web Search Engine' });
    } finally {
      setBusy(current => current === 'loading' ? null : current);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const install = async () => {
    if (busy) return;
    setBusy('install');
    toast.dismissKey('web-search-mcp-error');
    try {
      const result = await webSearchMcpInstall();
      const text = result?.message || (result?.ok ? 'Installed mrkrsl/web-search-mcp.' : 'Install did not complete.');
      if (result?.ok) toast.success(text, { key: 'web-search-mcp-status' });
      else toast.warning(text, { key: 'web-search-mcp-status' });
      await refresh();
    } catch (e) {
      toast.error(String((e as Error)?.message ?? e), { key: 'web-search-mcp-error', title: 'Web Search Engine' });
    } finally {
      setBusy(null);
    }
  };

  const toggleEnabled = async (enabled: boolean) => {
    if (busy) return;
    setBusy('toggle');
    toast.dismissKey('web-search-mcp-error');
    try {
      const result = await webSearchMcpSetEnabled(enabled);
      setStatus(previous => previous ? {
        ...previous,
        enabled: !!result.enabled,
        running: !!result.running,
      } : previous);
      toast.success(result.enabled
        ? (result.running ? 'Web search engine enabled and running.' : 'Web search engine enabled; install it or start Node.js to run.')
        : 'Web search engine disabled.', { key: 'web-search-mcp-status' });
      await refresh();
    } catch (e) {
      toast.error(String((e as Error)?.message ?? e), { key: 'web-search-mcp-error', title: 'Web Search Engine' });
    } finally {
      setBusy(null);
    }
  };

  return (
    <section className="web-search-mcp-settings mt-6 rounded-xl border border-slate-800 bg-slate-900/40 p-5" aria-label="Web Search Engine" data-agent-id="web-search-mcp-settings">
      <div className="flex items-start justify-between gap-4 mb-2">
        <div>
          <h3 className="ui-heading text-sm font-semibold text-slate-100">Web Search Engine</h3>
          <p className="text-xs text-slate-500 mt-1">
            <code className="font-mono">mrkrsl/web-search-mcp</code> is an optional engine for the AI assistant’s web search and page reading. Research does not use it.
          </p>
        </div>
        <button
          type="button"
          className="runtime-button"
          disabled={busy !== null}
          onClick={() => void refresh()}
        >
          {busy === 'loading' ? 'Checking…' : 'Refresh Web Search Status'}
        </button>
      </div>
      {status ? (
        <div className="web-search-mcp-status grid gap-1 text-xs text-slate-300" role="group" aria-label="Web search engine status">
          <p className="m-0">
            <strong className="text-slate-200">Status:</strong>{' '}
            {status.installed ? (status.running ? 'Installed · running' : 'Installed · stopped') : 'Not installed'}
            {' · '}
            {status.enabled ? 'Enabled' : 'Disabled'}
            {' · '}
            Node.js {status.nodeAvailable ? 'available' : 'not found'}
          </p>
          {status.browserPath && <p className="m-0 text-slate-500 font-mono break-all">Browser: {status.browserPath}</p>}
          {status.message && <p className="m-0 text-slate-400">{status.message}</p>}
        </div>
      ) : (
        <p className="text-xs text-slate-500">Web search engine status is unavailable in this preview.</p>
      )}
      <div className="runtime-actions flex flex-wrap items-center gap-2 mt-3">
        <button
          type="button"
          className="runtime-button runtime-primary"
          disabled={busy !== null}
          onClick={() => void install()}
        >
          {busy === 'install' ? 'Installing…' : 'Install'}
        </button>
        <label className="inline-flex items-center gap-2 text-xs text-slate-300">
          <input
            type="checkbox"
            aria-label="Enable web search engine"
            checked={!!status?.enabled}
            disabled={busy !== null || !status?.installed}
            onChange={(event) => void toggleEnabled(event.target.checked)}
          />
          Enable web search
        </label>
      </div>
    </section>
  );
}

export default WebSearchMcpSettings;
