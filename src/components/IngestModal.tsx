import { FolderPicker } from './FolderPicker';
import React, { useEffect, useId, useRef, useState } from 'react';
import { X, File, FolderOpen, Play, AlertCircle, Trash2 } from './icons';
import { tauriAPI, type OcrMode, type VideoVisualAnalysis } from '../types';
import './runtime.css';

export type IngestRequest =
  | {
      type: 'url';
      value: string;
      method: 'yt-dlp' | 'whisper';
      ocrMode: OcrMode;
      videoVisualAnalysis: VideoVisualAnalysis;
    }
  | {
      type: 'files';
      files: string[];
      folders: string[];
      includeSubfolders: boolean;
      ocrMode: OcrMode;
      videoVisualAnalysis: VideoVisualAnalysis;
    };

const OCR_MODES: { value: OcrMode; label: string }[] = [
  { value: 'adaptive', label: 'Adaptive — Fast (OCR scanned pages & images only)' },
  { value: 'on', label: 'On — Full OCR' },
  { value: 'off', label: 'Off — Text layer only' },
];

const VIDEO_VISUAL_MODES: { value: VideoVisualAnalysis; label: string }[] = [
  { value: 'off', label: 'Off (Audio only)' },
  { value: 'ocr', label: 'On-Screen OCR (Recommended — Fast Local Slides & Code)' },
  { value: 'ocr_and_vision', label: 'OCR + Vision AI (Slides, Diagrams & Visual Scenes)' },
];

interface IngestModalProps {
  folders?: string[];
  initialFolder?: string;
  isOpen: boolean;
  onClose: () => void;
  onIngest: (request: IngestRequest, folder?: string) => void;
  /** Test seam: override the native multi-file picker. */
  selectFiles?: () => Promise<string[]>;
  /** Test seam: override the native folder picker. */
  selectIngestFolder?: () => Promise<string | null>;
}

const fileName = (path: string) => path.split(/[\\/]/).pop() || path;

