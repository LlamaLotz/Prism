import { useState } from 'react';
import type { ProviderModel } from '../types';
import { OPENROUTER_FREE_SUGGESTIONS } from '../services/apiProviders';
import './OpenRouterFreeModels.css';

/** True for OpenRouter's auto selector or any `:free` model id. */
export function isOpenRouterFreeModel(id: string): boolean {
  return id === 'openrouter/free' || /:free$/i.test(id);
}

export interface OpenRouterFreeModelsProps {
  /** Currently selected model id (highlighted with aria-pressed). */
  selected: string;
  /** Applies (and, in onboarding, persists) the chosen model. */
  onSelect: (modelId: string) => void | Promise<unknown>;
  /** Fetches the live provider catalog through `provider_list_models`. */
  loadModels: () => Promise<ProviderModel[]>;
  disabled?: boolean;
  /** Tighter layout for the first-run onboarding card. */
  compact?: boolean;
}

/**
 * One-click OpenRouter free-model picks plus a live `:free` catalog loader.
 * Shared by ProviderOnboarding (signed-in OpenRouter) and Settings → AI.
 */
export function OpenRouterFreeModels({
  selected,
  onSelect,
  loadModels,
  disabled = false,
  compact = false,
}: OpenRouterFreeModelsProps) {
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
    if (loading || disabled) return;
    setLoading(true);
    setError('');
    try {
      const models = await loadModels();
      const seen = new Set(OPENROUTER_FREE_SUGGESTIONS.map((entry) => entry.id));
      const free = (Array.isArray(models) ? models : []).filter(
        (model) =>
          !!model &&
          typeof model.id === 'string' &&
          model.id.trim().length > 0 &&
          isOpenRouterFreeModel(model.id) &&
          !seen.has(model.id),
      );
      const unique = new Map<string, ProviderModel>();
      for (const model of free) unique.set(model.id, model);
      const list = Array.from(unique.values());
      setLive(list);
      if (list.length === 0) setError('No additional live :free models reported.');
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
      aria-label="OpenRouter free models"
    >
      <div className="openrouter-free__head">
        <span className="openrouter-free__title">Free models</span>
        <button
          type="button"
          className="openrouter-free__load"
          aria-label="Load live :free models"
          disabled={busy || loading}
          onClick={() => void loadLive()}
        >
          {loading ? 'Loading…' : 'Load live :free models'}
        </button>
      </div>
      <div className="openrouter-free__chips">
        {OPENROUTER_FREE_SUGGESTIONS.map((entry) => (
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

export default OpenRouterFreeModels;
