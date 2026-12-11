import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { ChevronRight, Columns2, Redo2, Rows2, Undo2, Wand2, X } from "lucide-react";
import {
  PrismButton,
  PrismSegmented,
  PrismToolbar,
  useGlisseTheme,
} from "../glisse";

export type EditorMode = "live" | "edit" | "preview";

export interface EditorToolAction {
  label: string;
  onSelect?: () => void;
  icon?: ReactNode;
  title?: string;
  disabled?: boolean;
  /** Draw a divider before this action. */
  separatorBefore?: boolean;
  /** Actions in a nested flyout instead of running directly. */
  children?: EditorToolAction[];
}

interface EditorToolbarProps {
  mode: EditorMode;
  change: (mode: EditorMode) => void;
  saved: boolean;
  title: string;
  tools: EditorToolAction[];
  canUndo: boolean;
  canRedo: boolean;
  undo: () => void;
  redo: () => void;
  split?: boolean;
  stacked?: boolean;
  onToggleArrangement?: () => void;
  onClose?: () => void;
  toolsRef?: RefObject<HTMLDivElement | null>;
}

const MODE_ITEMS = [
  { value: "live", label: "Live", title: "Live Markdown" },
  {
    value: "edit",
    label: "Source",
    title: "Edit mode: Switch to the raw markdown editor.",
  },
  {
    value: "preview",
    label: "Read",
    title:
      "Preview mode: Render this note as formatted markdown — headings, lists, links and tags. Saves before switching.",
  },
] as const;