export const IngestModal: React.FC<IngestModalProps> = ({
  folders = [], initialFolder = '', isOpen,
  onClose,
  onIngest,
  selectFiles,
  selectIngestFolder,
}) => {
  const [ingestType, setIngestType] = useState<'url' | 'files'>('url');
  const [urlValue, setUrlValue] = useState('');
  const [selectedFiles, setSelectedFiles] = useState<string[]>([]);
  const [selectedFolders, setSelectedFolders] = useState<string[]>([]);
  const [includeSubfolders, setIncludeSubfolders] = useState(true);
  const [ytMethod, setYtMethod] = useState<'yt-dlp' | 'whisper'>('yt-dlp');
  const [ocrMode, setOcrMode] = useState<OcrMode>('adaptive');
  const [videoVisualAnalysis, setVideoVisualAnalysis] = useState<VideoVisualAnalysis>('ocr');

  const [folder,setFolder]=useState(initialFolder);
  useEffect(()=>{if(isOpen)setFolder(initialFolder);},[isOpen,initialFolder]);

  const [closing, setClosing] = useState(false);
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const urlInputRef = useRef<HTMLInputElement | null>(null);
  const closeTimerRef = useRef<number | null>(null);
  const closingRef = useRef(false);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const titleId = useId();
  const descriptionId = useId();

  const requestClose = () => {
    if (closingRef.current) return;
    closingRef.current = true;
    setClosing(true);
    closeTimerRef.current = window.setTimeout(() => {
      closingRef.current = false;
      setClosing(false);
      onClose();
    }, 120);
  };

  useEffect(() => {
    if (!isOpen) return;
    const dialog = dialogRef.current;
    if (!dialog) return;
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (!dialog.open) dialog.showModal();
    const focusTimer = window.setTimeout(() => {
      const target = ingestType === 'url'
        ? urlInputRef.current
        : document.getElementById(`${titleId}-tab-files`);
      target?.focus();
    }, 30);
    return () => {
      window.clearTimeout(focusTimer);
      if (dialog.isConnected && dialog.open) dialog.close();
      if (previousFocusRef.current?.isConnected) previousFocusRef.current.focus();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen]);

  useEffect(() => () => {
    if (closeTimerRef.current) window.clearTimeout(closeTimerRef.current);
  }, []);

  if (!isOpen) return null;

  const handleBrowseFiles = async () => {
    const selected = await (selectFiles ?? tauriAPI.selectFiles)();
    if (selected.length) {
      setSelectedFiles((current) => [...new Set([...current, ...selected])]);
    }
  };

  const handleBrowseFolder = async () => {
    const selected = await (selectIngestFolder ?? tauriAPI.selectIngestFolder)();
    if (selected) {
      setSelectedFolders((current) =>
        current.includes(selected) ? current : [...current, selected],
      );
    }
  };

  const trimmedUrl = urlValue.trim();
  const validUrl = /^https?:\/\//i.test(trimmedUrl);
  const selectionCount = selectedFiles.length + selectedFolders.length;
  const ready = ingestType === 'url' ? validUrl : selectionCount > 0;
  const destination = folder || 'Vault root';
  const selectionSummary = ingestType === 'url'
    ? 'Web link'
    : `${selectedFiles.length} file${selectedFiles.length === 1 ? '' : 's'} · ${selectedFolders.length} folder${selectedFolders.length === 1 ? '' : 's'}`;

  const handleStartIngest = async () => {
    if (!ready) return;
    if (ingestType === 'url') {
      onIngest(
        { type: 'url', value: trimmedUrl, method: ytMethod, ocrMode, videoVisualAnalysis },
        folder,
      );
    } else {
      onIngest(
        {
          type: 'files',
          files: selectedFiles,
          folders: selectedFolders,
          includeSubfolders,
          ocrMode,
          videoVisualAnalysis,
        },
        folder,
      );
    }
    setUrlValue('');
    setSelectedFiles([]);
    setSelectedFolders([]);
    requestClose();
  };

  return (
    <dialog
      ref={dialogRef}
      className="dialog-root backdrop-blur-sm"
      aria-modal="true"
      aria-labelledby={titleId}
      aria-describedby={descriptionId}
      data-closing={closing}
      onCancel={(event) => {
        event.preventDefault();
        requestClose();
      }}
      onMouseDown={(event) => {
        if (event.button === 0 && event.target === event.currentTarget) requestClose();
      }}
    >
      <p id={descriptionId} className="sr-only">
        Import content from a web link, multiple local files, or a folder and its supported
        subfolder files.
      </p>
      <div className="dialog-panel ingest-modal w-full max-w-2xl max-h-[calc(100dvh-2rem)] bg-[var(--color-base)] border border-[var(--color-border)] rounded-xl shadow-2xl flex flex-col">
        {/* Header */}
        <div className="flex items-center justify-between gap-3 px-6 py-4 border-b border-[var(--color-border)] shrink-0">
          <h2 id={titleId} className="text-[15px] font-bold text-[var(--color-text-hi)] flex items-center gap-2">
            <Play className="w-4.5 h-4.5 text-[var(--ingest-active)] fill-current" filled /> Import content
          </h2>
          <button
            type="button"
            onClick={requestClose}
            className="text-[var(--color-text-muted)] hover:text-[var(--color-text-hi)] hover:bg-[var(--color-surface)] p-1.5 rounded-lg transition-colors"
            aria-label="Close import dialog"
          >
            <X className="w-5 h-5" />
          </button>
        </div>

        {/* Content */}
        <div className="ingest-modal-body flex-1 min-h-0 overflow-y-auto overscroll-contain p-6 space-y-5">
          {/* Tab Selection */}
          <div role="tablist" aria-label="Import source" className="flex bg-[var(--color-surface)] border border-[var(--color-border)] rounded-lg p-1 shrink-0" onKeyDown={(event) => { if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return; event.preventDefault(); const next = ingestType === 'url' ? 'files' : 'url'; setIngestType(next); requestAnimationFrame(() => document.getElementById(`${titleId}-tab-${next}`)?.focus()); }}>
            <button
              type="button"
              role="tab"
              id={`${titleId}-tab-url`}
              aria-selected={ingestType === 'url'}
              aria-controls={`${titleId}-panel-url`}
              tabIndex={ingestType === 'url' ? 0 : -1}
              onClick={() => setIngestType('url')}
              className={`ingest-choice flex-1 min-w-0 flex items-center justify-center gap-1.5 py-2 text-xs font-semibold rounded-md transition-all ${
                ingestType === 'url'
                  ? 'bg-[var(--color-surface)] text-[var(--ingest-active)] shadow-sm'
                  : 'text-[var(--color-text-muted)] hover:text-[var(--color-text-hi)]'
              }`}
            >
              <Play className="w-4 h-4 text-rose-500 fill-current" filled={ingestType === 'url'} /> YouTube / Web Link
            </button>
            <button
              type="button"
              role="tab"
              id={`${titleId}-tab-files`}
              aria-selected={ingestType === 'files'}
              aria-controls={`${titleId}-panel-files`}
              tabIndex={ingestType === 'files' ? 0 : -1}
              onClick={() => setIngestType('files')}
              className={`ingest-choice flex-1 min-w-0 flex items-center justify-center gap-1.5 py-2 text-xs font-semibold rounded-md transition-all ${
                ingestType === 'files'
                  ? 'bg-[var(--color-surface)] text-[var(--ingest-active)] shadow-sm'
                  : 'text-[var(--color-text-muted)] hover:text-[var(--color-text-hi)]'
              }`}
            >
              <File className="w-4 h-4 text-emerald-400" filled={ingestType === 'files'} /> Files / Folder
            </button>
          </div>

          <div id={`${titleId}-panel-url`} role="tabpanel" aria-labelledby={`${titleId}-tab-url`} hidden={ingestType !== 'url'} className="space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <label htmlFor={`${titleId}-url`} className="text-xs font-medium text-[var(--color-text-muted)]">YouTube URL</label>
                <div role="group" aria-label="Transcript source" className="flex bg-[var(--color-surface)] border border-[var(--color-border)] rounded-lg p-1 gap-1">
                  <button
                    onClick={() => setYtMethod('yt-dlp')}
                    aria-pressed={ytMethod === 'yt-dlp'}
                    className={`ingest-choice px-2 py-1 text-xs font-bold rounded transition-all ${
                      ytMethod === 'yt-dlp'
                        ? 'bg-[var(--color-surface)] text-[var(--ingest-active)]'
                        : 'text-[var(--color-text-muted)] hover:text-[var(--color-text-hi)]'
                    }`}
                  >
                    Captions
                  </button>
                  <button
                    onClick={() => setYtMethod('whisper')}
                    aria-pressed={ytMethod === 'whisper'}
                    className={`ingest-choice px-2 py-1 text-xs font-bold rounded transition-all ${
                      ytMethod === 'whisper'
                        ? 'bg-[var(--color-surface)] text-[var(--ingest-active)]'
                        : 'text-[var(--color-text-muted)] hover:text-[var(--color-text-hi)]'
                    }`}
                  >
                    Whisper
                  </button>
                </div>
              </div>
              <input
                ref={urlInputRef}
                id={`${titleId}-url`}
                type="text"
                aria-label="YouTube URL"
                value={urlValue}
                onChange={(e) => setUrlValue(e.target.value)}
                placeholder="https://www.youtube.com/watch?v=..."
                className="w-full bg-[var(--color-surface)] border border-[var(--color-border)] focus:border-brand-500 rounded-lg px-3 py-2 text-xs text-[var(--color-text-hi)] focus:outline-none"
              />
              {trimmedUrl && !validUrl && <p role="alert" className="text-xs text-rose-400">Enter a full http(s) URL.</p>}
              {!trimmedUrl && <p className="text-xs text-[var(--color-text-muted)]">Paste a link to enable the review step.</p>}
          </div>

          <div id={`${titleId}-panel-files`} role="tabpanel" aria-labelledby={`${titleId}-tab-files`} hidden={ingestType !== 'files'} className="space-y-4">
              <div>
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="text-xs font-medium text-slate-400">
                    Local files and folders
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={() => void handleBrowseFiles()}
                      className="bg-slate-800 hover:bg-slate-700 text-slate-200 text-xs font-semibold px-3 py-2 rounded-lg transition-colors border border-slate-700 shrink-0 flex items-center gap-1.5"
                    >
                      <File className="w-3.5 h-3.5" /> Add files
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleBrowseFolder()}
                      className="bg-slate-800 hover:bg-slate-700 text-slate-200 text-xs font-semibold px-3 py-2 rounded-lg transition-colors border border-slate-700 shrink-0 flex items-center gap-1.5"
                    >
                      <FolderOpen className="w-3.5 h-3.5" /> Add folder
                    </button>
                  </div>
                </div>
                <p className="text-xs text-slate-500 mt-1.5">
                  Supports PDFs, Office files, media, images, HTML, Markdown and text. Folder
                  ingestion mirrors the source subfolders under your chosen vault folder.
                </p>
              </div>

              {(selectedFiles.length > 0 || selectedFolders.length > 0) && (
                <div className="max-h-44 overflow-y-auto rounded-lg border border-slate-800 bg-slate-950 divide-y divide-slate-900">
                  {selectedFolders.map((path) => (
                    <div
                      key={`folder:${path}`}
                      className="flex items-center gap-2 px-3 py-2 text-xs"
                    >
                      <FolderOpen className="w-3.5 h-3.5 text-[var(--ingest-active)] shrink-0" />
                      <span className="min-w-0 flex-1 truncate text-slate-200" title={path}>
                        {fileName(path)}
                        <span className="text-slate-500"> — folder</span>
                      </span>
                      <button
                        type="button"
                        aria-label={`Remove folder ${path}`}
                        className="text-slate-500 hover:text-rose-400"
                        onClick={() =>
                          setSelectedFolders((current) =>
                            current.filter((item) => item !== path),
                          )
                        }
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  ))}
                  {selectedFiles.map((path) => (
                    <div
                      key={`file:${path}`}
                      className="flex items-center gap-2 px-3 py-2 text-xs"
                    >
                      <File className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
                      <span className="min-w-0 flex-1 truncate text-slate-200" title={path}>
                        {fileName(path)}
                      </span>
                      <button
                        type="button"
                        aria-label={`Remove file ${path}`}
                        className="text-slate-500 hover:text-rose-400"
                        onClick={() =>
                          setSelectedFiles((current) => current.filter((item) => item !== path))
                        }
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  ))}
                </div>
              )}

              {selectedFolders.length > 0 && (
                <label className="flex items-center gap-2 text-xs text-slate-400">
                  <input
                    type="checkbox"
                    checked={includeSubfolders}
                    onChange={(event) => setIncludeSubfolders(event.target.checked)}
                  />
                  Include files in subfolders
                </label>
              )}

          </div>

          {/* Content analysis: fast OCR + video visual analysis selectors */}
          <fieldset className="ingest-analysis">
            <legend>Analysis options</legend>
            <div className="ingest-analysis-grid">
              <label className="ingest-select-field" htmlFor={`${titleId}-ocr`}>
                <span className="ingest-select-label">OCR mode</span>
                <select
                  id={`${titleId}-ocr`}
                  aria-label="OCR parsing mode"
                  className="ingest-select"
                  value={ocrMode}
                  onChange={(event) => setOcrMode(event.target.value as OcrMode)}
                >
                  {OCR_MODES.map((mode) => (
                    <option key={mode.value} value={mode.value}>{mode.label}</option>
                  ))}
                </select>
                <small>Scanned pages and image-only files always use the fast local OCR runtime.</small>
              </label>
              <label className="ingest-select-field" htmlFor={`${titleId}-video`}>
                <span className="ingest-select-label">Video visual analysis</span>
                <select
                  id={`${titleId}-video`}
                  aria-label="Video visual analysis"
                  className="ingest-select"
                  value={videoVisualAnalysis}
                  onChange={(event) => setVideoVisualAnalysis(event.target.value as VideoVisualAnalysis)}
                >
                  {VIDEO_VISUAL_MODES.map((mode) => (
                    <option key={mode.value} value={mode.value}>{mode.label}</option>
                  ))}
                </select>
                <small>Applies to video files and YouTube links. Vision AI falls back to on-screen OCR with a warning when no vision model is available.</small>
              </label>
            </div>
          </fieldset>

          <FolderPicker folders={folders} value={folder} onChange={setFolder}/>
          <div className="p-3 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-xl flex gap-2.5">
            <AlertCircle className="w-4 h-4 text-[var(--ingest-active)] shrink-0 mt-0.5" />
            <div className="text-[11px] text-[var(--color-text-muted)] leading-relaxed">
              <span className="font-semibold text-[var(--color-text-hi)] block mb-0.5 text-[11px]">
                REVIEW BEFORE PUBLISHING
              </span>
              Every file is extracted into its own reviewable import. No notes are written
              until you confirm them. Intermediate metadata stays in the isolated{' '}
              <code className="bg-[var(--color-panel)] text-brand-300 px-1 py-0.2 rounded font-mono">
                raw_service_files
              </code>{' '}
              directory.
            </div>
          </div>
        </div>

        {/* Footer */}
        <div className="ingest-modal-footer px-6 py-4 border-t border-[var(--color-border)] bg-[var(--color-surface)]/30 flex flex-wrap items-center justify-between gap-3 shrink-0">
          <p className="min-w-0 flex-1 text-xs text-[var(--color-text-muted)] truncate" title={`${selectionSummary} → ${destination}`}>{selectionSummary} <span className="text-[var(--color-text-muted)]">→</span> {destination}</p>
          <div className="flex flex-wrap justify-end gap-3">
          <button
            type="button"
            onClick={requestClose}
            className="px-4 py-2 text-xs font-semibold text-[var(--color-text-body)] hover:text-[var(--color-text-hi)] hover:bg-[var(--color-surface)] rounded-lg transition-colors"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={handleStartIngest}
            disabled={!ready}
            className="px-4 py-2 bg-gradient-to-r from-brand-500 to-brand-600 hover:from-brand-400 hover:to-brand-500 text-[color:var(--color-brand-600-contrast)] text-xs font-bold rounded-lg flex items-center gap-1.5 shadow-md shadow-brand-500/10 hover:shadow-brand-500/20 transition-all border border-brand-400/20 disabled:opacity-45 disabled:cursor-not-allowed"
          >
            <Play className="w-3.5 h-3.5 fill-current" filled /> Review import
          </button>
          </div>
        </div>
      </div>
    </dialog>
  );
};
