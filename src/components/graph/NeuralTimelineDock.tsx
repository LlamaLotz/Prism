/**
 * NeuralTimelineDock — bottom control dock for the Neural View point cloud.
 *
 * Houses:
 *  - Primary row: Links (back to Regular 3D), morphing layouts (Galaxy, Brain,
 *    Clusters, Lifelines), optional Clusters grouping toggle, Blocks, Glow,
 *    Palette selector, and Recompute.
 *  - Time & Navigation strip: Timeline Replay scrubber (Play/Pause, speed
 *    1x/2x/4x, date readout), clickable monthly activity SVG bar chart, and
 *    clickable folder trail selector/chips with Clear.
 *
 * Fits cleanly down to a 240px pane width via responsive wrapping and compact
 * controls without ever overflowing the canvas.
 */
import React from 'react';
import type { NeuralFolderEntry, NeuralPalette } from '../../services/neuralBinary';
import type {
  ClusterGroupBy,
  MonthlyActivityBin,
  NeuralLayoutMode,
} from './neuralLayouts';
import { NEURAL_PALETTE_OPTIONS } from './neuralShaders';

export type TimelineSpeed = 1 | 2 | 4;

export interface NeuralTimelineDockProps {
  layout: NeuralLayoutMode;
  onLayoutChange: (mode: NeuralLayoutMode) => void;
  clusterGroupBy: ClusterGroupBy;
  onClusterGroupByChange: (group: ClusterGroupBy) => void;
  hasTopics: boolean;
  includeBlocks: boolean;
  onToggleBlocks: () => void;
  neuralGlow: boolean;
  onToggleGlow: () => void;
  neuralPalette: NeuralPalette;
  onPaletteChange: (palette: NeuralPalette) => void;
  computing: boolean;
  onRecompute: () => void;
  onSwitchToLinks: () => void;
  // Timeline replay
  hasTimeline: boolean;
  timelinePlaying: boolean;
  onToggleTimelinePlay: () => void;
  timelineProgress: number;
  onScrubTimeline: (progress: number) => void;
  timelineSpeed: TimelineSpeed;
  onTimelineSpeedChange: (speed: TimelineSpeed) => void;
  timelineDateLabel: string;
  // Monthly activity filter
  monthlyBins: MonthlyActivityBin[];
  activeMonthKey: string | null;
  onSelectMonth: (bin: MonthlyActivityBin) => void;
  // Folder trails
  folders: NeuralFolderEntry[];
  activeFolderIdx: number | null;
  onSelectFolder: (folderIndex: number | null) => void;
}

const LAYOUT_BUTTONS: ReadonlyArray<{ mode: NeuralLayoutMode; label: string; title: string }> = [
  { mode: 'galaxy', label: 'Galaxy', title: 'Semantic UMAP galaxy layout' },
  { mode: 'brain', label: 'Brain', title: 'Cortical hemisphere layout' },
  { mode: 'clusters', label: 'Clusters', title: '3D folder/topic sphere clusters' },
  { mode: 'lifelines', label: 'Lifelines', title: 'Chronological calendar stream' },
] as const;

const SPEED_OPTIONS: readonly TimelineSpeed[] = [1, 2, 4] as const;
const MAX_INLINE_FOLDER_CHIPS = 5;

