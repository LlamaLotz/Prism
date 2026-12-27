import { FolderPicker } from './FolderPicker';
import React, { useEffect, useId, useMemo, useRef, useState, type ReactNode } from 'react';
import { X, File, FolderOpen, Trash2, Upload, Globe } from './icons';
import { tauriAPI, type OcrMode, type VideoVisualAnalysis, type WebCrawlScope } from '../types';
import {
  formatUrlSummary,
  hasDocumentOrImage,
  hasVideo,
  isValidHttpUrl,
  parseUrlInput,
} from '../utils/ingestDetection';
import './runtime.css';

export type IngestRequest =
  | {
      type: 'url';
      value: string;
      method: 'yt-dlp' | 'whisper';
      ocrMode: OcrMode;
      videoVisualAnalysis: VideoVisualAnalysis;
      webCrawlScope: WebCrawlScope;
      maxSublinks: number;
    }
  | {
      type: 'urls';
      urls: string[];
      method: 'yt-dlp' | 'whisper';
      ocrMode: OcrMode;
      videoVisualAnalysis: VideoVisualAnalysis;
      webCrawlScope: WebCrawlScope;
      maxSublinks: number;
    }
  | {
      type: 'files';
      files: string[];
      folders: string[];
      includeSubfolders: boolean;
      ocrMode: OcrMode;
      videoVisualAnalysis: VideoVisualAnalysis;
    };

const MAX_SUBLINKS = 15;

interface IngestModalProps {
  folders?: string[];
  initialFolder?: string;
  isOpen: boolean;
  onClose: () => void;
  onIngest: (request: IngestRequest, folder?: string) => void;
  /** Test seam: override the native single-file picker. */
  selectFile?: () => Promise<string | null>;
  /** Test seam: override the native multi-file picker. */
  selectFiles?: () => Promise<string[]>;
  /** Test seam: override the native folder picker. */
  selectIngestFolder?: () => Promise<string | null>;
  /** Show the subtle AI vision option when a vision-capable model is configured. */
  visionConfigured?: boolean;
}

const fileName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() || path;

const looksLikeFolderPath = (path: string) => {
  const trimmed = path.replace(/[\\/]+$/, '');
  if (!trimmed) return false;
  const base = trimmed.split(/[\\/]/).pop() || '';
  return !/\.[^./\\]+$/.test(base);
};

const OptionRow: React.FC<{ label: string; hint?: string; children: ReactNode }> = ({ label, hint, children }) => (
  <div className="ingest-option-row">
    <div className="ingest-option-label">
      <span>{label}</span>
      {hint && <small>{hint}</small>}
    </div>
    <div className="ingest-option-control">{children}</div>
  </div>
);

const ChoiceGroup: React.FC<{
  ariaLabel: string;
  children: ReactNode;
}> = ({ ariaLabel, children }) => (
  <div className="ingest-seg" role="group" aria-label={ariaLabel}>{children}</div>
);

const ChoiceButton: React.FC<{
  selected: boolean;
  onClick: () => void;
  children: ReactNode;
}> = ({ selected, onClick, children }) => (
  <button
    type="button"
    className="ingest-choice"
    aria-pressed={selected}
    onClick={onClick}
  >
    {children}
  </button>
);

