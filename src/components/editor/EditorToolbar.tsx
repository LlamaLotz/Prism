import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { Columns2, Redo2, Rows2, Undo2, Wand2, X } from "lucide-react";
import {
  PrismButton,
  PrismMenu,
  PrismSegmented,
  PrismToolbar,
  useGlisseTheme,
} from "../glisse";

export type EditorMode = "live" | "edit" | "preview";

export interface EditorToolAction {
  label: string;
  onSelect: () => void;
  icon?: ReactNode;
  title?: string;
  disabled?: boolean;
  /** Draw a divider before this action. */
  separatorBefore?: boolean;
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

const toMenuItems = (tools: EditorToolAction[]) =>
  tools.flatMap((tool, index) => {
    const item = {
      label: tool.label,
      icon: tool.icon,
      onSelect: tool.onSelect,
      disabled: tool.disabled,
      title: tool.title,
    };
    return tool.separatorBefore && index > 0
      ? (["separator", item] as const)
      : ([item] as const);
  });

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
  const localToolsRef = useRef<HTMLDivElement | null>(null);
  const menuRootRef = toolsRef ?? localToolsRef;
  const triggerRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    if (!toolsOpen) return;
    const onPointerDown = (event: MouseEvent) => {
      if (!menuRootRef.current?.contains(event.target as Node)) setToolsOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setToolsOpen(false);
      triggerRef.current?.focus();
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [menuRootRef, toolsOpen]);

  const arrangeLabel = stacked ? "Arrange side by side" : "Stack note and graph";
  const ArrangeIcon = stacked ? Columns2 : Rows2;
  const menuItems = toMenuItems(tools);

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

  const customTools = (
    <div className="editor-tools" ref={menuRootRef}>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setToolsOpen((open) => !open)}
        title="Editing tools: Format, split, block operations, sources, find, AI and metadata"
        aria-haspopup="menu"
        aria-expanded={toolsOpen}
        className="editor-btn editor-tools-trigger"
      >
        <Wand2 className="w-3.5 h-3.5" /> Tools
      </button>
      {toolsOpen && (
        <div className="editor-menu" role="menu" aria-label="Tools">
          {tools.map((tool, index) => (
            <div key={`${tool.label}-${index}`}>
              {tool.separatorBefore && index > 0 && (
                <div className="editor-menu-sep" role="separator" />
              )}
              <button
                type="button"
                disabled={tool.disabled}
                title={tool.title}
                className="editor-menu-item"
                onClick={() => {
                  tool.onSelect();
                  setToolsOpen(false);
                }}
              >
                {tool.icon}
                {tool.label}
              </button>
            </div>
          ))}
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
                <div className="editor-tools" ref={menuRootRef} key="tools">
                  <PrismMenu
                    aria-label="Tools"
                    items={menuItems}
                    align="end"
                    className="editor-tools-menu"
                  />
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
