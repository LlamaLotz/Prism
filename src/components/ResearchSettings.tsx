import { useEffect, useRef, useState } from 'react';
import { prefersReducedMotion } from '../lib/motion';
import { researchRuntime, takeResearchSettingsRequest } from '../services/researchRuntime';
import { toast } from '../services/toast';

/**
 * Settings → AI: optional services for Research. The Exa key goes straight to
 * the credential store; the SearXNG address is part of the saved settings.
 */
export function ResearchSettings({ searxngUrl, onSearxngUrl }: { searxngUrl: string; onSearxngUrl: (url: string) => void }) {
  const [key, setKey] = useState('');
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    // A frame later: Settings first puts a newly opened section back at its top.
    const frame = requestAnimationFrame(() => {
      if (!takeResearchSettingsRequest()) return;
      heading.current?.parentElement?.scrollIntoView({ block: 'start', behavior: prefersReducedMotion() ? 'auto' : 'smooth' });
      heading.current?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, []);

  useEffect(() => {
    let alive = true;
    // A preview without the app behind it has no key to report.
    void Promise.resolve()
      .then(() => researchRuntime.searchStatus())
      .then((status) => { if (alive) setSaved(!!status?.exaKey); })
      .catch(() => {});
    return () => { alive = false; };
  }, []);

  const store = async (value: string) => {
    setBusy(true);
    try {
      await researchRuntime.setSearchKey('exa', value);
      setSaved(!!value);
      setKey('');
      toast.success(value ? 'Exa key saved.' : 'Exa key removed.', { key: 'research-search-key' });
    } catch (e) {
      toast.error(String((e as Error)?.message ?? e), { key: 'research-search-key', title: 'Could not save the key' });
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="mt-6 rounded-xl border border-slate-800 bg-slate-900/40 p-5 space-y-4" aria-label="Research" data-agent-id="research-settings">
      <h3 ref={heading} tabIndex={-1} className="ui-heading text-sm font-semibold text-slate-100">Research</h3>
      <div className="space-y-1.5">
        <label className="block text-xs font-medium text-slate-400" htmlFor="research-exa-key">Exa key (optional)</label>
        <div className="flex flex-wrap items-center gap-2">
          <input
            id="research-exa-key"
            type="password"
            autoComplete="off"
            className="min-w-0 flex-1 rounded-lg border border-slate-800 bg-slate-950 px-3 py-2 text-sm text-slate-200 focus:outline-none focus:border-brand-500"
            value={key}
            placeholder={saved ? 'A key is saved' : ''}
            onChange={(event) => setKey(event.target.value)}
            onKeyDown={(event) => { if (event.key === 'Enter') { event.preventDefault(); if (key.trim() && !busy) void store(key.trim()); } }}
          />
          <button type="button" className="runtime-button" disabled={busy || !key.trim()} onClick={() => void store(key.trim())}>Save key</button>
          {saved && <button type="button" className="runtime-button" disabled={busy} onClick={() => void store('')}>Remove key</button>}
        </div>
        <p className="text-xs text-slate-500">Research works without it; your own key raises how often Exa answers.</p>
      </div>
      <div className="space-y-1.5">
        <label className="block text-xs font-medium text-slate-400" htmlFor="research-searxng">SearXNG address (optional)</label>
        <input
          id="research-searxng"
          type="url"
          className="w-full rounded-lg border border-slate-800 bg-slate-950 px-3 py-2 text-sm text-slate-200 focus:outline-none focus:border-brand-500"
          value={searxngUrl}
          placeholder="https://search.example.org"
          onChange={(event) => onSearxngUrl(event.target.value)}
        />
        <p className="text-xs text-slate-500">Research also asks your own SearXNG server when an address is saved here.</p>
      </div>
    </section>
  );
}