export const IngestModal: React.FC<IngestModalProps> = ({
  folders = [],
  initialFolder = '',
  isOpen,
  onClose,
  onIngest,
  selectFile,
  selectFiles,
  selectIngestFolder,
  visionConfigured = false,
}) => {
  const [ingestType, setIngestType] = useState<'web' | 'files'>('web');
  const [webMode, setWebMode] = useState<'single' | 'multiple'>('single');
  const [fileMode, setFileMode] = useState<'single' | 'multiple'>('single');
  const [urlValue, setUrlValue] = useState('');
  const [urlsValue, setUrlsValue] = useState('');
  const [selectedFiles, setSelectedFiles] = useState<string[]>([]);
  const [selectedFolders, setSelectedFolders] = useState<string[]>([]);
  const [includeSubfolders, setIncludeSubfolders] = useState(true);
  const [ytMethod, setYtMethod] = useState<'yt-dlp' | 'whisper'>('yt-dlp');
  const [ocrMode, setOcrMode] = useState<OcrMode>('adaptive');
  const [videoVisualAnalysis, setVideoVisualAnalysis] = useState<VideoVisualAnalysis>('ocr');
  const [lastVisualMode, setLastVisualMode] = useState<Exclude<VideoVisualAnalysis, 'off'>>('ocr');
  const [webCrawlScope, setWebCrawlScope] = useState<WebCrawlScope>('single');
  const [dragOver, setDragOver] = useState(false);

  const [folder, setFolder] = useState(initialFolder);
  useEffect(() => { if (isOpen) setFolder(initialFolder); }, [isOpen, initialFolder]);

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
      const target = ingestType === 'web'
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

  // Native Tauri drag-and-drop carries real filesystem paths (including
  // folders). HTML5 drop below covers browsers/tests and webview file drops.
  useEffect(() => {
    if (!isOpen) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    const isFile = (path: string) => !looksLikeFolderPath(path);
    const addPaths = (paths: string[]) => {
      const files = paths.filter(isFile);
      const dirs = paths.filter((path) => !isFile(path));
      if (files.length) setSelectedFiles((current) => [...new Set([...current, ...files])]);
      if (dirs.length) setSelectedFolders((current) => [...new Set([...current, ...dirs])]);
    };
    (async () => {
      try {
        const { getCurrentWebview } = await import('@tauri-apps/api/webview');
        const stop = await getCurrentWebview().onDragDropEvent((event) => {
          if (cancelled) return;
          const payload = event.payload;
          if (payload.type === 'enter' || payload.type === 'over') {
            if (ingestType === 'files') setDragOver(true);
          } else if (payload.type === 'drop') {
            setDragOver(false);
            if (ingestType === 'files') addPaths(payload.paths ?? []);
          } else {
            setDragOver(false);
          }
        });
        if (cancelled) stop();
        else unlisten = stop;
      } catch {
        // Browser/test environment without the Tauri webview bridge.
      }
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen, ingestType]);

  if (!isOpen) return null;

  const singleUrl = urlValue.trim();
  const singleClassification = parseUrlInput(urlValue, { split: false });
  const multipleClassification = parseUrlInput(urlsValue);
  const activeWebClassification = webMode === 'single' ? singleClassification : multipleClassification;
  const singleValid = singleUrl.length > 0 && isValidHttpUrl(singleUrl);
  const webReady = webMode === 'single'
    ? singleValid
    : multipleClassification.urls.length > 0 && multipleClassification.invalid.length === 0;
  const hasYoutube = activeWebClassification.youtubeUrls.length > 0;
  const hasWebpages = activeWebClassification.webpageUrls.length > 0;

  const selectionCount = selectedFiles.length + selectedFolders.length;
  const showOcr = ingestType === 'files' && (selectedFolders.length > 0 || hasDocumentOrImage(selectedFiles));
  const showFileVideo = ingestType === 'files' && (selectedFolders.length > 0 || hasVideo(selectedFiles));
  const ready = ingestType === 'web' ? webReady : selectionCount > 0;
  const destination = folder || 'Vault root';

  const selectionSummary = ingestType === 'web'
    ? webMode === 'single'
      ? (singleValid ? (singleClassification.counts.youtube ? 'YouTube video' : 'Web page') : 'Web link')
      : (formatUrlSummary(multipleClassification) || 'Web links')
    : `${selectedFiles.length} file${selectedFiles.length === 1 ? '' : 's'} · ${selectedFolders.length} folder${selectedFolders.length === 1 ? '' : 's'}`;

  const focusFilesPanel = () => {
    document.getElementById(`${titleId}-panel-files`)?.focus();
  };

  const addPaths = (paths: string[]) => {
    if (!paths.length) return;
    const files = paths.filter((path) => !looksLikeFolderPath(path));
    const dirs = paths.filter((path) => looksLikeFolderPath(path));
    if (files.length) setSelectedFiles((current) => [...new Set([...current, ...files])]);
    if (dirs.length) setSelectedFolders((current) => [...new Set([...current, ...dirs])]);
  };

  const handleBrowseFiles = async () => {
    if (fileMode === 'single') {
      const picker = selectFile ?? tauriAPI.selectFile;
      const selected = await picker();
      if (selected) setSelectedFiles((current) => [...new Set([...current, selected])]);
      focusFilesPanel();
      return;
    }
    const selected = await (selectFiles ?? tauriAPI.selectFiles)();
    if (selected.length) {
      setSelectedFiles((current) => [...new Set([...current, ...selected])]);
    }
    focusFilesPanel();
  };

  const handleBrowseFolder = async () => {
    const selected = await (selectIngestFolder ?? tauriAPI.selectIngestFolder)();
    if (selected) {
      setSelectedFolders((current) =>
        current.includes(selected) ? current : [...current, selected],
      );
    }
    focusFilesPanel();
  };

  const handleDrop = (event: React.DragEvent) => {
    event.preventDefault();
    setDragOver(false);
    if (ingestType !== 'files') return;
    const paths: string[] = [];
    for (const file of Array.from(event.dataTransfer?.files ?? [])) {
      const extended = file as unknown as { path?: string; webkitRelativePath?: string; name: string };
      const path = extended.path || extended.webkitRelativePath || extended.name;
      if (path) paths.push(path);
    }
    if (!paths.length) {
      const uriList = event.dataTransfer?.getData('text/uri-list') ?? '';
      paths.push(...uriList.split(/\r?\n/).map((line) => line.trim()).filter(Boolean));
    }
    addPaths(paths);
    focusFilesPanel();
  };

  const handleStartIngest = () => {
    if (!ready) return;
    if (ingestType === 'web') {
      const classification = webMode === 'single'
        ? parseUrlInput(urlValue, { split: false })
        : parseUrlInput(urlsValue);
      const common = {
        method: ytMethod,
        ocrMode,
        videoVisualAnalysis,
        webCrawlScope,
        maxSublinks: MAX_SUBLINKS,
      };
      if (classification.urls.length > 1) {
        onIngest({ type: 'urls', urls: classification.urls, ...common }, folder);
      } else if (classification.urls.length === 1) {
        onIngest({ type: 'url', value: classification.urls[0], ...common }, folder);
      }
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
    setUrlsValue('');
    setSelectedFiles([]);
    setSelectedFolders([]);
    requestClose();
  };

  const selectVisualMode = (mode: Exclude<VideoVisualAnalysis, 'off'>) => {
    setLastVisualMode(mode);
    setVideoVisualAnalysis(mode);
  };

  const videoControls = (
    <>
      <ChoiceGroup ariaLabel="Video analysis">
        <ChoiceButton
          selected={videoVisualAnalysis !== 'off'}
          onClick={() => setVideoVisualAnalysis(videoVisualAnalysis === 'off' ? lastVisualMode : videoVisualAnalysis)}
        >
          Video &amp; audio
        </ChoiceButton>
        <ChoiceButton selected={videoVisualAnalysis === 'off'} onClick={() => setVideoVisualAnalysis('off')}>
          Audio only
        </ChoiceButton>
      </ChoiceGroup>
      {visionConfigured && videoVisualAnalysis !== 'off' && (
        <ChoiceGroup ariaLabel="Visual analysis mode">
          <ChoiceButton selected={videoVisualAnalysis === 'ocr'} onClick={() => selectVisualMode('ocr')}>
            OCR
          </ChoiceButton>
          <ChoiceButton selected={videoVisualAnalysis === 'vision'} onClick={() => selectVisualMode('vision')}>
            AI vision
          </ChoiceButton>
          <ChoiceButton selected={videoVisualAnalysis === 'ocr_and_vision'} onClick={() => selectVisualMode('ocr_and_vision')}>
            Vision + OCR
          </ChoiceButton>
        </ChoiceGroup>
      )}
    </>
  );

  const webPanel = (
    <div id={`${titleId}-panel-web`} role="tabpanel" aria-labelledby={`${titleId}-tab-web`} hidden={ingestType !== 'web'} className="ingest-panel">
      <div className="ingest-row-head">
        <span className="ingest-field-label">Source</span>
        <ChoiceGroup ariaLabel="Web input mode">
          <ChoiceButton selected={webMode === 'single'} onClick={() => setWebMode('single')}>Single</ChoiceButton>
          <ChoiceButton selected={webMode === 'multiple'} onClick={() => setWebMode('multiple')}>Multiple</ChoiceButton>
        </ChoiceGroup>
      </div>

      {webMode === 'single' ? (
        <div className="ingest-field">
          <label htmlFor={`${titleId}-url`} className="ingest-field-label">URL</label>
          <input
            ref={urlInputRef}
            id={`${titleId}-url`}
            type="text"
            value={urlValue}
            onChange={(event) => setUrlValue(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
                event.preventDefault();
                if (singleValid) handleStartIngest();
              }
            }}
            placeholder="https://www.youtube.com/watch?v=..."
            aria-invalid={!!singleUrl && !singleValid}
            className="ingest-url-input"
          />
          {singleUrl && !singleValid && <p role="alert" className="ingest-error">Enter a full http(s) URL.</p>}
          <p className="ingest-field-hint">
            Paste a web page or YouTube link — YouTube videos extract captions, audio and on-screen visuals.
          </p>
        </div>
      ) : (
        <div className="ingest-field">
          <label htmlFor={`${titleId}-urls`} className="ingest-field-label">URLs</label>
          <textarea
            id={`${titleId}-urls`}
            rows={4}
            value={urlsValue}
            onChange={(event) => setUrlsValue(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && (event.ctrlKey || event.metaKey) && !event.nativeEvent.isComposing) {
                event.preventDefault();
                if (webReady) handleStartIngest();
              }
            }}
            placeholder="One link per line, or comma-separated"
            aria-invalid={multipleClassification.invalid.length > 0}
            className="ingest-url-textarea"
          />
          <div className="ingest-detection-line" aria-live="polite">
            <span className="ingest-detection">{formatUrlSummary(multipleClassification) || 'No links detected'}</span>
            {multipleClassification.invalid.length > 0 && (
              <span role="alert" className="ingest-error">
                {multipleClassification.invalid.length} invalid link{multipleClassification.invalid.length === 1 ? '' : 's'} — enter full http(s) URLs.
              </span>
            )}
          </div>
          <p className="ingest-field-hint">
            Paste one link per line — YouTube videos extract captions, audio and on-screen visuals.
          </p>
        </div>
      )}

      {(hasYoutube || hasWebpages) && (
        <div className="ingest-options">
          {hasYoutube && (
            <>
              <OptionRow label="YouTube transcript">
                <ChoiceGroup ariaLabel="YouTube transcript">
                  <ChoiceButton selected={ytMethod === 'yt-dlp'} onClick={() => setYtMethod('yt-dlp')}>Captions</ChoiceButton>
                  <ChoiceButton selected={ytMethod === 'whisper'} onClick={() => setYtMethod('whisper')}>Whisper</ChoiceButton>
                </ChoiceGroup>
              </OptionRow>
              <OptionRow label="Video analysis">
                {videoControls}
              </OptionRow>
              <p className="ingest-youtube-hint">
                Video &amp; audio analyzes frames alongside speech — via local OCR, contextual AI vision, or Vision + OCR when a vision model is configured. Audio only keeps transcript/speech only.
              </p>
            </>
          )}
          {hasWebpages && (
            <OptionRow label="Web pages">
              <ChoiceGroup ariaLabel="Web pages">
                <ChoiceButton selected={webCrawlScope === 'single'} onClick={() => setWebCrawlScope('single')}>This page</ChoiceButton>
                <ChoiceButton selected={webCrawlScope === 'sublinks'} onClick={() => setWebCrawlScope('sublinks')}>+ Sub-links</ChoiceButton>
              </ChoiceGroup>
            </OptionRow>
          )}
        </div>
      )}
    </div>
  );

  const filesPanel = (
    <div
      id={`${titleId}-panel-files`}
      role="tabpanel"
      aria-labelledby={`${titleId}-tab-files`}
      hidden={ingestType !== 'files'}
      tabIndex={-1}
      className="ingest-panel ingest-panel--files"
    >
      <div className="ingest-row-head">
        <span className="ingest-field-label">Source</span>
        <ChoiceGroup ariaLabel="File selection mode">
          <ChoiceButton selected={fileMode === 'single'} onClick={() => setFileMode('single')}>Single</ChoiceButton>
          <ChoiceButton selected={fileMode === 'multiple'} onClick={() => setFileMode('multiple')}>Multiple</ChoiceButton>
        </ChoiceGroup>
      </div>

      <div
        className={`ingest-dropzone-wrap${dragOver ? ' is-dragging' : ''}`}
        onDragEnter={(event) => { event.preventDefault(); setDragOver(true); }}
        onDragOver={(event) => { event.preventDefault(); setDragOver(true); }}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragOver(false);
        }}
        onDrop={handleDrop}
      >
        <button type="button" className="ingest-dropzone" onClick={() => void handleBrowseFiles()} data-ingest-dropzone>
          <Upload className="ingest-dropzone-icon" size={20} aria-hidden="true" />
          <span className="ingest-dropzone-title">{fileMode === 'single' ? 'Choose a file' : 'Choose files'}</span>
          <span className="ingest-dropzone-hint">or drag and drop files and folders here</span>
        </button>
        <button type="button" className="ingest-link" onClick={() => void handleBrowseFolder()}>
          or select a folder
        </button>
      </div>

      {selectionCount > 0 && (
        <div className="ingest-selected-list" aria-label="Selected sources">
          {selectedFolders.map((path) => (
            <div key={`folder:${path}`} className="ingest-selected-row">
              <FolderOpen className="ingest-selected-icon" size={15} aria-hidden="true" />
              <span className="ingest-selected-name" title={path}>
                {fileName(path)}
              </span>
              <span className="ingest-selected-kind">Folder</span>
              <button
                type="button"
                className="ingest-selected-remove"
                aria-label={`Remove folder ${path}`}
                onClick={() => setSelectedFolders((current) => current.filter((item) => item !== path))}
              >
                <Trash2 size={14} aria-hidden="true" />
              </button>
            </div>
          ))}
          {selectedFiles.map((path) => (
            <div key={`file:${path}`} className="ingest-selected-row">
              <File className="ingest-selected-icon" size={15} aria-hidden="true" />
              <span className="ingest-selected-name" title={path}>{fileName(path)}</span>
              <button
                type="button"
                className="ingest-selected-remove"
                aria-label={`Remove file ${path}`}
                onClick={() => setSelectedFiles((current) => current.filter((item) => item !== path))}
              >
                <Trash2 size={14} aria-hidden="true" />
              </button>
            </div>
          ))}
        </div>
      )}

      {selectedFolders.length > 0 && (
        <label className="ingest-checkbox">
          <input
            type="checkbox"
            checked={includeSubfolders}
            onChange={(event) => setIncludeSubfolders(event.target.checked)}
          />
          Include files in subfolders
        </label>
      )}

      {(showOcr || showFileVideo) && (
        <div className="ingest-options">
          {showOcr && (
            <OptionRow label="OCR">
              <ChoiceGroup ariaLabel="OCR">
                <ChoiceButton selected={ocrMode === 'adaptive'} onClick={() => setOcrMode('adaptive')}>Adaptive</ChoiceButton>
                <ChoiceButton selected={ocrMode === 'on'} onClick={() => setOcrMode('on')}>On</ChoiceButton>
                <ChoiceButton selected={ocrMode === 'off'} onClick={() => setOcrMode('off')}>Off</ChoiceButton>
              </ChoiceGroup>
            </OptionRow>
          )}
          {showFileVideo && (
            <OptionRow label="Video analysis">
              {videoControls}
            </OptionRow>
          )}
        </div>
      )}
    </div>
  );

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
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          requestClose();
          return;
        }
        if (event.defaultPrevented) return;
        if (ingestType === 'files' && event.key === 'Enter' && !event.ctrlKey && !event.metaKey && !event.nativeEvent.isComposing) {
          const target = event.target as HTMLElement | null;
          if (target?.closest('button, select, input, textarea, a, summary, [role="combobox"], [role="option"]')) return;
          if (ready) {
            event.preventDefault();
            handleStartIngest();
          }
        }
      }}
      onMouseDown={(event) => {
        if (event.button === 0 && event.target === event.currentTarget) requestClose();
      }}
    >
      <p id={descriptionId} className="sr-only">
        Import content from web links, local files, or folders.
      </p>
      <div className="dialog-panel ingest-modal w-full max-w-xl max-h-[calc(100dvh-2rem)] bg-[var(--color-base)] border border-[var(--color-border)] rounded-xl shadow-2xl flex flex-col">
        <div className="ingest-modal-header flex items-center justify-between gap-3 px-6 h-14 border-b border-[var(--color-border)] shrink-0">
          <h2 id={titleId} className="text-[15px] font-semibold text-[var(--color-text-hi)] flex items-center gap-2">
            <Upload size={16} aria-hidden="true" />
            <span>Import content</span>
          </h2>
          <button
            type="button"
            onClick={requestClose}
            className="ingest-icon-button"
            aria-label="Close import dialog"
          >
            <X className="w-4 h-4" aria-hidden="true" />
          </button>
        </div>

        <div className="ingest-modal-body flex-1 min-h-0 overflow-y-auto overscroll-contain px-6 py-5 space-y-4">
          <div
            role="tablist"
            aria-label="Import source"
            className="ingest-tabs"
            onKeyDown={(event) => {
              if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
              event.preventDefault();
              const next = ingestType === 'web' ? 'files' : 'web';
              setIngestType(next);
              requestAnimationFrame(() => document.getElementById(`${titleId}-tab-${next}`)?.focus());
            }}
          >
            <button
              type="button"
              role="tab"
              id={`${titleId}-tab-web`}
              aria-selected={ingestType === 'web'}
              aria-controls={`${titleId}-panel-web`}
              tabIndex={ingestType === 'web' ? 0 : -1}
              onClick={() => setIngestType('web')}
              className="ingest-tab"
            >
              <Globe size={15} aria-hidden="true" />
              <span>Web</span>
            </button>
            <button
              type="button"
              role="tab"
              id={`${titleId}-tab-files`}
              aria-selected={ingestType === 'files'}
              aria-controls={`${titleId}-panel-files`}
              tabIndex={ingestType === 'files' ? 0 : -1}
              onClick={() => setIngestType('files')}
              className="ingest-tab"
            >
              <FolderOpen size={15} aria-hidden="true" />
              <span>Files</span>
            </button>
          </div>

          {webPanel}
          {filesPanel}

          <div className="ingest-destination">
            <FolderPicker folders={folders} value={folder} onChange={setFolder} />
          </div>
        </div>

        <div className="ingest-modal-footer px-6 py-4 border-t border-[var(--color-border)] bg-[var(--color-surface)]/30 flex flex-wrap items-center justify-between gap-3 shrink-0">
          <p className="min-w-0 flex-1 text-xs text-[var(--color-text-muted)] truncate" title={`${selectionSummary} → ${destination}`}>
            <span>{selectionSummary}</span>
            <span aria-hidden="true"> → </span>
            <span>{destination}</span>
          </p>
          <div className="flex flex-wrap justify-end items-center gap-2">
            <button type="button" onClick={requestClose} className="ingest-button ingest-button--ghost">
              Cancel
            </button>
            <button type="button" onClick={handleStartIngest} disabled={!ready} className="ingest-button ingest-button--primary">
              Review import
              <kbd aria-hidden="true" className="ingest-keycap">↵</kbd>
            </button>
          </div>
        </div>
      </div>
    </dialog>
  );
};