export const NeuralTimelineDock: React.FC<NeuralTimelineDockProps> = ({
  layout,
  onLayoutChange,
  clusterGroupBy,
  onClusterGroupByChange,
  hasTopics,
  includeBlocks,
  onToggleBlocks,
  neuralGlow,
  onToggleGlow,
  neuralPalette,
  onPaletteChange,
  computing,
  onRecompute,
  onSwitchToLinks,
  hasTimeline,
  timelinePlaying,
  onToggleTimelinePlay,
  timelineProgress,
  onScrubTimeline,
  timelineSpeed,
  onTimelineSpeedChange,
  timelineDateLabel,
  monthlyBins,
  activeMonthKey,
  onSelectMonth,
  folders,
  activeFolderIdx,
  onSelectFolder,
}) => {
  const maxBinCount = monthlyBins.reduce((acc, bin) => Math.max(acc, bin.count), 1);
  const showChips = folders.length > 0 && folders.length <= MAX_INLINE_FOLDER_CHIPS;
  const barWidth = monthlyBins.length > 0 ? Math.max(4, Math.min(12, Math.floor(110 / monthlyBins.length))) : 6;
  const chartGap = 2;
  const chartWidth = Math.max(24, monthlyBins.length * (barWidth + chartGap) - chartGap);
  const chartHeight = 20;

  return (
    <div
      className="neural-dock-shell pointer-events-none absolute bottom-3 left-1/2 z-20 flex w-fit max-w-[calc(100%-12px)] -translate-x-1/2 flex-col items-center gap-1.5"
      data-neural-dock-shell
    >
      {/* Secondary Time & Navigation Strip */}
      {(hasTimeline || folders.length > 0) && (
        <div
          className="neural-timeline-strip pointer-events-auto flex max-w-full flex-wrap items-center justify-center gap-x-2 gap-y-1 rounded-xl border border-slate-700/70 bg-slate-900/90 px-2 py-1 text-[11px] font-medium text-slate-300 shadow-lg backdrop-blur-sm"
          data-neural-timeline-strip
        >
          {hasTimeline && (
            <div className="flex max-w-full flex-wrap items-center justify-center gap-1.5">
              <button
                type="button"
                data-neural-timeline-play
                aria-pressed={timelinePlaying}
                aria-label={timelinePlaying ? 'Pause timeline replay' : 'Play timeline replay'}
                title={timelinePlaying ? 'Pause timeline' : 'Replay notes chronologically'}
                onClick={onToggleTimelinePlay}
                className={`rounded-md px-1.5 py-0.5 text-[11px] font-semibold transition-colors ${
                  timelinePlaying
                    ? 'bg-brand-500/25 text-brand-300'
                    : 'bg-slate-800/80 text-slate-200 hover:bg-slate-700/80'
                }`}
              >
                {timelinePlaying ? 'Pause' : 'Play'}
              </button>
              <input
                type="range"
                data-neural-timeline-scrubber
                aria-label="Timeline replay position"
                min={0}
                max={1000}
                step={1}
                value={Math.round(Math.max(0, Math.min(1, timelineProgress)) * 1000)}
                onChange={(e) => onScrubTimeline(Number(e.target.value) / 1000)}
                className="h-1.5 w-20 min-w-[56px] max-w-[140px] cursor-pointer accent-brand-400 sm:w-28"
              />
              <button
                type="button"
                data-neural-timeline-speed
                aria-label={`Timeline playback speed ${timelineSpeed}x`}
                title="Cycle timeline playback speed (1x, 2x, 4x)"
                onClick={() => {
                  const idx = SPEED_OPTIONS.indexOf(timelineSpeed);
                  const next = SPEED_OPTIONS[(idx + 1) % SPEED_OPTIONS.length];
                  onTimelineSpeedChange(next);
                }}
                className="rounded-md border border-slate-700/70 bg-slate-800/80 px-1.5 py-0.5 text-[10px] tabular-nums text-slate-200 transition-colors hover:bg-slate-700/80"
              >
                {timelineSpeed}x
              </button>
              <span
                data-neural-timeline-date
                className="min-w-[66px] text-center text-[10px] tabular-nums text-slate-400"
              >
                {timelineDateLabel}
              </span>
            </div>
          )}

          {monthlyBins.length > 0 && (
            <div className="flex items-center gap-1" data-neural-activity-wrapper>
              <svg
                data-neural-activity-chart
                width={chartWidth}
                height={chartHeight}
                viewBox={`0 0 ${chartWidth} ${chartHeight}`}
                className="max-w-[140px] overflow-visible"
                role="group"
                aria-label="Monthly note activity"
              >
                {monthlyBins.map((bin, idx) => {
                  const height = Math.max(3, Math.round((bin.count / maxBinCount) * (chartHeight - 2)));
                  const x = idx * (barWidth + chartGap);
                  const y = chartHeight - height;
                  const isSelected = activeMonthKey === bin.key;
                  return (
                    <rect
                      key={bin.key}
                      data-neural-month-bar={bin.key}
                      role="button"
                      tabIndex={0}
                      aria-label={`${bin.label}: ${bin.count} ${bin.count === 1 ? 'note' : 'notes'}`}
                      aria-pressed={isSelected}
                      x={x}
                      y={y}
                      width={barWidth}
                      height={height}
                      rx={1.5}
                      className={`cursor-pointer transition-colors ${
                        isSelected
                          ? 'fill-brand-400'
                          : activeMonthKey
                            ? 'fill-slate-600/70 hover:fill-slate-400'
                            : 'fill-slate-400/80 hover:fill-brand-300'
                      }`}
                      onClick={() => onSelectMonth(bin)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') {
                          e.preventDefault();
                          onSelectMonth(bin);
                        }
                      }}
                    >
                      <title>{`${bin.label}: ${bin.count}`}</title>
                    </rect>
                  );
                })}
              </svg>
            </div>
          )}

          {folders.length > 0 && (
            <div
              className="flex max-w-full flex-wrap items-center justify-center gap-1"
              data-neural-folder-trails
            >
              {showChips ? (
                folders.map((folder) => {
                  const isSelected = activeFolderIdx === folder.index;
                  const label = folder.name || folder.path || 'Root';
                  return (
                    <button
                      key={folder.index}
                      type="button"
                      data-neural-folder-chip={folder.index}
                      aria-pressed={isSelected}
                      title={`Show chronological trail for ${label}`}
                      onClick={() => onSelectFolder(isSelected ? null : folder.index)}
                      className={`max-w-[90px] truncate rounded-md px-1.5 py-0.5 text-[10px] transition-colors ${
                        isSelected
                          ? 'bg-brand-500/25 text-brand-300 ring-1 ring-brand-400/50'
                          : 'bg-slate-800/70 text-slate-300 hover:bg-slate-700/80 hover:text-slate-100'
                      }`}
                    >
                      {label}
                    </button>
                  );
                })
              ) : (
                <select
                  data-neural-folder-trail-select
                  aria-label="Folder trail"
                  value={activeFolderIdx === null ? '' : String(activeFolderIdx)}
                  onChange={(e) => {
                    const raw = e.target.value;
                    onSelectFolder(raw === '' ? null : Number(raw));
                  }}
                  className="max-w-[120px] rounded-md border border-slate-700/70 bg-slate-800/90 px-1.5 py-0.5 text-[10px] text-slate-200 focus:border-brand-400 focus:outline-none"
                >
                  <option value="">Folder trail…</option>
                  {folders.map((folder) => (
                    <option key={folder.index} value={String(folder.index)}>
                      {folder.name || folder.path || 'Root'} ({folder.count})
                    </option>
                  ))}
                </select>
              )}
              {activeFolderIdx !== null && (
                <button
                  type="button"
                  data-neural-trail-clear
                  onClick={() => onSelectFolder(null)}
                  className="rounded-md px-1.5 py-0.5 text-[10px] text-slate-400 transition-colors hover:bg-slate-800 hover:text-slate-100"
                  title="Clear active folder trail"
                >
                  Clear
                </button>
              )}
            </div>
          )}
        </div>
      )}

      {/* Primary Neural Dock */}
      <div
        className="neural-dock pointer-events-auto flex max-w-full flex-wrap items-center justify-center gap-1 rounded-2xl border border-slate-700/70 bg-slate-900/90 px-1.5 py-1 text-xs font-medium text-slate-300 shadow-xl backdrop-blur-sm"
        data-neural-dock
      >
        <button
          type="button"
          className="rounded-lg px-2 py-1 text-slate-300 transition-colors hover:bg-slate-800 hover:text-slate-100"
          title="Switch to the 3D link graph"
          onClick={onSwitchToLinks}
        >
          Links
        </button>

        {LAYOUT_BUTTONS.map(({ mode, label, title }) => {
          const isCurrent = layout === mode;
          return (
            <button
              key={mode}
              type="button"
              data-neural-layout-btn={mode}
              data-neural-dock-active={isCurrent ? mode : undefined}
              aria-pressed={isCurrent}
              title={title}
              onClick={() => onLayoutChange(mode)}
              className={`rounded-lg px-2 py-1 transition-colors ${
                isCurrent
                  ? 'bg-brand-500/20 text-brand-300'
                  : 'text-slate-300 hover:bg-slate-800 hover:text-slate-100'
              }`}
            >
              {label}
            </button>
          );
        })}

        {layout === 'clusters' && hasTopics && (
          <button
            type="button"
            data-neural-cluster-groupby
            title="Switch cluster grouping between Folders and Topics"
            onClick={() =>
              onClusterGroupByChange(clusterGroupBy === 'folder' ? 'topic' : 'folder')
            }
            className="rounded-lg border border-slate-700/70 bg-slate-800/80 px-2 py-0.5 text-[11px] text-slate-200 transition-colors hover:bg-slate-700/80"
          >
            {clusterGroupBy === 'folder' ? 'By Folder' : 'By Topic'}
          </button>
        )}

        <button
          type="button"
          aria-pressed={includeBlocks}
          data-neural-blocks-toggle
          className={`rounded-lg px-2 py-1 transition-colors ${
            includeBlocks
              ? 'bg-brand-500/20 text-brand-300'
              : 'text-slate-300 hover:bg-slate-800 hover:text-slate-100'
          }`}
          title="Show embedding block satellites"
          onClick={onToggleBlocks}
        >
          Blocks
        </button>

        <button
          type="button"
          aria-pressed={neuralGlow}
          data-neural-glow-toggle
          className={`rounded-lg px-2 py-1 transition-colors ${
            neuralGlow
              ? 'bg-brand-500/20 text-brand-300'
              : 'text-slate-300 hover:bg-slate-800 hover:text-slate-100'
          }`}
          title="Toggle HDR Neural Glow bloom preset"
          onClick={onToggleGlow}
        >
          Glow
        </button>

        <select
          data-neural-palette-select
          aria-label="Neural color palette"
          title="Choose Neural View color palette"
          value={neuralPalette}
          onChange={(e) => onPaletteChange(e.target.value as NeuralPalette)}
          className="rounded-lg border border-slate-700/70 bg-slate-800/90 px-1.5 py-1 text-[11px] text-slate-200 focus:border-brand-400 focus:outline-none"
        >
          {NEURAL_PALETTE_OPTIONS.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label}
            </option>
          ))}
        </select>

        <button
          type="button"
          disabled={computing}
          data-neural-recompute
          className="rounded-lg px-2 py-1 text-slate-300 transition-colors hover:bg-slate-800 hover:text-slate-100 disabled:cursor-not-allowed disabled:opacity-45"
          title="Recompute the embedding projection"
          onClick={onRecompute}
        >
          Recompute
        </button>
      </div>
    </div>
  );
};
