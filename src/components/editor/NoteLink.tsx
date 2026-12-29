import { useEffect, useState, useRef } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import type { NoteFile, ResolvedNoteRef } from "../../types";
import { findBlockLine, parseWikiLinkTarget } from "../../utils/markdownParser";

/**
 * O(1) lookup index over a notes array, memoized per array identity. Building
 * it once turns every <NoteLink> / embedded-note resolution from O(N) scans
 * into hash lookups on 1,000,000-note vaults.
 */
export interface NoteLookupIndex {
  notes: NoteFile[];
  /** normalized absolute + relative paths, with and without `.md`, lowercase. */
  byPath: Map<string, NoteFile>;
  /** lowercase title -> notes with that title (deterministic array order). */
  byTitle: Map<string, NoteFile[]>;
  /** lowercase basename -> notes (covers filename differs from title). */
  byBase: Map<string, NoteFile[]>;
  /** lowercase relative path suffixes (e.g. `sub/note`) -> notes. */
  bySuffix: Map<string, NoteFile[]>;
}

const noteIndexCache = new WeakMap<NoteFile[], NoteLookupIndex>();

const normalizePathLower = (path: string) =>
  String(path ?? "").replace(/\\/g, "/").replace(/^\/+/, "").toLowerCase();
const stripMdLower = (value: string) => value.replace(/\.md$/i, "");

function pushList(map: Map<string, NoteFile[]>, key: string, note: NoteFile) {
  if (!key) return;
  const list = map.get(key);
  if (list) {
    if (!list.includes(note)) list.push(note);
  } else {
    map.set(key, [note]);
  }
}

export function buildNoteLookupIndex(notes: NoteFile[]): NoteLookupIndex {
  const index: NoteLookupIndex = {
    notes,
    byPath: new Map(),
    byTitle: new Map(),
    byBase: new Map(),
    bySuffix: new Map(),
  };
  for (const note of notes) {
    if (!note) continue;
    const absFull = normalizePathLower(note.path);
    const absNoMd = stripMdLower(absFull);
    if (absFull) index.byPath.set(absFull, note);
    if (absNoMd) index.byPath.set(absNoMd, note);
    const relFull = normalizePathLower(note.relativePath || note.name || "");
    const relNoMd = stripMdLower(relFull);
    if (relFull) index.byPath.set(relFull, note);
    if (relNoMd) index.byPath.set(relNoMd, note);
    const titleLower = String(note.title ?? "").toLowerCase();
    pushList(index.byTitle, titleLower, note);
    const baseLower = stripMdLower(relFull.split("/").pop() ?? "");
    if (baseLower) {
      pushList(index.byBase, baseLower, note);
      if (baseLower !== titleLower) pushList(index.byTitle, baseLower, note);
    }
    if (relNoMd) {
      const parts = relNoMd.split("/").filter(Boolean);
      for (let i = 1; i < parts.length; i += 1) {
        pushList(index.bySuffix, parts.slice(i).join("/"), note);
      }
    }
  }
  return index;
}

export function getNoteLookupIndex(notes: NoteFile[]): NoteLookupIndex {
  let index = noteIndexCache.get(notes);
  if (!index) {
    index = buildNoteLookupIndex(notes);
    noteIndexCache.set(notes, index);
  }
  return index;
}

const dirnameLower = (value: string) => {
  const normalized = String(value ?? "").replace(/\\/g, "/");
  const slash = normalized.lastIndexOf("/");
  return slash >= 0 ? stripMdLower(normalized.slice(0, slash).toLowerCase()) : "";
};

/** Deterministic tie-break: same-folder sibling, then nearest ancestor, then path. */
function pickBestCandidate(
  candidates: NoteFile[],
  fromPath: string,
): NoteFile | undefined {
  if (candidates.length === 0) return undefined;
  if (candidates.length === 1) return candidates[0];
  const fromDir = dirnameLower(fromPath);
  const fromParts = fromDir.split("/").filter(Boolean);
  let best = candidates[0];
  let bestScore = -1;
  let bestSameFolder = false;
  for (const candidate of candidates) {
    const dir = dirnameLower(candidate.path || candidate.relativePath);
    const parts = dir.split("/").filter(Boolean);
    let common = 0;
    while (
      common < parts.length &&
      common < fromParts.length &&
      parts[parts.length - 1 - common] === fromParts[fromParts.length - 1 - common]
    ) {
      common += 1;
    }
    const sameFolder = dir === fromDir || dir.endsWith(`/${fromDir}`) || fromDir.endsWith(`/${dir}`);
    const score = common;
    if (
      (sameFolder && !bestSameFolder) ||
      (sameFolder === bestSameFolder && score > bestScore) ||
      (sameFolder === bestSameFolder &&
        score === bestScore &&
        String(candidate.path).localeCompare(String(best.path)) < 0)
    ) {
      best = candidate;
      bestScore = score;
      bestSameFolder = sameFolder;
    }
  }
  return best;
}

