import type { ProviderModel } from '../types';
import { OPENROUTER_FREE_SUGGESTIONS } from '../services/apiProviders';
import { ProviderModelChips } from './ProviderModelChips';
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
  return (
    <ProviderModelChips
      groupLabel="OpenRouter free models"
      title="Free models"
      suggestions={OPENROUTER_FREE_SUGGESTIONS}
      selected={selected}
      onSelect={onSelect}
      loadModels={loadModels}
      filterLive={(model) => isOpenRouterFreeModel(model.id)}
      disabled={disabled}
      compact={compact}
    />
  );
}

export default OpenRouterFreeModels;