export function EditorToolbar({
  mode,
  change,
  saved,
  title,
  tools,
  canUndo,
  canRedo,
  undo,
  redo,
  split = false,
  stacked = false,
  onToggleArrangement,
  onClose,
  toolsRef,
}: EditorToolbarProps) {
  const gloss = useGlisseTheme().active;
  const [toolsOpen, setToolsOpen] = useState(false);
  const [openSubmenu, setOpenSubmenu] = useState<string | null>(null);
  const localToolsRef = useRef<HTMLDivElement | null>(null);
  const menuRootRef = toolsRef ?? localToolsRef;
  const triggerRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    if (!toolsOpen) return;
    const onPointerDown = (event: MouseEvent) => {
      if (!menuRootRef.current?.contains(event.target as Node)) {
        setToolsOpen(false);
        setOpenSubmenu(null);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setToolsOpen(false);
      setOpenSubmenu(null);
      triggerRef.current?.focus();
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [menuRootRef, toolsOpen, openSubmenu]);

  const arrangeLabel = stacked ? "Arrange side by side" : "Stack note and graph";
  const ArrangeIcon = stacked ? Columns2 : Rows2;

  const undoButton = (
    <button
      key="undo"
      type="button"
      onClick={undo}
      disabled={!canUndo}
      title="Undo last edit: Revert the most recent change to this note. Shortcut: Ctrl/Cmd+Z"
      aria-label="Undo last edit"
      className="editor-icon-btn"
    >
      <Undo2 className="w-3.5 h-3.5" />
    </button>
  );
  const redoButton = (
    <button
      key="redo"
      type="button"
      onClick={redo}
      disabled={!canRedo}
      title="Redo edit: Re-apply the change you just undid. Shortcut: Ctrl/Cmd+Shift+Z"
      aria-label="Redo edit"
      className="editor-icon-btn"
    >
      <Redo2 className="w-3.5 h-3.5" />
    </button>
  );
  const arrangeButton = split && onToggleArrangement ? (
    <button
      key="arrange"
      type="button"
      onClick={onToggleArrangement}
      title={arrangeLabel}
      aria-label={arrangeLabel}
      className="editor-icon-btn"
    >
      <ArrangeIcon className="w-3.5 h-3.5" />
    </button>
  ) : null;
  const closeButton = split && onClose ? (
    <button
      key="close"
      type="button"
      onClick={onClose}
      title="Close editor pane"
      aria-label="Close editor pane"
      className="editor-icon-btn"
    >
      <X className="w-3.5 h-3.5" />
    </button>
  ) : null;

  const closeTools = () => {
    setToolsOpen(false);
    setOpenSubmenu(null);
  };

  const renderToolRows = (items: EditorToolAction[], depth = 0): ReactNode =>
    items.map((tool, index) => {
      const key = `${depth}:${tool.label}:${index}`;
      const hasChildren = !!tool.children?.length;
      const expanded = hasChildren && openSubmenu === key;
      return (
        <div className="editor-menu-group" key={key}>
          {tool.separatorBefore && index > 0 && (
            <div className="editor-menu-sep" role="separator" />
          )}
          <button
            type="button"
            disabled={tool.disabled}
            title={tool.title}
            className={`editor-menu-item${hasChildren ? " has-submenu" : ""}`}
            aria-haspopup={hasChildren ? "menu" : undefined}
            aria-expanded={hasChildren ? expanded : undefined}
            onMouseEnter={() => {
              if (hasChildren) setOpenSubmenu(key);
            }}
            onFocus={() => {
              if (hasChildren) setOpenSubmenu(key);
            }}
            onClick={() => {
              if (hasChildren) {
                setOpenSubmenu(key);
                return;
              }
              tool.onSelect?.();
              closeTools();
            }}
          >
            {tool.icon}
            <span className="editor-menu-label">{tool.label}</span>
            {hasChildren ? <ChevronRight className="editor-menu-chevron" aria-hidden="true" /> : null}
          </button>
          {expanded && (
            <div className="editor-menu editor-submenu" role="menu" aria-label={tool.label}>
              {renderToolRows(tool.children!, depth + 1)}
            </div>
          )}
        </div>
      );
    });

  const customTools = (
    <div className="editor-tools" ref={menuRootRef}>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => {
          setToolsOpen((open) => !open);
          setOpenSubmenu(null);
        }}
        title="Editing tools: Format, split, block operations, sources, find, AI and metadata"
        aria-label="Tools"
        aria-haspopup="menu"
        aria-expanded={toolsOpen}
        className="editor-btn editor-tools-trigger"
      >
        <Wand2 className="w-3.5 h-3.5" /> Tools
      </button>
      {toolsOpen && (
        <div
          className="editor-menu editor-menu-tree"
          role="menu"
          aria-label="Tools"
        >
          {renderToolRows(tools)}
        </div>
      )}
    </div>
  );

  return (
    <header className="editor-toolbar">
      <div className="editor-title">
        <h2>{title}</h2>
        <span role="status">{saved ? "Saved" : "Unsaved changes"}</span>
      </div>
      <div className="editor-actions">
        {gloss ? (
          <>
            <PrismSegmented
              aria-label="Editor mode"
              size="sm"
              className="editor-mode-group editor-mode-segmented"
              value={mode}
              onValueChange={(value) => change(value as EditorMode)}
              items={MODE_ITEMS.map(({ value, label }) => ({ value, label }))}
            />
            <PrismToolbar
              aria-label="Editor actions"
              items={[
                <PrismButton
                  key="undo"
                  size="sm"
                  icon={<Undo2 size={14} />}
                  onClick={undo}
                  disabled={!canUndo}
                  aria-label="Undo last edit"
                  title="Undo last edit: Revert the most recent change to this note. Shortcut: Ctrl/Cmd+Z"
                />,
                <PrismButton
                  key="redo"
                  size="sm"
                  icon={<Redo2 size={14} />}
                  onClick={redo}
                  disabled={!canRedo}
                  aria-label="Redo edit"
                  title="Redo edit: Re-apply the change you just undid. Shortcut: Ctrl/Cmd+Shift+Z"
                />,
                <div className="editor-tools-host" key="tools">
                  {customTools}
                </div>,
                split && onToggleArrangement ? (
                  <PrismButton
                    key="arrange"
                    size="sm"
                    icon={<ArrangeIcon size={14} />}
                    onClick={onToggleArrangement}
                    aria-label={arrangeLabel}
                    title={arrangeLabel}
                  />
                ) : null,
                split && onClose ? (
                  <PrismButton
                    key="close"
                    size="sm"
                    icon={<X size={14} />}
                    onClick={onClose}
                    aria-label="Close editor pane"
                    title="Close editor pane"
                  />
                ) : null,
              ]}
            />
          </>
        ) : (
          <>
            <div className="seg-control editor-mode-group" role="group" aria-label="Editor mode">
              {MODE_ITEMS.map(({ value, label, title }) => (
                <button
                  key={value}
                  type="button"
                  className="seg-button"
                  aria-pressed={mode === value}
                  title={title}
                  onClick={() => change(value)}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="editor-icon-group">
              {undoButton}
              {redoButton}
            </div>
            {customTools}
            {arrangeButton}
            {closeButton}
          </>
        )}
      </div>
    </header>
  );
}
