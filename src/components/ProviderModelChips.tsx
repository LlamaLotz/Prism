import { useState } from 'react';
import type { ProviderModel } from '../types';
import type { ProviderModelSuggestion } from '../services/apiProviders';
import './OpenRouterFreeModels.css';

/** True for Kilo's auto selector or any `:free` / `-free` model id. */
export function isKiloFreeModel(id: string): boolean {
  return id === 'kilo-auto/free' || /:free$/i.test(id) || /-free$/i.test(id);
}

export interface ProviderModelChipsProps {
  /** Accessible name for the chip group (e.g. "Kilo free models"). */
  groupLabel: string;
  /** Quiet heading above the chips. */
  title: string;
  suggestions: ProviderModelSuggestion[];
  /** Currently selected model id (highlighted with aria-pressed). */
  selected: string;
  /** Applies (and, where wired, persists) the chosen model. */
  onSelect: (modelId: string) => void | Promise<unknown>;
  /**
   * Optional live catalog loader. When omitted only the curated suggestion
   * chips are rendered.
   */
  loadModels?: () => Promise<ProviderModel[]>;
  /** Filters live `provider_list_models` entries before they become chips. */
  filterLive?: (model: ProviderModel) => boolean;
  loadLabel?: string;
  emptyLiveMessage?: string;
  disabled?: boolean;
  /** Tighter layout for the first-run onboarding card. */
  compact?: boolean;
}

/**
 * One-click model suggestion chips plus an optional live catalog loader.
 * Shared by OpenRouter, Kilo AI Gateway and ChatGPT onboarding/Settings so the
 * chip interaction and accessibility contract stay identical everywhere.
 */
export function ProviderModelChips({
  groupLabel,
  title,
  suggestions,
  selected,
  onSelect,
  loadModels,
  filterLive,
  loadLabel = 'Load live :free models',
  emptyLiveMessage = 'No additional live :free models reported.',
  disabled = false,
  compact = false,
}: ProviderModelChipsProps) {
  const [live, setLive] = useState<ProviderModel[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState('');

  const choose = async (modelId: string) => {
    if (disabled || busyId) return;
    setError('');
    setBusyId(modelId);
    try {
      await onSelect(modelId);
    } catch (cause) {
      setError(String((cause as Error)?.message ?? cause));
    } finally {
      setBusyId(null);
    }
  };

  const loadLive = async () => {
    if (loading || disabled || !loadModels) return;
    setLoading(true);
    setError('');
    try {
      const models = await loadModels();
      const seen = new Set(suggestions.map((entry) => entry.id));
      const free = (Array.isArray(models) ? models : []).filter(
        (model) =>
          !!model &&
          typeof model.id === 'string' &&
          model.id.trim().length > 0 &&
          (!filterLive || filterLive(model)) &&
          !seen.has(model.id),
      );
      const unique = new Map<string, ProviderModel>();
      for (const model of free) unique.set(model.id, model);
      const list = Array.from(unique.values());
      setLive(list);
      if (list.length === 0) setError(emptyLiveMessage);
    } catch (cause) {
      setLive([]);
      setError(String((cause as Error)?.message ?? cause));
    } finally {
      setLoading(false);
    }
  };

  const busy = disabled || busyId !== null;

  return (
    <div
      className={`openrouter-free${compact ? ' openrouter-free--compact' : ''}`}
      role="group"
      aria-label={groupLabel}
    >
      <div className="openrouter-free__head">
        <span className="openrouter-free__title">{title}</span>
        {loadModels ? (
          <button
            type="button"
            className="openrouter-free__load"
            aria-label={loadLabel}
            disabled={busy || loading}
            onClick={() => void loadLive()}
          >
            {loading ? 'Loading…' : loadLabel}
          </button>
        ) : null}
      </div>
      <div className="openrouter-free__chips">
        {suggestions.map((entry) => (
          <button
            key={entry.id}
            type="button"
            className="openrouter-free__chip"
            aria-pressed={selected === entry.id}
            aria-label={entry.label}
            title={`${entry.label} · ${entry.id}`}
            disabled={busy}
            onClick={() => void choose(entry.id)}
          >
            <span className="openrouter-free__chip-label">{entry.label}</span>
            {entry.badge ? (
              <span className="openrouter-free__badge" aria-hidden="true">
                {entry.badge}
              </span>
            ) : null}
          </button>
        ))}
      </div>
      {live.length > 0 && (
        <div className="openrouter-free__chips openrouter-free__chips--live" aria-label="Live free models">
          {live.map((model) => {
            const label = model.label && model.label !== model.id ? model.label : model.id;
            return (
              <button
                key={model.id}
                type="button"
                className="openrouter-free__chip openrouter-free__chip--live"
                aria-pressed={selected === model.id}
                aria-label={label}
                title={model.id}
                disabled={busy}
                onClick={() => void choose(model.id)}
              >
                <span className="openrouter-free__chip-label">{label}</span>
              </button>
            );
          })}
        </div>
      )}
      {error && (
        <p className="openrouter-free__error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

export default ProviderModelChips;
