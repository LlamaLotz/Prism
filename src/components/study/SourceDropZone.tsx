import { useRef, useState, type DragEvent } from 'react';
import { Upload } from '../icons';
import { sourceDrag, useSourceDrag } from '../../services/sourceDrag';

const SOURCE_MIME = 'application/x-prism-note-paths';

function readDroppedPaths(dataTransfer: DataTransfer | null): string[] {
  if (!dataTransfer) return [];
  const custom = dataTransfer.getData(SOURCE_MIME);
  if (custom) {
    try {
      const parsed = JSON.parse(custom);
      if (Array.isArray(parsed)) {
        return parsed.filter((item): item is string => typeof item === 'string' && item.trim().length > 0);
      }
    } catch {
      // Fall through to text/plain for plain-text drops.
    }
  }
  const text = dataTransfer.getData('text/plain');
  return text ? text.split(/\r?\n/).map(line => line.trim()).filter(Boolean) : [];
}

function acceptsNoteDrag(event: DragEvent): boolean {
  const types = Array.from(event.dataTransfer?.types ?? []);
  if (!types.length) return true;
  return types.some(type => {
    const lower = type.toLowerCase();
    return lower === SOURCE_MIME || lower === 'text/plain';
  });
}

/**
 * Highlighted drop zone in the Sources panel. Accepts the custom
 * `application/x-prism-note-paths` payload from Sidebar drags as well as the
 * sidebar's pointer-drag fallback (tracked in the shared sourceDrag store).
 */
export function SourceDropZone({
  onAddSources,
  disabled = false,
  compact = false,
}: {
  onAddSources: (paths: string[]) => void;
  disabled?: boolean;
  /** Single-line density for the compact Vault Sidebar notebook section. */
  compact?: boolean;
}) {
  const drag = useSourceDrag();
  const [nativeOver, setNativeOver] = useState(false);
  const enterDepth = useRef(0);
  const dragging = !disabled && (drag.active || nativeOver);
  const over = !disabled && (nativeOver || drag.overDropZone);

  return (
    <div
      className={`study-source-dropzone${compact ? ' study-source-dropzone--compact' : ''}`}
      data-source-drop-zone=""
      data-compact={compact ? 'true' : undefined}
      data-dragging={dragging ? 'true' : undefined}
      data-over={over ? 'true' : undefined}
      role="region"
      aria-label="Add sources by dropping notes"
      onDragEnter={(event) => {
        if (disabled || !acceptsNoteDrag(event)) return;
        event.preventDefault();
        enterDepth.current += 1;
        setNativeOver(true);
      }}
      onDragOver={(event) => {
        if (disabled || !acceptsNoteDrag(event)) return;
        event.preventDefault();
        if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
        if (!nativeOver) setNativeOver(true);
      }}
      onDragLeave={(event) => {
        if (disabled) return;
        enterDepth.current = Math.max(0, enterDepth.current - 1);
        if (enterDepth.current === 0) setNativeOver(false);
      }}
      onDrop={(event) => {
        if (disabled) return;
        const paths = readDroppedPaths(event.dataTransfer);
        if (!paths.length && !acceptsNoteDrag(event)) return;
        event.preventDefault();
        enterDepth.current = 0;
        setNativeOver(false);
        sourceDrag.end();
        if (paths.length) onAddSources(paths);
      }}
    >
      <span className="study-source-dropzone__icon" aria-hidden="true">
        <Upload size={17} />
      </span>
      <span className="study-source-dropzone__copy">
        <strong>{over ? 'Release to add sources' : 'Drop notes here to add as sources'}</strong>
        {!compact && <small>Drag notes from the sidebar — checked notes travel together.</small>}
      </span>
    </div>
  );
}
