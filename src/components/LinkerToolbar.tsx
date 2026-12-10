import { FileSearch, ScanSearch, X } from 'lucide-react';
import type { EditorToolAction } from './editor/EditorToolbar';

export interface LinkerToolbarProps {
  pendingCount: number;
  isScanning: boolean;
  isReady: boolean;
  isPanelOpen: boolean;
  onScan: () => void;
  onToggleLinks: () => void;
}

/**
 * Linker controls are menu actions, not a toolbar of their own. The editor
 * places these entries inside its single Tools menu so scan/review stay
 * reachable without adding another chrome row.
 */
export function linkerToolActions({
  pendingCount,
  isScanning,
  isReady,
  isPanelOpen,
  onScan,
  onToggleLinks,
}: LinkerToolbarProps): EditorToolAction[] {
  const actions: EditorToolAction[] = [
    {
      label: isScanning ? 'Scanning...' : 'Scan',
      icon: <ScanSearch className="w-3.5 h-3.5" />,
      onSelect: onScan,
      disabled: isScanning || !isReady,
      title: isReady ? 'Scan this note for unlinked mentions' : 'Select a vault first',
      separatorBefore: true,
    },
  ];

  if (pendingCount > 0) {
    actions.push({
      label: isPanelOpen ? 'Close Links' : 'Review',
      icon: isPanelOpen ? <X className="w-3.5 h-3.5" /> : <FileSearch className="w-3.5 h-3.5" />,
      onSelect: onToggleLinks,
      title: isPanelOpen
        ? `Close the links panel (${pendingCount} suggestion${pendingCount === 1 ? '' : 's'})`
        : `Open the links panel (${pendingCount} suggestion${pendingCount === 1 ? '' : 's'})`,
    });
  }

  return actions;
}