export type NoteLookupSource = NoteFile[] | NoteLookupIndex;

export function resolveNote(
  notesOrIndex: NoteLookupSource,
  target: string,
  fromPath: string,
  resolvedRefs?: ReadonlyMap<string, ResolvedNoteRef> | null,
): NoteFile | undefined {
  const index = Array.isArray(notesOrIndex)
    ? getNoteLookupIndex(notesOrIndex)
    : notesOrIndex;
  const rawTarget = String(target ?? "").trim();
  const normalized = stripMdLower(
    rawTarget.replace(/\\/g, "/").replace(/^\/+/, "").toLowerCase(),
  );

  if (!normalized) {
    return index.byPath.get(normalizePathLower(fromPath)) ?? index.byPath.get(stripMdLower(normalizePathLower(fromPath)));
  }

  // Backend batch resolution is authoritative in paged 1M-note mode.
  const resolved = resolvedRefs?.get(rawTarget.toLowerCase()) ?? resolvedRefs?.get(normalized);
  if (resolved) {
    if (!resolved.exists) return undefined;
    const exact = index.byPath.get(stripMdLower(normalizePathLower(resolved.path)));
    if (exact) return exact;
    const relative = resolved.relativePath.replace(/\\/g, "/");
    return {
      path: resolved.path,
      relativePath: relative,
      name: relative.split("/").pop() ?? `${resolved.title}.md`,
      title: resolved.title,
      updatedAt: 0,
    };
  }

  const normalizedFull = rawTarget.replace(/\\/g, "/").replace(/^\/+/, "").toLowerCase();
  const exact =
    index.byPath.get(normalizedFull) ??
    index.byPath.get(normalized) ??
    index.byPath.get(normalizePathLower(rawTarget));
  if (exact) return exact;

  const fromDir = dirnameLower(fromPath);
  const suffixCandidates = index.bySuffix.get(normalized);
  if (suffixCandidates?.length) {
    const sibling = suffixCandidates.find((n) => {
      const relDir = dirnameLower(n.relativePath);
      const absDir = dirnameLower(n.path);
      return (
        (relDir && (relDir === fromDir || fromDir.endsWith(`/${relDir}`) || relDir.endsWith(`/${fromDir}`))) ||
        (absDir && (absDir === fromDir || fromDir.endsWith(`/${absDir}`)))
      );
    });
    if (sibling) return sibling;
    const picked = pickBestCandidate(suffixCandidates, fromPath);
    if (picked) return picked;
  }

  const titleCandidates = index.byTitle.get(normalized);
  if (titleCandidates?.length) {
    return pickBestCandidate(titleCandidates, fromPath);
  }
  return undefined;
}
export function useExcerpt(
  note: NoteFile | undefined,
  activePath: string,
  activeContent: string,
  block?: string,
  enabled = true,
) {
  const [text, setText] = useState(""),
    [error, setError] = useState("");
  useEffect(() => {
    let alive = true;
    setText("");
    setError("");
    if (!note || !enabled) return;
    const extract = (content: string) => {
      const clean = content.split("<!-- LINKER_START -->")[0];
      const line = block ? findBlockLine(clean, block) : null;
      if (block && line === null) {
        setError(
          "Referenced heading or block was not found in this excerpt. Open the note to find it.",
        );
        return;
      }
      const lines = clean.split("\n");
      const start = line ?? 0;
      let end = Math.min(lines.length, start + 30);
      if (block && !block.startsWith("^")) {
        const level = /^#+/.exec(lines[start])?.[0].length ?? 6;
        for (let i = start + 1; i < end; i++)
          if ((/^#+(?=\s)/.exec(lines[i])?.[0].length ?? 99) <= level) {
            end = i;
            break;
          }
      }
      setText(lines.slice(start, end).join("\n").slice(0, 4000));
    };
    if (note.path === activePath) extract(activeContent);
    else if (note.content !== undefined) extract(note.content);
    else
      void invoke<{ text: string }>("read_note_chunk", {
        path: note.path,
        offset: 0,
        expectedRevision: null,
      })
        .then((chunk) => {
          if (alive) extract(chunk.text);
        })
        .catch((e) => {
          if (alive) setError(String(e));
        });
    return () => {
      alive = false;
    };
  }, [note?.path, note?.content, activePath, activeContent, block, enabled]);
  return { text, error };
}
export interface LinkContext {
  notes: NoteFile[];
  notePath: string;
  activeContent: string;
  activePath?: string;
  onOpen: (title: string, block?: string) => void;
  /** Memoized O(1) lookup index over `notes` (built lazily if omitted). */
  lookup?: NoteLookupIndex;
  /** Batch-resolved external references for targets not present in `notes`. */
  resolvedRefs?: ReadonlyMap<string, ResolvedNoteRef>;
}
export function NoteLink({
  raw,
  children,
  context,
}: {
  raw: string;
  children?: React.ReactNode;
  context: LinkContext;
}) {
  const { targetTitle, blockId, alias } = parseWikiLinkTarget(raw);
  const note = resolveNote(
    context.lookup ?? context.notes,
    targetTitle,
    context.notePath,
    context.resolvedRefs,
  );
  const [open, setOpen] = useState(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const [position, setPosition] = useState({ left: 0, top: 0 });
  const root = useRef<HTMLSpanElement>(null),
    popup = useRef<HTMLSpanElement>(null),
    timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined),
    suppressFocus = useRef(false),
    dismissing = useRef(false);
  const dismiss = () => {
    clearTimeout(timer.current);
    dismissing.current = true;
    setOpen(false);
    suppressFocus.current = true;
    // Restore trigger focus before the portal unmounts so Escape lands on the
    // trigger even if a parent render is in flight.
    root.current?.querySelector("button")?.focus();
    // Keep suppression active through React's commit / focus settling, then
    // release it so a delayed focus event cannot reopen the popover.
    queueMicrotask(() => {
      suppressFocus.current = false;
      dismissing.current = false;
    });
  };
  const show = () => {
    if (dismissing.current) return;
    clearTimeout(timer.current);
    const box = root.current?.getBoundingClientRect();
    if (box)
      setPosition({
        left: Math.max(8, Math.min(box.left, innerWidth - 360)),
        top: Math.min(box.bottom + 4, innerHeight - 280),
      });
    setOpen(true);
  };
  const hide = () => {
    clearTimeout(timer.current);
    if (dismissing.current) return;
    timer.current = setTimeout(() => setOpen(false), 180);
  };
  useEffect(() => () => clearTimeout(timer.current), []);
  // Focus after the portal commits: a requestAnimationFrame can run before
  // React has mounted the popup under load, leaving focus on the trigger.
  useEffect(() => {
    if (!focusRequest) return;
    popup.current?.querySelector("button")?.focus();
  }, [focusRequest]);
  const { text, error } = useExcerpt(
    note,
    context.activePath ?? context.notePath,
    context.activeContent,
    blockId,
    open,
  );
  return (
    <span
      ref={root}
      className="note-link"
      onClick={(e) => e.stopPropagation()}
      onMouseEnter={show}
      onMouseLeave={hide}
      onFocus={() => {
        if (!suppressFocus.current) show();
      }}
      onBlur={(e) => {
        if (
          !dismissing.current &&
          !root.current?.contains(e.relatedTarget) &&
          !popup.current?.contains(e.relatedTarget)
        )
          hide();
      }}
      onKeyDown={(e) => {
        if (
          e.key === "ArrowDown" ||
          (e.key === "Tab" &&
            !e.shiftKey &&
            e.target === root.current?.querySelector("button") &&
            open)
        ) {
          e.preventDefault();
          show();
          setFocusRequest((request) => request + 1);
        }
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          dismiss();
        }
      }}
    >
      <button
        className="note-link-trigger"
        onClick={() => context.onOpen(note?.path ?? targetTitle, blockId)}
      >
        {children || alias || targetTitle}
      </button>
      {open &&
        createPortal(
          <span
            ref={popup}
            className="note-link-popover"
            style={{ position: "fixed", ...position }}
            onMouseEnter={() => clearTimeout(timer.current)}
            onMouseLeave={hide}
            onFocus={() => clearTimeout(timer.current)}
            onBlur={(e) => {
              if (
                !dismissing.current &&
                !popup.current?.contains(e.relatedTarget) &&
                !root.current?.contains(e.relatedTarget)
              )
                hide();
            }}
            role="group"
            aria-label={`Preview of ${targetTitle}`}
          >
            <strong>{note?.title ?? targetTitle}</strong>
            <span>
              {!note
                ? "Note missing or title ambiguous. Open to resolve."
                : error || text || "Loading preview…"}
            </span>
            <button
              onClick={() => {
                setOpen(false);
                context.onOpen(note?.path ?? targetTitle, blockId);
              }}
            >
              Open note
            </button>
          </span>,
          document.body,
        )}
    </span>
  );
}
